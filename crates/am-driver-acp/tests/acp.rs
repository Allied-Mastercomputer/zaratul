//! The ACP driver against a scripted agent: the message flow, model choice, resume, permissions, conformance.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::needless_pass_by_value,
    reason = "test helpers: a failed unwrap or a panic is the report; json! values are built in place"
)]

use std::sync::Arc;

use am_backend_process::{FakeDuplexRunner, Reply, Responder};
use am_backend_proto::{
    Alias, Cancel, Driver, Env, Event, Grant, Instance, InstanceId, Policy, Request, ResumeToken, Run, Settings, Tool,
};
use am_backend_testkit::{assert_settings_described, conformance, Behaviour, Fixture};
use am_driver_acp::Acp;
use serde_json::{json, Value};

fn line(v: &Value) -> String {
    v.to_string()
}

fn answer(id: &Value, result: Value) -> String {
    line(&json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn update(update: Value) -> String {
    line(&json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": update}}))
}

/// An agent that opens `sess-1` offering m1 and m2, asks to edit `/r/out.md` during the prompt, then ends the turn.
fn agent() -> Responder {
    Box::new(|written: &str| {
        let m: Value = serde_json::from_str(written).unwrap();
        let id = m.get("id").cloned().unwrap_or(Value::Null);
        match m.get("method").and_then(Value::as_str) {
            Some("initialize") => {
                Reply::lines([answer(&id, json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true}}))])
            }
            Some("session/new") => Reply::lines([answer(
                &id,
                json!({"sessionId": "sess-1", "models": {"currentModelId": "m1", "availableModels": [{"modelId": "m1"}, {"modelId": "m2"}]}}),
            )]),
            Some("session/load") => Reply::lines([
                update(
                    json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "old history"}}),
                ),
                answer(&id, Value::Null),
            ]),
            Some("session/set_model") => Reply::lines([answer(&id, json!({}))]),
            Some("session/prompt") => Reply::lines([
                update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "writing"}})),
                update(
                    json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "kind": "edit", "title": "Edit out.md", "rawInput": {"path": "/r/out.md"}}),
                ),
                line(&json!({"jsonrpc": "2.0", "id": 100, "method": "session/request_permission", "params": {
                    "sessionId": "sess-1",
                    "toolCall": {"toolCallId": "t1", "kind": "edit", "title": "Edit out.md", "locations": [{"path": "/r/out.md"}]},
                    "options": [{"optionId": "yes", "kind": "allow_once"}, {"optionId": "always", "kind": "allow_always"}, {"optionId": "no", "kind": "reject_once"}]}})),
            ]),
            None if id == json!(100) => Reply::lines([
                update(
                    json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "saved"}}]}),
                ),
                answer(&json!(4), json!({"stopReason": "end_turn"})),
            ]),
            _ => Reply::nothing(),
        }
    })
}

fn instance(runner: Arc<FakeDuplexRunner>) -> Arc<dyn Instance> {
    let Value::Object(settings) = json!({"command": ["agent", "--acp"], "trust_permission_requests": true}) else {
        unreachable!()
    };
    let env = Env::new().executable("agent", "/opt/agent");
    Acp::with_runner(runner).create(InstanceId::new("gemini").unwrap(), &settings, &env).unwrap()
}

fn request(policy: Policy) -> Request {
    let scratch = std::env::temp_dir().join(format!("am-driver-acp-{}", std::process::id()));
    let mut r = Request::new("write the file", Alias::new("main").unwrap(), "/w".into(), scratch);
    r.policy = policy;
    r
}

fn writer() -> Policy {
    Policy {
        tools: vec![Tool::Read, Tool::Write],
        grants: vec![Grant::EditFile("/r/out.md".into())],
        ..Policy::default()
    }
}

fn written_methods(runner: &FakeDuplexRunner) -> Vec<String> {
    runner
        .written()
        .iter()
        .map(|l| {
            let v: Value = serde_json::from_str(l).unwrap();
            v.get("method").and_then(Value::as_str).map_or_else(|| format!("answer {}", v["id"]), str::to_string)
        })
        .collect()
}

#[test]
fn every_setting_is_described() {
    assert_settings_described(&Acp::new());
}

