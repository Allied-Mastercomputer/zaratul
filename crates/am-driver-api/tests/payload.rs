//! What the driver puts on the wire, and what it reads back: each request goes to a local server that records its
//! body and answers with a fixed response.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

use am_backend_proto::{CallEnd, CallError, Cancel, Env, InstanceId, ModelCall, ModelRequest, Section};
use am_driver_api::ApiClient;
use serde_json::{json, Value};

/// A refusal: the call fails, nothing is retried.
const REFUSED: &str = "HTTP/1.1 400 Bad Request\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";

/// One request sent to an instance with `settings` (`base_url` and `key_env` filled in) whose server answers
/// `response`: the JSON body it got, and how the call ended.
#[allow(clippy::expect_used, reason = "a test helper: a server it cannot run is the test's failure")]
fn exchange(
    mut settings: Value,
    request: &ModelRequest,
    response: &'static str,
) -> (Value, Result<CallEnd, CallError>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
    let port = listener.local_addr().expect("its address").port();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let (stream, _) = listener.accept().expect("a connection");
        let mut reader = BufReader::new(stream.try_clone().expect("the stream"));
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("a header line");
            if line.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().expect("a length");
                }
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).expect("the body");
        let mut stream = stream;
        let _ = stream.write_all(response.as_bytes());
        let _ = tx.send(body);
    });
    settings["base_url"] = json!(format!("http://127.0.0.1:{port}/v1"));
    settings["key_env"] = json!("K");
    let Value::Object(settings) = settings else { unreachable!() };
    let env = Env::new().var("K", "test-key");
    let client = ApiClient::new(InstanceId::new("local").expect("an id"), &settings, &env).expect("a client");
    let end = client.call(request, &Cancel::new(), &mut |_| {});
    (serde_json::from_slice(&rx.recv().expect("a body")).expect("a JSON body"), end)
}

/// The JSON body of a request the server refuses.
fn sent(settings: Value, request: &ModelRequest) -> Value {
    let (body, end) = exchange(settings, request, REFUSED);
    assert!(end.is_err(), "the local server refuses the request");
    body
}

fn request() -> ModelRequest {
    let mut r = ModelRequest::new("m");
    r.system = vec![Section::new("role", "You help.")];
    r.messages = vec![am_backend_proto::Message::user("hi")];
    r.cache_key = Some("agent-0123".into());
    r
}

#[test]
fn the_openai_protocol_sends_the_cache_key_and_the_gateway_field() {
    let body = sent(json!({"models": ["m"], "cache_control": true}), &request());
    assert_eq!(body["prompt_cache_key"], "agent-0123");
    assert_eq!(body["cache_control"], json!({"type": "ephemeral"}));
    let plain = sent(json!({"models": ["m"]}), &request());
    assert_eq!(plain["prompt_cache_key"], "agent-0123");
    assert!(plain.get("cache_control").is_none(), "off by default: {plain}");
}

#[test]
fn the_anthropic_protocol_marks_the_end_of_the_system_prompt() {
    let body = sent(json!({"protocol": "anthropic", "models": ["m"], "cache_control": true}), &request());
    let system = body["system"].as_array().expect("the system prompt as blocks");
    assert_eq!(system.last().and_then(|b| b.get("cache_control")), Some(&json!({"type": "ephemeral"})), "{body}");
    assert!(body.get("prompt_cache_key").is_none(), "{body}");
}

/// A streamed answer whose frames name the provider, as a gateway's do.
const STREAMED: &str = concat!(
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
    "data: {\"id\":\"g1\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"provider\":\"Acme\",",
    "\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"g1\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"provider\":\"Acme\",",
    "\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],",
    "\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":1,\"total_tokens\":6}}\n\n",
    "data: [DONE]\n\n",
);

#[test]
fn the_provider_a_gateway_names_reaches_the_call_end() {
    let (_, end) = exchange(json!({"models": ["m"]}), &request(), STREAMED);
    let end = end.expect("the streamed answer");
    assert_eq!(end.reply.text, "hi");
    assert_eq!(end.provider.as_deref(), Some("Acme"));
}
