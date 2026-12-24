//! The loop passes the cases every way of running a turn passes.

use std::sync::Arc;

use am_agent_loop::{Agent, Approvals, LoopConfig, ToolHost, TurnRunner};
use am_backend_proto::{CallEnd, Cancel, Event, Reply, Section, Stop, ToolCall, Usage};
use am_backend_testkit::{assert_runner_conforms, FakeModel, RunnerCase, RunnerFixture, Scripted};
use serde_json::json;

struct Loop;

fn two_shelves() -> Scripted {
    let call = |id: &str, n: u32| ToolCall { id: id.into(), name: "shelf".into(), input: json!({"n": n}) };
    let calls = vec![call("a", 1), call("b", 2)];
    let events = calls
        .iter()
        .map(|c| Event::ToolCall { id: Some(c.id.clone()), name: c.name.clone(), input: c.input.clone() })
        .collect();
    let reply = Reply { text: String::new(), calls };
    let end = CallEnd { reply, stop: Stop::ToolUse, usage: Usage::default(), model: "fake".into(), provider: None };
    Scripted::Answer { events, end }
}

impl RunnerFixture for Loop {
    fn runner(
        &self,
        case: RunnerCase,
        tools: Arc<dyn ToolHost>,
        approvals: Arc<dyn Approvals>,
        _: &Cancel,
    ) -> Box<dyn TurnRunner> {
        let script = match case {
            RunnerCase::Say => vec![Scripted::say("hello")],
            RunnerCase::Read => vec![Scripted::call_tool("a", "shelf", json!({"n": 3})), Scripted::say("a red book")],
            RunnerCase::ReadTwo => vec![two_shelves(), Scripted::say("two red books")],
            RunnerCase::Write => vec![Scripted::call_tool("a", "label", json!({"n": 4})), Scripted::say("not done")],
            RunnerCase::Endless => vec![Scripted::Hang],
        };
        let prompt = vec![Section::new("role", "You are the clerk.")];
        let model = Arc::new(FakeModel::new(script));
        Box::new(Agent::new(model, tools, Arc::new(prompt), LoopConfig::new("fake")).with_approvals(approvals))
    }
}

#[test]
fn the_loop_conforms() {
    assert_runner_conforms(&Loop);
}
