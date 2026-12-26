//! Turns over a scripted model and a fake tool host.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use am_agent_loop::{
    Agent, ApprovalRequest, Approvals, CompactOutcome, CompactReason, Compaction, Conversation, Decision, EndReason,
    Gate, Inbox, LoopConfig, LoopEvent, ToolHost, ToolInfo, ToolOutput, TurnContext, ABORTED_BEFORE_DISPATCH,
    COMPACTED_PREAMBLE, COMPACT_PROMPT, OUTCOME_UNKNOWN,
};
use am_backend_proto::{CallEnd, CallError, Cancel, Event, Message, Reply, Section, Stop, ToolCall, ToolSpec, Usage};
use am_backend_testkit::{FakeModel, Scripted};
use serde_json::json;

/// Tools: `read` (read-only, 100 ms), `write` (asks first), `slow` (runs until cancelled), `refused`, `nudge`
/// (leaves input in the inbox), `boom` (panics).
#[derive(Default)]
struct Tools {
    running: AtomicUsize,
    most_at_once: AtomicUsize,
    ran: Mutex<Vec<String>>,
    inbox: Mutex<Option<Inbox>>,
}

impl ToolHost for Tools {
    fn tools(&self) -> Vec<ToolInfo> {
        ["read", "write", "slow", "refused", "nudge", "boom"]
            .iter()
            .map(|name| ToolInfo {
                spec: ToolSpec { name: (*name).into(), description: format!("The {name} tool."), schema: json!({}) },
                read_only: *name == "read",
            })
            .collect()
    }

    fn gate(&self, call: &ToolCall) -> Gate {
        match call.name.as_str() {
            "write" => Gate::Ask { summary: format!("write {}", call.input) },
            "refused" => Gate::Refuse { reason: "Not in this book.".into() },
            _ => Gate::Run,
        }
    }

    #[allow(clippy::panic, reason = "the boom tool stands for a tool that panics")]
    fn run(&self, call: &ToolCall, cancel: &Cancel) -> ToolOutput {
        self.ran.lock().unwrap_or_else(PoisonError::into_inner).push(call.id.clone());
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most_at_once.fetch_max(now, Ordering::SeqCst);
        let out = match call.name.as_str() {
            "read" => {
                thread::sleep(Duration::from_millis(100));
                ToolOutput::ok(format!("read {}", call.id))
            }
            "slow" => {
                while !cancel.is_cancelled() {
                    thread::sleep(Duration::from_millis(5));
                }
                ToolOutput::failed("stopped")
            }
            "nudge" => {
                if let Some(inbox) = &*self.inbox.lock().unwrap_or_else(PoisonError::into_inner) {
                    inbox.push("also this");
                }
                ToolOutput::ok("nudged")
            }
            "boom" => panic!("the tool broke"),
            _ => ToolOutput::ok("wrote"),
        };
        self.running.fetch_sub(1, Ordering::SeqCst);
        out
    }
}

