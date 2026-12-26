//! A scripted model server for tests of a whole chat path: a local HTTP server that speaks the Chat Completions
//! protocol (streamed text, tool calls, token counts), checks a key, answers each request with the next step of a
//! script and keeps every request body. No network, no real key, no model.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};

/// One answer of the script.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// Stream this text and stop.
    Say(String),
    /// Ask for these tool calls (`id`, `name`, `arguments`) at once.
    Call(Vec<(String, String, Value)>),
    /// Answer with this status and an error message in the body.
    Status(u16, String),
    /// Start streaming this text and break the connection before the end.
    Cut(String),
    /// Send nothing until the server stops (for a cancel).
    Hang,
}

impl Answer {
    /// [`Answer::Say`].
    #[must_use]
    pub fn say(text: &str) -> Answer {
        Answer::Say(text.to_string())
    }

    /// [`Answer::Call`] of one tool.
    #[must_use]
    pub fn call(id: &str, name: &str, arguments: Value) -> Answer {
        Answer::Call(vec![(id.to_string(), name.to_string(), arguments)])
    }
}

/// The input and output tokens every answer reports.
const USAGE: (u64, u64) = (10, 2);

#[derive(Default)]
struct State {
    steps: VecDeque<Answer>,
    requests: Vec<Value>,
    stopped: bool,
}

/// A running server; it stops when dropped.
pub struct ModelServer {
    port: u16,
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for ModelServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelServer").field("port", &self.port).finish_non_exhaustive()
    }
}

impl ModelServer {
    /// A server on a free local port that expects `key` as the bearer token (any token when `None`) and answers
    /// with `steps` in order; once they run out it answers 500.
    ///
    /// # Panics
    /// No local port can be bound.
    #[must_use]
    #[allow(clippy::expect_used, reason = "a test tool: a machine without a local port cannot run the test")]
    pub fn start(key: Option<&str>, steps: Vec<Answer>) -> ModelServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a free local port");
        let port = listener.local_addr().expect("a bound port").port();
        let state = Arc::new(Mutex::new(State { steps: steps.into(), ..State::default() }));
        let shared = Arc::clone(&state);
        let key = key.map(str::to_string);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if lock(&shared).stopped {
                    break;
                }
                let (state, key) = (Arc::clone(&shared), key.clone());
                thread::spawn(move || answer(stream, &state, key.as_deref()));
            }
        });
        ModelServer { port, state }
    }

    /// The base URL a client is pointed at (`http://127.0.0.1:<port>/v1/`).
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/v1/", self.port)
    }

    /// Add steps to the end of the script.
    pub fn push(&self, steps: impl IntoIterator<Item = Answer>) {
        lock(&self.state).steps.extend(steps);
    }

    /// The bodies of the requests so far, in order.
    #[must_use]
    pub fn requests(&self) -> Vec<Value> {
        lock(&self.state).requests.clone()
    }
}

impl Drop for ModelServer {
    fn drop(&mut self) {
        lock(&self.state).stopped = true;
        // wake the accept loop so it sees the stop
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The request's bearer token and body.
fn read_request(stream: &TcpStream) -> (Option<String>, Value) {
    let mut reader = BufReader::new(stream);
    let (mut length, mut token) = (0, None);
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("content-length:") {
            length = v.trim().parse().unwrap_or(0);
        }
        if lower.starts_with("authorization:") {
            token = line.trim().rsplit(' ').next().map(str::to_string);
        }
    }
    let mut body = vec![0; length];
    let _ = reader.read_exact(&mut body);
    (token, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

fn answer(mut stream: TcpStream, state: &Mutex<State>, key: Option<&str>) {
    let (token, body) = read_request(&stream);
    if key.is_some() && token.as_deref() != key {
        let _ = stream.write_all(status(401, "invalid api key").as_bytes());
        return;
    }
    let step = {
        let mut s = lock(state);
        s.requests.push(body);
        s.steps.pop_front()
    };
    let out = match step {
        Some(Answer::Say(text)) => sse(&say(&text), true),
        Some(Answer::Call(calls)) => sse(&call(&calls), true),
        Some(Answer::Status(code, message)) => status(code, &message),
        Some(Answer::Cut(text)) => sse(&say(&text)[..1], false),
        Some(Answer::Hang) => {
            while !lock(state).stopped {
                thread::sleep(Duration::from_millis(20));
            }
            return;
        }
        None => status(500, "the script ran out"),
    };
    let _ = stream.write_all(out.as_bytes());
}

fn chunk(delta: &Value, finish: Option<&str>) -> String {
    let c = json!({"id": "chatcmpl-1", "object": "chat.completion.chunk", "model": "scripted",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
    format!("data: {c}\n\n")
}

fn say(text: &str) -> Vec<String> {
    let mid = text.char_indices().nth(text.chars().count() / 2).map_or(text.len(), |(i, _)| i);
    let (a, b) = text.split_at(mid);
    vec![
        chunk(&json!({"role": "assistant", "content": a}), None),
        chunk(&json!({"content": b}), None),
        chunk(&json!({}), Some("stop")),
    ]
}

fn call(calls: &[(String, String, Value)]) -> Vec<String> {
    let mut out = vec![chunk(&json!({"role": "assistant", "content": null}), None)];
    for (index, (id, name, arguments)) in calls.iter().enumerate() {
        let call = json!({"index": index, "id": id, "type": "function",
            "function": {"name": name, "arguments": arguments.to_string()}});
        out.push(chunk(&json!({"tool_calls": [call]}), None));
    }
    out.push(chunk(&json!({}), Some("tool_calls")));
    out
}

/// A streamed answer of `events`; `whole` adds the token counts and the end, else it stops short.
fn sse(events: &[String], whole: bool) -> String {
    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
    if !whole {
        return format!("{head}{}", events.concat());
    }
    let usage = json!({"id": "chatcmpl-1", "object": "chat.completion.chunk", "model": "scripted", "choices": [],
        "usage": {"prompt_tokens": USAGE.0, "completion_tokens": USAGE.1, "total_tokens": USAGE.0 + USAGE.1}});
    format!("{head}{}data: {usage}\n\ndata: [DONE]\n\n", events.concat())
}

fn status(code: u16, message: &str) -> String {
    let body = json!({"error": {"message": message, "type": "scripted"}}).to_string();
    format!(
        "HTTP/1.1 {code} Error\r\ncontent-type: application/json\r\ncontent-length: {}\r\nretry-after: 0\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}
