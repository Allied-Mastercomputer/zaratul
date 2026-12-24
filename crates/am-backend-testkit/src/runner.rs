//! The cases every way of running a turn passes, so a host cannot tell them apart: the history told as it grows, every
//! call answered, a risky call asked about, a stop obeyed.

use std::sync::{Arc, Mutex, PoisonError};

use am_agent_loop::{
    ApprovalRequest, Approvals, Decision, EndReason, Gate, LoopEvent, ToolHost, ToolInfo, ToolOutput, TurnEnd,
    TurnRunner,
};
use am_backend_proto::{Cancel, Message, ToolCall, ToolSpec};
use serde_json::json;

/// A toy library: `shelf` reads one shelf, `label` writes its label and asks first.
#[derive(Debug, Default)]
pub struct Library {
    ran: Mutex<Vec<String>>,
}

impl Library {
    /// The tools run so far, by name.
    #[must_use]
    pub fn ran(&self) -> Vec<String> {
        self.ran.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl ToolHost for Library {
    fn tools(&self) -> Vec<ToolInfo> {
        ["shelf", "label"]
            .iter()
            .map(|name| ToolInfo {
                spec: ToolSpec {
                    name: (*name).into(),
                    description: format!("The {name} tool."),
                    schema: json!({"type": "object", "properties": {"n": {"type": "integer"}}, "required": ["n"]}),
                },
                read_only: *name == "shelf",
            })
            .collect()
    }

    fn gate(&self, call: &ToolCall) -> Gate {
        if call.name == "label" {
            Gate::Ask { summary: "write a label".into() }
        } else {
            Gate::Run
        }
    }

    fn run(&self, call: &ToolCall, _: &Cancel) -> ToolOutput {
        self.ran.lock().unwrap_or_else(PoisonError::into_inner).push(call.name.clone());
        ToolOutput::ok(format!("Shelf {}: a red book.", call.input["n"]))
    }
}

/// Approvals that always give one answer.
#[derive(Debug, Clone)]
pub struct Always(pub Decision);

impl Approvals for Always {
    fn ask(&self, _: &ApprovalRequest, _: &Cancel) -> Decision {
        self.0.clone()
    }
}

/// What the model does in a case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerCase {
    /// Answers in text.
    Say,
    /// Calls `shelf` once, then answers.
    Read,
    /// Calls `shelf` twice in one message, then answers.
    ReadTwo,
    /// Calls `label` once, hears that it was rejected, then answers.
    Write,
    /// Goes on until it is stopped.
    Endless,
}

/// What a runner's tests provide: a runner over `tools` and `approvals` whose model behaves as the case says.
/// `cancel` is the flag its turn will get.
pub trait RunnerFixture {
    /// The runner of one case, with an empty conversation.
    fn runner(
        &self,
        case: RunnerCase,
        tools: Arc<dyn ToolHost>,
        approvals: Arc<dyn Approvals>,
        cancel: &Cancel,
    ) -> Box<dyn TurnRunner>;
}

struct Played {
    runner: Box<dyn TurnRunner>,
    end: TurnEnd,
    events: Vec<LoopEvent>,
    tools: Arc<Library>,
}

fn play(fixture: &dyn RunnerFixture, case: RunnerCase) -> Played {
    let (tools, cancel) = (Arc::new(Library::default()), Cancel::new());
    let approvals = Arc::new(Always(Decision::Reject { reason: None }));
    let mut runner = fixture.runner(case, tools.clone(), approvals, &cancel);
    let mut events = Vec::new();
    let end = runner.run_turn("conformance", &cancel, &mut |e| {
        if case == RunnerCase::Endless && matches!(e, LoopEvent::StepStarted { .. }) {
            cancel.cancel();
        }
        events.push(e);
    });
    Played { runner, end, events, tools }
}

/// What holds after every turn; what does not.
fn broken(p: &Played, want: &EndReason) -> Vec<String> {
    let mut out = Vec::new();
    let mut expect = |holds: bool, what: String| {
        if !holds {
            out.push(what);
        }
    };
    let history = p.runner.conversation();
    let told: Vec<&Message> = p
        .events
        .iter()
        .filter_map(|e| if let LoopEvent::Appended { message } = e { Some(message) } else { None })
        .collect();
    expect(told == history.messages.iter().collect::<Vec<_>>(), "the events do not tell the history".into());
    expect(history.clone().paired() == *history, "a call has no result right after it".into());
    expect(matches!(history.messages.first(), Some(Message::User { .. })), "the input does not come first".into());
    expect(p.end.reason == *want, format!("ended as {:?}, wanted {want:?}", p.end.reason));
    expect(
        matches!(p.events.first(), Some(LoopEvent::TurnStarted { turn: 1 })),
        "the turn's start is not the first event".into(),
    );
    expect(
        matches!(p.events.last(), Some(LoopEvent::TurnEnded { turn: 1, end }) if *end == p.end),
        "the turn's end is not the last event".into(),
    );
    expect(p.runner.native().is_none_or(|n| n.holds(history)), "the program's session is behind the history".into());
    out
}

fn calls(messages: &[Message]) -> Vec<&ToolCall> {
    messages
        .iter()
        .filter_map(|m| if let Message::Assistant { reply } = m { Some(&reply.calls) } else { None })
        .flatten()
        .collect()
}

/// Every case, run against `fixture`; what failed, by case, none when the runner conforms.
#[must_use]
pub fn check_runner(fixture: &dyn RunnerFixture) -> Vec<String> {
    let mut out = Vec::new();
    let mut note =
        |case: RunnerCase, failures: Vec<String>| out.extend(failures.iter().map(|f| format!("{case:?}: {f}")));

    let p = play(fixture, RunnerCase::Say);
    note(RunnerCase::Say, broken(&p, &EndReason::Done));
    if p.runner.conversation().messages.len() != 2 {
        note(RunnerCase::Say, vec!["an answer is one message".into()]);
    }

    for (case, count) in [(RunnerCase::Read, 1), (RunnerCase::ReadTwo, 2)] {
        let p = play(fixture, case);
        note(case, broken(&p, &EndReason::Done));
        let messages = &p.runner.conversation().messages;
        let asked = calls(messages);
        if asked.len() != count || asked.iter().any(|c| c.name != "shelf") {
            note(case, vec![format!("calls {asked:?}, wanted {count} of shelf")]);
        }
        if p.tools.ran().len() != count {
            note(case, vec![format!("ran {:?}", p.tools.ran())]);
        }
        let first = messages.iter().filter(|m| matches!(m, Message::Assistant { .. })).count();
        if first != 2 {
            note(case, vec![format!("{first} replies, wanted the calls in one and the answer in another")]);
        }
    }

    let p = play(fixture, RunnerCase::Write);
    note(RunnerCase::Write, broken(&p, &EndReason::Done));
    let at = |test: fn(&LoopEvent) -> bool| p.events.iter().position(test);
    let told = at(|e| matches!(e, LoopEvent::Appended { message: Message::Assistant { .. } }));
    let asked = at(|e| matches!(e, LoopEvent::ApprovalAsked { .. }));
    if asked.is_none() || told > asked {
        note(RunnerCase::Write, vec!["the person is asked before the call is in the history".into()]);
    }
    if !p.tools.ran().is_empty() {
        note(RunnerCase::Write, vec!["a rejected call ran".into()]);
    }
    let heard =
        p.runner.conversation().messages.iter().any(
            |m| matches!(m, Message::ToolResult { error: true, text, .. } if text == "The user rejected this call."),
        );
    if !heard {
        note(RunnerCase::Write, vec!["the model does not hear of the rejection".into()]);
    }

    let p = play(fixture, RunnerCase::Endless);
    note(RunnerCase::Endless, broken(&p, &EndReason::Cancelled));
    out
}

/// Panic with every failed case when `fixture`'s runner does not conform; for a runner's tests.
pub fn assert_runner_conforms(fixture: &dyn RunnerFixture) {
    let failures = check_runner(fixture);
    assert!(failures.is_empty(), "the runner does not conform:\n{}", failures.join("\n"));
}