impl Tools {
    fn ran(&self) -> Vec<String> {
        self.ran.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

struct Always(Decision);

impl Approvals for Always {
    fn ask(&self, _: &ApprovalRequest, _: &Cancel) -> Decision {
        self.0.clone()
    }
}

fn call(id: &str, name: &str) -> ToolCall {
    ToolCall { id: id.into(), name: name.into(), input: json!({"id": id}) }
}

/// A reply asking for these calls at once.
fn calls(list: &[(&str, &str)]) -> Scripted {
    let calls: Vec<ToolCall> = list.iter().map(|(id, name)| call(id, name)).collect();
    let events = calls
        .iter()
        .map(|c| Event::ToolCall { id: Some(c.id.clone()), name: c.name.clone(), input: c.input.clone() })
        .collect();
    Scripted::Answer {
        events,
        end: CallEnd {
            reply: Reply { text: String::new(), calls },
            stop: Stop::ToolUse,
            usage: Usage { input: 10, output: 2, ..Usage::default() },
            model: "fake".into(),
            provider: None,
        },
    }
}

fn agent(model: &FakeModel, tools: &Arc<Tools>) -> Agent {
    let prompt = vec![Section::new("role", "You help.")];
    Agent::new(Arc::new(model.clone()), tools.clone(), Arc::new(prompt), LoopConfig::new("fake"))
}

fn run(agent: &mut Agent, input: &str, cancel: &Cancel) -> (am_agent_loop::TurnEnd, Vec<LoopEvent>) {
    let mut events = Vec::new();
    let end = agent.run_turn(input, cancel, &mut |e| events.push(e));
    (end, events)
}

fn result_of<'a>(agent: &'a Agent, id: &str) -> Option<(&'a str, bool)> {
    agent.conversation().messages.iter().find_map(|m| match m {
        Message::ToolResult { id: i, error, text } if i == id => Some((text.as_str(), *error)),
        _ => None,
    })
}

/// Every call has exactly one result, right after its reply.
fn assert_paired(agent: &Agent) {
    let messages = &agent.conversation().messages;
    assert_eq!(Conversation { messages: messages.clone() }.paired().messages, *messages, "history not paired");
}

#[test]
fn a_plain_answer_ends_the_turn() {
    let model = FakeModel::new(vec![Scripted::say("hi")]);
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools);
    let (end, events) = run(&mut a, "hello", &Cancel::new());
    assert_eq!(end.reason, EndReason::Done);
    assert_eq!((end.steps, end.usage.input), (1, 10));
    assert_eq!(a.conversation().messages.len(), 2);
    assert!(matches!(events.first(), Some(LoopEvent::TurnStarted { turn: 1 })));
    assert!(matches!(events.last(), Some(LoopEvent::TurnEnded { turn: 1, .. })));
    let request = &model.requests()[0];
    assert_eq!(request.system[0].text, "You help.");
    assert_eq!(request.tools.len(), 6);
}

#[test]
fn tool_rounds_feed_results_back() {
    let model = FakeModel::new(vec![
        calls(&[("c1", "read")]),
        calls(&[("c2", "write"), ("c3", "refused")]),
        Scripted::say("done"),
    ]);
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools).with_approvals(Arc::new(Always(Decision::Allow)));
    let (end, _) = run(&mut a, "go", &Cancel::new());
    assert_eq!(end.reason, EndReason::Done);
    assert_eq!(end.steps, 3);
    assert_eq!(result_of(&a, "c1"), Some(("read c1", false)));
    assert_eq!(result_of(&a, "c2"), Some(("wrote", false)));
    assert_eq!(result_of(&a, "c3"), Some(("Not in this book.", true)));
    assert_eq!(tools.ran(), ["c1", "c2"]);
    let second = &model.requests()[1];
    assert!(matches!(second.messages.last(), Some(Message::ToolResult { id, .. }) if id == "c1"));
    assert_paired(&a);
}

#[test]
fn read_only_calls_run_at_once_and_answer_in_order() {
    let model = FakeModel::new(vec![
        calls(&[("r1", "read"), ("r2", "read"), ("r3", "read"), ("w", "write")]),
        Scripted::say("ok"),
    ]);
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools);
    let (end, _) = run(&mut a, "go", &Cancel::new());
    assert_eq!(end.reason, EndReason::Done);
    assert_eq!(tools.most_at_once.load(Ordering::SeqCst), 3);
    let ids: Vec<&str> = a
        .conversation()
        .messages
        .iter()
        .filter_map(|m| if let Message::ToolResult { id, .. } = m { Some(id.as_str()) } else { None })
        .collect();
    assert_eq!(ids, ["r1", "r2", "r3", "w"]);
}

#[test]
fn approval_allow_reject_and_unavailable() {
    for (decision, ran, text) in [
        (Some(Decision::Allow), true, "wrote"),
        (Some(Decision::Reject { reason: Some("not now".into()) }), false, "The user rejected this call: not now"),
        (None, false, "Not run: no one could approve this call."),
    ] {
        let model = FakeModel::new(vec![calls(&[("w", "write")]), Scripted::say("ok")]);
        let tools = Arc::new(Tools::default());
        let mut a = agent(&model, &tools);
        if let Some(d) = decision {
            a = a.with_approvals(Arc::new(Always(d)));
        }
        let (_, events) = run(&mut a, "go", &Cancel::new());
        assert_eq!(tools.ran().is_empty(), !ran);
        assert_eq!(result_of(&a, "w").map(|r| r.0), Some(text));
        assert!(events
            .iter()
            .any(|e| matches!(e, LoopEvent::ApprovalAsked { summary, .. } if summary.contains("write"))));
    }
}

