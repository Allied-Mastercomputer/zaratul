//! The API client conforms, against a local fake OpenAI-compatible server, and retries a busy one.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use am_backend_proto::{Auth, CallError, Cancel, Env, Event, InstanceId, Message, ModelCall, ModelRequest, Settings};
use am_backend_testkit::{assert_model_conforms, ModelBehaviour, ModelFixture};
use am_driver_api::{ApiClient, RetryPolicy};
use serde_json::{json, Value};

/// What the fake server does with one request.
#[derive(Debug, Clone)]
enum Reply {
    Behave(ModelBehaviour),
    /// Answer 503 to the first `n` requests, then say `ok`.
    BusyFirst(u32),
}

/// A server on a free local port answering every request so; its base URL.
#[allow(clippy::unwrap_used, reason = "a test helper: a failure is the test's report")]
fn serve(reply: Reply) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(AtomicU32::new(0));
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let reply = reply.clone();
            let n = seen.fetch_add(1, Ordering::SeqCst);
            thread::spawn(move || answer(stream, &reply, n));
        }
    });
    format!("http://127.0.0.1:{port}/v1/")
}

fn read_request(stream: &TcpStream) {
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    let _ = reader.read_exact(&mut body);
}

fn chunk(delta: &Value, finish: Option<&str>) -> String {
    let c = json!({"id": "x", "object": "chat.completion.chunk", "model": "fake",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
    format!("data: {c}\n\n")
}

fn sse(events: &[String]) -> String {
    let usage = json!({"id": "x", "object": "chat.completion.chunk", "model": "fake", "choices": [],
        "usage": {"prompt_tokens": 10, "completion_tokens": 2, "total_tokens": 12}});
    format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{}data: {usage}\n\ndata: [DONE]\n\n",
        events.concat()
    )
}

fn status(code: u16) -> String {
    let body = json!({"error": {"message": "slow down"}}).to_string();
    format!(
        "HTTP/1.1 {code} Error\r\ncontent-type: application/json\r\ncontent-length: {}\r\nretry-after: 0\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn say(text: &str) -> String {
    let (a, b) = text.split_at(text.len() / 2);
    sse(&[
        chunk(&json!({"role": "assistant", "content": a}), None),
        chunk(&json!({"content": b}), None),
        chunk(&json!({}), Some("stop")),
    ])
}

fn answer(mut stream: TcpStream, reply: &Reply, n: u32) {
    read_request(&stream);
    let out = match reply {
        Reply::Behave(ModelBehaviour::Say(text)) => say(text),
        Reply::Behave(ModelBehaviour::CallTool(name)) => sse(&[
            chunk(
                &json!({"role": "assistant", "tool_calls": [{"index": 0, "id": "call-1", "type": "function",
                    "function": {"name": name, "arguments": "{\"word\":"}}]}),
                None,
            ),
            chunk(&json!({"tool_calls": [{"index": 0, "function": {"arguments": "\"hi\"}"}}]}), None),
            chunk(&json!({}), Some("tool_calls")),
        ]),
        Reply::Behave(ModelBehaviour::Status(code)) => status(*code),
        Reply::Behave(ModelBehaviour::Hang) => {
            thread::sleep(Duration::from_secs(30));
            return;
        }
        Reply::BusyFirst(busy) if n < *busy => status(503),
        Reply::BusyFirst(_) => say("ok"),
    };
    let _ = stream.write_all(out.as_bytes());
}

#[allow(clippy::unwrap_used, reason = "a test helper: a failure is the test's report")]
fn client(base_url: &str, retry: RetryPolicy) -> ApiClient {
    let Value::Object(settings) = json!({"base_url": base_url, "key_env": "FAKE_KEY", "models": ["fake"]}) else {
        unreachable!()
    };
    let env = Env::new().var("FAKE_KEY", "k");
    ApiClient::new(InstanceId::new("fake-api").unwrap(), &settings, &env).unwrap().with_retry(retry)
}

struct Fixture;

impl ModelFixture for Fixture {
    fn client(&self, behaviour: &ModelBehaviour) -> Arc<dyn ModelCall> {
        Arc::new(client(&serve(Reply::Behave(behaviour.clone())), RetryPolicy::none()))
    }
}

#[test]
fn the_api_client_conforms() {
    assert_model_conforms(&Fixture);
}

#[test]
fn a_busy_server_is_retried_and_each_wait_reported() {
    let retry = RetryPolicy { max_retries: 3, base: Duration::from_millis(5), cap: Duration::from_millis(50) };
    let api = client(&serve(Reply::BusyFirst(2)), retry);
    let mut request = ModelRequest::new("fake");
    request.messages.push(Message::user("hi"));
    let mut events = Vec::new();
    let end = api.call(&request, &Cancel::new(), &mut |e| events.push(e)).unwrap();
    assert_eq!(end.reply.text, "ok");
    assert_eq!(end.usage.input, 10);
    let retries: Vec<u32> = events
        .iter()
        .filter_map(|e| if let Event::Retry { attempt, .. } = e { Some(*attempt) } else { None })
        .collect();
    assert_eq!(retries, [1, 2]);
}

#[test]
fn without_a_key_calls_fail_and_health_says_so() {
    let Value::Object(settings) = json!({"key_env": "NOT_SET"}) else { unreachable!() };
    let api = ApiClient::new(InstanceId::new("x").unwrap(), &Settings::from(settings), &Env::new()).unwrap();
    assert_eq!(api.health().auth, Auth::Missing);
    let err = api.call(&ModelRequest::new("m"), &Cancel::new(), &mut |_| {}).unwrap_err();
    assert!(matches!(err, CallError::Auth { .. }), "{err:?}");
}