#[test]
fn a_run_opens_sets_the_model_prompts_and_answers_permission() {
    let runner = Arc::new(FakeDuplexRunner::new(|_| Ok(agent())));
    let i = instance(runner.clone());
    let req = request(writer());
    let id = InstanceId::new("gemini").unwrap();
    let mut events = Vec::new();
    let report = i
        .run(&Run { request: &req, instance: &id, model: "m2", effort: None }, &Cancel::new(), &mut |e| events.push(e))
        .unwrap();
    assert!(report.succeeded(), "{report:?}");
    assert_eq!(report.resume, Some(ResumeToken("sess-1".into())));
    assert_eq!(
        written_methods(&runner),
        ["initialize", "session/new", "session/set_model", "session/prompt", "answer 100"]
    );
    let permission: Value = serde_json::from_str(&runner.written()[4]).unwrap();
    assert_eq!(permission["result"]["outcome"], json!({"outcome": "selected", "optionId": "yes"}));
    assert_eq!(events[0], Event::Text { text: "writing".into() });
    assert!(matches!(&events[1], Event::ToolCall { name, .. } if name == "Edit"));
    assert_eq!(events[2], Event::ToolResult { id: Some("t1".into()), error: false, text: "saved".into() });
    assert_eq!(runner.calls()[0].argv(), ["/opt/agent", "--acp"]);
}

#[test]
fn a_write_the_policy_does_not_grant_is_refused() {
    let runner = Arc::new(FakeDuplexRunner::new(|_| Ok(agent())));
    let i = instance(runner.clone());
    let req = request(Policy { tools: vec![Tool::Read], ..Policy::default() });
    let id = InstanceId::new("gemini").unwrap();
    let mut events = Vec::new();
    i.run(&Run { request: &req, instance: &id, model: "default", effort: None }, &Cancel::new(), &mut |e| {
        events.push(e);
    })
    .unwrap();
    let permission: Value = serde_json::from_str(&runner.written()[3]).unwrap();
    assert_eq!(permission["result"]["outcome"], json!({"outcome": "selected", "optionId": "no"}));
    assert!(events
        .iter()
        .any(|e| matches!(e, Event::ToolResult { error: true, text, .. } if text.contains("no writing"))));
}

#[test]
fn a_resumed_run_loads_and_drops_the_replay() {
    let runner = Arc::new(FakeDuplexRunner::new(|_| Ok(agent())));
    let i = instance(runner.clone());
    let mut req = request(writer());
    req.resume = Some(ResumeToken("sess-1".into()));
    let id = InstanceId::new("gemini").unwrap();
    let mut events = Vec::new();
    i.run(&Run { request: &req, instance: &id, model: "default", effort: None }, &Cancel::new(), &mut |e| {
        events.push(e);
    })
    .unwrap();
    assert_eq!(written_methods(&runner)[1], "session/load");
    assert!(!events.iter().any(|e| matches!(e, Event::Text { text } if text == "old history")));
}

#[test]
fn a_model_the_agent_does_not_offer_fails_the_run() {
    let runner = Arc::new(FakeDuplexRunner::new(|_| Ok(agent())));
    let i = instance(runner);
    let req = request(writer());
    let id = InstanceId::new("gemini").unwrap();
    let report =
        i.run(&Run { request: &req, instance: &id, model: "m9", effort: None }, &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(report.error.as_deref(), Some("the agent does not offer model m9 (offered: m1, m2)"));
}

#[test]
fn settings_and_capabilities() {
    let err = Acp::new().create(InstanceId::new("a").unwrap(), &Settings::new(), &Env::new()).err().unwrap();
    assert!(err.to_string().contains("command must name the agent"));
    let Value::Object(s) = json!({"command": ["agent"]}) else { unreachable!() };
    let plain = Acp::new().create(InstanceId::new("a").unwrap(), &s, &Env::new()).unwrap();
    assert!(!plain.capabilities().path_guard);
    assert!(!plain.health().usable());
}

struct AcpFixture;

impl Fixture for AcpFixture {
    fn instance(&self, behaviour: &Behaviour) -> Arc<dyn Instance> {
        let behaviour = behaviour.clone();
        let runner = FakeDuplexRunner::new(move |_| {
            let behaviour = behaviour.clone();
            Ok(Box::new(move |written: &str| {
                let m: Value = serde_json::from_str(written).unwrap();
                let id = m.get("id").cloned().unwrap_or(Value::Null);
                match (m.get("method").and_then(Value::as_str), &behaviour) {
                    (Some("initialize"), Behaviour::ExitWith(code)) => Reply::exit(*code),
                    (Some("initialize"), _) => Reply::lines([answer(&id, json!({}))]),
                    (Some("session/new"), _) => Reply::lines([answer(&id, json!({"sessionId": "s"}))]),
                    (Some("session/prompt"), Behaviour::Succeed { text }) => Reply::lines([
                        update(
                            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
                        ),
                        answer(&id, json!({"stopReason": "end_turn"})),
                    ]),
                    _ => Reply::nothing(),
                }
            }) as Responder)
        });
        instance(Arc::new(runner))
    }

    fn model(&self) -> String {
        "default".into()
    }
}

#[test]
fn the_driver_conforms() {
    conformance::assert_conforms(&AcpFixture);
}