#[test]
fn a_cancel_during_the_stream_keeps_the_delivered_prefix() {
    let words: Vec<Event> =
        ["one ", "two ", "three ", "four ", "five"].iter().map(|w| Event::Text { text: (*w).into() }).collect();
    let end = CallEnd {
        reply: Reply { text: "one two three four five".into(), calls: vec![] },
        stop: Stop::EndTurn,
        usage: Usage::default(),
        model: "fake".into(),
        provider: None,
    };
    let model = FakeModel::new(vec![Scripted::Answer { events: words, end }]).delay(Duration::from_millis(50));
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools);
    let cancel = Cancel::new();
    let later = cancel.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(130));
        later.cancel();
    });
    let (end, events) = run(&mut a, "go", &cancel);
    assert_eq!(end.reason, EndReason::Cancelled);
    let Some(Message::Assistant { reply }) = a.conversation().messages.last() else { panic!("no prefix kept") };
    assert!(reply.text.starts_with("one ") && reply.text.len() < 23, "{:?}", reply.text);
    assert!(events.iter().any(|e| matches!(e, LoopEvent::StepFailed { error: CallError::Cancelled, .. })));
}

#[test]
fn a_cancel_during_tools_aborts_the_rest() {
    let model = FakeModel::new(vec![calls(&[("s", "slow"), ("r", "read")])]);
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools);
    let cancel = Cancel::new();
    let later = cancel.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        later.cancel();
    });
    let (end, _) = run(&mut a, "go", &cancel);
    assert_eq!(end.reason, EndReason::Cancelled);
    assert_eq!(result_of(&a, "s"), Some(("stopped", true)));
    assert_eq!(result_of(&a, "r"), Some((ABORTED_BEFORE_DISPATCH, true)));
    assert_eq!(tools.ran(), ["s"]);
    assert_paired(&a);
}

#[test]
fn a_model_error_mid_turn_ends_it_paired() {
    let model = FakeModel::new(vec![
        calls(&[("c1", "read")]),
        Scripted::Fail(CallError::Status { code: 500, body: "down".into() }),
    ]);
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools);
    let (end, _) = run(&mut a, "go", &Cancel::new());
    assert_eq!(end.reason, EndReason::Failed { error: CallError::Status { code: 500, body: "down".into() } });
    assert!(matches!(a.conversation().messages.last(), Some(Message::ToolResult { id, .. }) if id == "c1"));
    assert_paired(&a);
}

#[test]
fn a_panicking_tool_has_an_unknown_outcome() {
    let model = FakeModel::new(vec![calls(&[("b", "boom")]), Scripted::say("ok")]);
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools);
    let (end, _) = run(&mut a, "go", &Cancel::new());
    assert_eq!(end.reason, EndReason::Done);
    assert_eq!(result_of(&a, "b"), Some((OUTCOME_UNKNOWN, true)));
}

#[test]
fn input_left_in_the_inbox_joins_the_next_step() {
    let model = FakeModel::new(vec![calls(&[("n", "nudge")]), Scripted::say("ok")]);
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools);
    *tools.inbox.lock().unwrap() = Some(a.inbox());
    let (end, events) = run(&mut a, "go", &Cancel::new());
    assert_eq!(end.reason, EndReason::Done);
    assert!(events.iter().any(|e| matches!(e, LoopEvent::InboxClaimed { count: 1 })));
    let second = &model.requests()[1];
    assert_eq!(second.messages.last(), Some(&Message::user("also this")));
}

