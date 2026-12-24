//! One tool call through the gate, the approval and the tool, as a tool server asks for it.

use std::sync::Arc;

use am_agent_loop::{
    ApprovalRequest, Approvals, Decision, Dispatch, Gate, LoopEvent, ToolHost, ToolInfo, ToolOutput,
    ABORTED_BEFORE_DISPATCH, OUTCOME_UNKNOWN,
};
use am_backend_proto::{Cancel, ToolCall, ToolSpec};
use serde_json::json;

struct Tools;

impl ToolHost for Tools {
    fn tools(&self) -> Vec<ToolInfo> {
        ["read", "write", "secret", "boom"]
            .iter()
            .map(|n| ToolInfo {
                spec: ToolSpec { name: (*n).into(), description: String::new(), schema: json!({}) },
                read_only: *n == "read",
            })
            .collect()
    }

    fn gate(&self, call: &ToolCall) -> Gate {
        match call.name.as_str() {
            "write" => Gate::Ask { summary: "write it".into() },
            "secret" => Gate::Refuse { reason: "not here".into() },
            _ => Gate::Run,
        }
    }

    #[allow(clippy::panic, reason = "the boom tool stands for a tool that panics")]
    fn run(&self, call: &ToolCall, _: &Cancel) -> ToolOutput {
        assert_ne!(call.name, "boom", "the tool broke");
        ToolOutput::ok(format!("{} done", call.name))
    }
}

struct Always(Decision);

impl Approvals for Always {
    fn ask(&self, _: &ApprovalRequest, _: &Cancel) -> Decision {
        self.0.clone()
    }
}

fn answer(name: &str, decision: Decision, cancel: &Cancel) -> (ToolOutput, Vec<LoopEvent>) {
    let mut events = Vec::new();
    let call = ToolCall { id: "c".into(), name: name.into(), input: json!({}) };
    let dispatch = Dispatch::new(Arc::new(Tools), Arc::new(Always(decision)));
    let out = dispatch.answer(&call, cancel, &mut |e| events.push(e));
    (out, events)
}

#[test]
fn a_call_is_gated_approved_and_run() {
    let go = Cancel::new();
    let (out, events) = answer("read", Decision::Unavailable, &go);
    assert_eq!(out, ToolOutput::ok("read done"));
    assert!(matches!(events[..], [LoopEvent::ToolStarted { .. }]));

    let (out, events) = answer("write", Decision::Allow, &go);
    assert_eq!(out, ToolOutput::ok("write done"));
    assert!(matches!(
        events[..],
        [LoopEvent::ApprovalAsked { .. }, LoopEvent::ApprovalDecided { .. }, LoopEvent::ToolStarted { .. }]
    ));

    let (out, events) = answer("write", Decision::Reject { reason: None }, &go);
    assert_eq!(out, ToolOutput::failed("The user rejected this call."));
    assert_eq!(events.len(), 2, "asked and decided, never started");
}

#[test]
fn what_may_not_run_does_not() {
    let go = Cancel::new();
    assert_eq!(answer("secret", Decision::Allow, &go).0, ToolOutput::failed("not here"));
    assert_eq!(answer("other", Decision::Allow, &go).0, ToolOutput::failed("There is no tool named other."));
    assert_eq!(answer("boom", Decision::Allow, &go).0, ToolOutput::failed(OUTCOME_UNKNOWN));
    let stopped = Cancel::new();
    stopped.cancel();
    assert_eq!(answer("read", Decision::Allow, &stopped).0, ToolOutput::failed(ABORTED_BEFORE_DISPATCH));
}
