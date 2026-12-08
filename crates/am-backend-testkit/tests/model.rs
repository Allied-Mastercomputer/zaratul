//! The fake model conforms and plays its script.

use am_backend_proto::{CallError, Cancel, Message, ModelCall, ModelRequest, Stop};
use am_backend_testkit::{assert_model_conforms, FakeModel, FakeModelFixture, Scripted};
use serde_json::json;

#[test]
fn the_fake_model_conforms() {
    assert_model_conforms(&FakeModelFixture);
}

#[test]
fn a_script_plays_in_order_and_requests_are_recorded() {
    let fake = FakeModel::new(vec![
        Scripted::call_tool("c1", "read", json!({"path": "a"})),
        Scripted::Fail(CallError::Status { code: 503, body: "busy".into() }),
        Scripted::say("done"),
    ]);
    let mut request = ModelRequest::new("m");
    request.messages.push(Message::user("go"));
    let call = || fake.call(&request, &Cancel::new(), &mut |_| {});
    assert_eq!(call().unwrap().stop, Stop::ToolUse);
    assert!(call().unwrap_err().retryable());
    assert_eq!(call().unwrap().reply.text, "done");
    assert_eq!(call().unwrap().reply.text, "ok", "past the script the fake says ok");
    assert_eq!(fake.requests().len(), 4);
    assert_eq!(fake.requests()[0].messages, vec![Message::user("go")]);
}
