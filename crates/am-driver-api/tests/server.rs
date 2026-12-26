//! The API client against the scripted model server: text, tool calls, a wrong key, a busy server, a request too
//! large for the context, a broken stream and a script that ran out.

use am_backend_proto::{CallEnd, CallError, Cancel, Env, InstanceId, Message, ModelCall, ModelRequest};
use am_backend_testkit::{Answer, ModelServer};
use am_driver_api::{ApiClient, RetryPolicy};
use serde_json::{json, Value};

const KEY: &str = "sk-scripted";

#[allow(clippy::unwrap_used, reason = "a test helper: a failure is the test's report")]
fn client(server: &ModelServer, key: &str) -> ApiClient {
    let Value::Object(settings) = json!({"base_url": server.url(), "key_env": "SCRIPTED_KEY", "models": ["scripted"]})
    else {
        unreachable!()
    };
    let env = Env::new().var("SCRIPTED_KEY", key);
    ApiClient::new(InstanceId::new("scripted").unwrap(), &settings, &env).unwrap().with_retry(RetryPolicy::none())
}

fn ask(client: &ApiClient) -> Result<CallEnd, CallError> {
    let mut request = ModelRequest::new("scripted");
    request.messages.push(Message::user("hello"));
    client.call(&request, &Cancel::new(), &mut |_| {})
}

#[test]
#[allow(clippy::unwrap_used, reason = "the unwrap is the test's report")]
fn the_scripted_server_answers_each_request_with_the_next_step() {
    let server =
        ModelServer::start(Some(KEY), vec![Answer::say("hi there"), Answer::call("c1", "read", json!({"path": "a"}))]);
    let c = client(&server, KEY);
    let first = ask(&c).unwrap();
    assert_eq!(first.reply.text, "hi there");
    assert_eq!((first.usage.input, first.usage.output), (10, 2));
    let second = ask(&c).unwrap();
    assert_eq!(second.reply.calls[0].name, "read");
    assert_eq!(second.reply.calls[0].input, json!({"path": "a"}));
    let seen = server.requests();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0]["messages"][0]["content"], "hello");
}

#[test]
fn the_scripted_server_fails_as_a_provider_does() {
    let server = ModelServer::start(Some(KEY), vec![]);
    assert!(matches!(ask(&client(&server, "wrong")), Err(CallError::Auth { .. })));
    server.push([
        Answer::Status(429, "slow down".into()),
        Answer::Status(400, "This model's maximum context length is 8192 tokens.".into()),
        Answer::Cut("half an ans".into()),
    ]);
    let c = client(&server, KEY);
    assert!(matches!(ask(&c), Err(CallError::Status { code: 429, .. })));
    assert!(matches!(ask(&c), Err(CallError::ContextFull { .. })));
    assert!(ask(&c).is_err(), "a broken stream is not a whole answer");
    assert!(matches!(ask(&c), Err(CallError::Status { code: 500, .. })), "the script ran out");
}