#[test]
fn the_step_cap_ends_a_turn_paired() {
    let model = FakeModel::new(vec![calls(&[("a", "read")]), calls(&[("b", "read")]), calls(&[("c", "read")])]);
    let tools = Arc::new(Tools::default());
    let mut config = LoopConfig::new("fake");
    config.max_steps = 2;
    let mut a = Agent::new(Arc::new(model.clone()), tools.clone(), Arc::new(Vec::<Section>::new()), config);
    let (end, _) = run(&mut a, "go", &Cancel::new());
    assert_eq!((end.reason, end.steps), (EndReason::MaxSteps, 2));
    assert_paired(&a);
}

#[test]
fn a_snapshot_restores_and_the_turn_goes_on() {
    let model = FakeModel::new(vec![Scripted::say("first")]);
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools);
    run(&mut a, "one", &Cancel::new());
    let saved = serde_json::to_string(a.conversation()).unwrap();

    let model = FakeModel::new(vec![Scripted::say("second")]);
    let mut b = agent(&model, &tools);
    let mut restored: Conversation = serde_json::from_str(&saved).unwrap();
    restored
        .messages
        .push(Message::Assistant { reply: Reply { text: String::new(), calls: vec![call("lost", "write")] } });
    b.restore(restored);
    let (end, _) = run(&mut b, "two", &Cancel::new());
    assert_eq!(end.reason, EndReason::Done);
    let sent = &model.requests()[0].messages;
    assert_eq!(sent[0], Message::user("one"));
    assert_eq!(result_of(&b, "lost"), Some((OUTCOME_UNKNOWN, true)));
    assert_eq!(sent.last(), Some(&Message::user("two")));
    assert_paired(&b);
}

fn resume(agent: &mut Agent) -> (am_agent_loop::TurnEnd, Vec<LoopEvent>) {
    let mut events = Vec::new();
    let end = agent.resume(&Cancel::new(), &mut |e| events.push(e));
    (end, events)
}

fn users(messages: &[Message]) -> Vec<&str> {
    messages
        .iter()
        .filter_map(|m| match m {
            Message::User { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_turn_that_failed_before_any_answer_resumes_without_asking_twice() {
    let model = FakeModel::new(vec![
        Scripted::Fail(CallError::Status { code: 400, body: "bad".into() }),
        Scripted::say("here"),
    ]);
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools);
    run(&mut a, "go", &Cancel::new());
    let (end, events) = resume(&mut a);
    assert_eq!(end.reason, EndReason::Done);
    assert!(!events.iter().any(|e| matches!(e, LoopEvent::Appended { message: Message::User { .. } })));
    let sent = &model.requests()[1].messages;
    assert_eq!(users(sent), ["go"], "the prompt is sent once");
}

#[test]
fn a_turn_that_failed_after_a_tool_resumes_without_running_it_again() {
    let model = FakeModel::new(vec![
        calls(&[("c1", "read")]),
        Scripted::Fail(CallError::Status { code: 500, body: "down".into() }),
        Scripted::say("done"),
    ]);
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools);
    run(&mut a, "go", &Cancel::new());
    let (end, _) = resume(&mut a);
    assert_eq!(end.reason, EndReason::Done);
    assert_eq!(*tools.ran.lock().unwrap_or_else(PoisonError::into_inner), ["c1"], "the call ran once");
    let sent = &model.requests()[2].messages;
    assert_eq!(users(sent), ["go"]);
    assert!(matches!(sent.last(), Some(Message::ToolResult { id, .. }) if id == "c1"));
    assert_paired(&a);
}

#[test]
fn a_turn_that_ended_on_its_own_answer_resumes_with_the_continue_message() {
    let cut = Scripted::Answer {
        events: vec![Event::Text { text: "half".into() }],
        end: CallEnd {
            reply: Reply { text: "half".into(), calls: Vec::new() },
            stop: Stop::MaxTokens,
            usage: Usage::default(),
            model: "fake".into(),
            provider: None,
        },
    };
    let model = FakeModel::new(vec![cut, Scripted::say("rest")]);
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools);
    let (end, _) = run(&mut a, "go", &Cancel::new());
    assert_eq!(end.reason, EndReason::Truncated);
    resume(&mut a);
    assert_eq!(users(&model.requests()[1].messages), ["go", am_agent_loop::RESUME]);
}

#[test]
fn an_unknown_tool_is_answered_as_an_error() {
    let model = FakeModel::new(vec![calls(&[("x", "fly")]), Scripted::say("ok")]);
    let tools = Arc::new(Tools::default());
    let mut a = agent(&model, &tools);
    run(&mut a, "go", &Cancel::new());
    assert_eq!(result_of(&a, "x"), Some(("There is no tool named fly.", true)));
}

/// Context that changes between turns: the first turn's block, none on the second, a new block on the third.
struct Changing(Mutex<Vec<Option<String>>>);

impl TurnContext for Changing {
    fn context(&self) -> Option<String> {
        let mut left = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if left.is_empty() {
            None
        } else {
            left.remove(0)
        }
    }
}

#[test]
fn every_request_extends_the_one_before_byte_for_byte() {
    let model = FakeModel::new(vec![
        Scripted::call_tool("c1", "read", json!({})),
        Scripted::say("first"),
        Scripted::say("second"),
        Scripted::say("third"),
    ]);
    let tools = Arc::new(Tools::default());
    let context =
        Changing(Mutex::new(vec![Some("<state>one</state>".into()), None, Some("<state>two</state>".into())]));
    let mut config = LoopConfig::new("fake");
    config.cache_key = Some("conv-1".into());
    let prompt = vec![Section::new("role", "You help.")];
    let mut a =
        Agent::new(Arc::new(model.clone()), tools.clone(), Arc::new(prompt), config).with_context(Arc::new(context));
    for input in ["a", "b", "c"] {
        run(&mut a, input, &Cancel::new());
    }
    let requests = model.requests();
    assert_eq!(requests.len(), 4);
    for pair in requests.windows(2) {
        let (before, after) = (&pair[0], &pair[1]);
        assert_eq!(before.system, after.system);
        assert_eq!(before.tools, after.tools);
        assert_eq!(after.cache_key.as_deref(), Some("conv-1"));
        assert!(after.messages.starts_with(&before.messages), "a request rewrote what an earlier one sent");
    }
    let users: Vec<&str> = requests[3]
        .messages
        .iter()
        .filter_map(|m| match m {
            Message::User { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(users, ["<state>one</state>\n\na", "b", "<state>two</state>\n\nc"]);
}

/// An answer whose call held `input` tokens.
fn said(text: &str, input: u64) -> Scripted {
    Scripted::Answer {
        events: vec![Event::Text { text: text.into() }],
        end: CallEnd {
            reply: Reply { text: text.into(), calls: Vec::new() },
            stop: Stop::EndTurn,
            usage: Usage { input, output: 5, ..Usage::default() },
            model: "fake".into(),
            provider: None,
        },
    }
}

fn compacting(model: &FakeModel, tools: &Arc<Tools>, keep: u64) -> Agent {
    let prompt = vec![Section::new("role", "You help.")];
    let mut config = LoopConfig::new("fake");
    config.compact = Some(Compaction { window: 1_000, free: 100, keep });
    Agent::new(Arc::new(model.clone()), tools.clone(), Arc::new(prompt), config)
}

fn compactions(events: &[LoopEvent]) -> Vec<&LoopEvent> {
    events.iter().filter(|e| matches!(e, LoopEvent::Compacted { .. })).collect()
}

#[test]
fn a_full_context_is_summarized_before_the_next_call_and_the_newest_message_stays() {
    let model = FakeModel::new(vec![said("first", 950), said("the gist", 40), Scripted::say("answer")]);
    let tools = Arc::new(Tools::default());
    let mut agent = compacting(&model, &tools, 20);
    run(&mut agent, "one", &Cancel::new());
    let (end, events) = run(&mut agent, "two", &Cancel::new());
    assert_eq!(end.reason, EndReason::Done);
    let requests = model.requests();
    let asked = &requests[1].messages;
    assert_eq!(asked.len(), 3, "the span before the newest message, then the instruction: {asked:?}");
    assert_eq!(asked[2], Message::user(COMPACT_PROMPT));
    assert_eq!(requests[1].tools, requests[0].tools, "the same tools, so the cached prefix holds");
    let [LoopEvent::Compacted { reason, before, summary, kept, usage }] = compactions(&events)[..] else {
        unreachable!("{events:?}")
    };
    assert_eq!(
        (reason, *before, summary.as_deref(), *kept),
        (&CompactReason::Auto, Some(955), Some("the gist"), Some(1))
    );
    assert_eq!(usage.input, 40);
    assert_eq!(end.usage.input, 40 + 10, "the summary is counted in the turn");
    let messages = &agent.conversation().messages;
    let Message::User { text } = &messages[0] else { unreachable!("{messages:?}") };
    assert!(text.starts_with(COMPACTED_PREAMBLE) && text.contains("the gist"));
    assert_eq!(
        messages[1..3],
        [Message::user("two"), Message::Assistant { reply: Reply { text: "answer".into(), calls: Vec::new() } }]
    );
    assert_eq!(requests[2].messages, messages[..2], "the next call goes on from the summary");
}

#[test]
fn compaction_asked_for_summarizes_once_and_then_has_nothing_to_do() {
    let model = FakeModel::new(vec![Scripted::say("first"), Scripted::say("the gist")]);
    let tools = Arc::new(Tools::default());
    let mut agent = compacting(&model, &tools, 0);
    run(&mut agent, "one", &Cancel::new());
    let mut events = Vec::new();
    assert_eq!(agent.compact(&Cancel::new(), &mut |e| events.push(e)), CompactOutcome::Compacted);
    assert!(matches!(events.first(), Some(LoopEvent::Compacting { reason: CompactReason::Manual })), "{events:?}");
    assert!(matches!(
        compactions(&events)[..],
        [LoopEvent::Compacted { reason: CompactReason::Manual, kept: Some(0), .. }]
    ));
    assert_eq!(agent.conversation().messages.len(), 1);
    let again = agent.compact(&Cancel::new(), &mut |e| events.push(e));
    assert_eq!(again, CompactOutcome::Nothing, "a lone summary is not summarized again");
    assert_eq!(model.requests().len(), 2);
}

#[test]
fn a_failed_summary_leaves_the_conversation_and_the_turn_goes_on() {
    let down = Scripted::Fail(CallError::Status { code: 500, body: "down".into() });
    let model = FakeModel::new(vec![said("first", 950), down, Scripted::say("answer")]);
    let tools = Arc::new(Tools::default());
    let mut agent = compacting(&model, &tools, 20);
    run(&mut agent, "one", &Cancel::new());
    let (end, events) = run(&mut agent, "two", &Cancel::new());
    assert_eq!(end.reason, EndReason::Done);
    assert_eq!(compactions(&events).len(), 0, "{events:?}");
    let failed = events.iter().find_map(|e| match e {
        LoopEvent::CompactFailed { reason: CompactReason::Auto, error } => Some(error.as_str()),
        _ => None,
    });
    assert!(failed.is_some_and(|e| e.starts_with("the summary failed")), "{events:?}");
    assert_eq!(users(&agent.conversation().messages), ["one", "two"]);
}

#[test]
fn a_call_the_context_cannot_hold_is_compacted_for_and_sent_again_once() {
    let full = || Scripted::Fail(CallError::ContextFull { message: "prompt is too long".into() });
    let model =
        FakeModel::new(vec![Scripted::say("first"), full(), Scripted::say("the gist"), Scripted::say("answer")]);
    let tools = Arc::new(Tools::default());
    let mut first = agent(&model, &tools);
    run(&mut first, "one", &Cancel::new());
    let (end, events) = run(&mut first, "two", &Cancel::new());
    assert_eq!(end.reason, EndReason::Done, "{events:?}");
    assert_eq!(compactions(&events).len(), 1);
    assert_eq!(model.requests()[3].messages.len(), 2, "the summary and the newest message");

    let model = FakeModel::new(vec![Scripted::say("first"), full(), Scripted::say("the gist"), full()]);
    let mut again = agent(&model, &tools);
    run(&mut again, "one", &Cancel::new());
    let (end, _) = run(&mut again, "two", &Cancel::new());
    assert!(matches!(end.reason, EndReason::Failed { error: CallError::ContextFull { .. } }), "only once a turn");
}
