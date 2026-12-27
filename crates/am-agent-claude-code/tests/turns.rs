//! Turns over recorded runs of the real program.
#![allow(clippy::unwrap_used, reason = "test helpers: a failed unwrap is the report")]

mod replay;

use std::sync::Arc;

use am_agent_claude_code::ClaudeAgent;
use am_agent_loop::{
    CompactOutcome, CompactReason, Conversation, Decision, EndReason, LoopEvent, Native, NoApprovals, TurnEnd,
    TurnRunner, ABORTED_BEFORE_DISPATCH,
};
use am_backend_proto::{Cancel, Event, Message, Reply};
use am_backend_testkit::{Always, Library};
use replay::{agent, Local, Replays};

struct Ran {
    agent: ClaudeAgent,
    end: TurnEnd,
    events: Vec<LoopEvent>,
    runs: Arc<Replays>,
    tools: Arc<Library>,
}

fn run_from(tag: &str, runs: &[&'static str], input: &str, history: Conversation, native: Option<Native>) -> Ran {
    let (server, cancel, tools) = (Local::default(), Cancel::new(), Arc::new(Library::default()));
    let runs = Replays::new(runs, &server, &cancel);
    let by = Arc::new(Always(Decision::Reject { reason: None }));
    let mut agent = agent(tag, &runs, &server, tools.clone(), by);
    runs.steer_through(agent.inbox());
    agent.restore(history, native);
    let mut events = Vec::new();
    let end = agent.run_turn(input, &cancel, &mut |e| events.push(e));
    Ran { agent, end, events, runs, tools }
}

fn run(name: &'static str, input: &str) -> Ran {
    run_from(name, &[name], input, Conversation::default(), None)
}

impl Ran {
    fn messages(&self) -> &[Message] {
        &self.agent.conversation().messages
    }

    /// What every turn keeps, however it ended.
    fn sound(&self) {
        let told: Vec<Message> = self
            .events
            .iter()
            .filter_map(|e| if let LoopEvent::Appended { message } = e { Some(message.clone()) } else { None })
            .collect();
        let new = &self.messages()[self.messages().len() - told.len()..];
        assert_eq!(told, new, "the events tell the history");
        let paired = self.agent.conversation().clone().paired();
        assert_eq!(&paired, self.agent.conversation(), "every call has its result after it");
        assert!(matches!(self.events.first(), Some(LoopEvent::TurnStarted { .. })));
        assert!(matches!(self.events.last(), Some(LoopEvent::TurnEnded { .. })));
    }

    fn notices(&self) -> usize {
        self.events.iter().filter(|e| matches!(e, LoopEvent::Notice { .. })).count()
    }
}

fn result(messages: &[Message], n: usize) -> (&str, bool) {
    let mut results = messages.iter().filter_map(|m| match m {
        Message::ToolResult { text, error, .. } => Some((text.as_str(), *error)),
        _ => None,
    });
    results.nth(n).unwrap()
}

#[test]
fn a_plain_answer_streams_and_joins_the_history() {
    let r = run("plain", "Say hello.");
    r.sound();
    assert_eq!(r.end.reason, EndReason::Done);
    let [Message::User { text }, Message::Assistant { reply }] = r.messages() else {
        unreachable!("{:?}", r.messages())
    };
    assert_eq!(text, "Say hello.");
    let streamed: String = r
        .events
        .iter()
        .filter_map(
            |e| if let LoopEvent::Model { event: Event::Text { text } } = e { Some(text.as_str()) } else { None },
        )
        .collect();
    assert_eq!(streamed, reply.text);
    assert!(r.end.usage.output > 0 && r.end.usage.total() > r.end.usage.output);
    let native = r.agent.native().unwrap();
    assert_eq!((native.runner.as_str(), native.seen), ("claude", 2));
    assert!(native.holds(r.agent.conversation()));
    assert_eq!(r.notices(), 0);
}

#[test]
fn a_compaction_by_the_program_is_told_in_its_place() {
    let r = run("compact", "Say hello.");
    r.sound();
    let at = r.events.iter().position(|e| matches!(e, LoopEvent::Compacted { .. })).unwrap();
    let want = LoopEvent::Compacted {
        reason: CompactReason::Auto,
        before: Some(160_000),
        summary: None,
        kept: None,
        usage: am_backend_proto::Usage::default(),
    };
    assert_eq!(r.events[at], want);
    let text = r.events.iter().position(|e| matches!(e, LoopEvent::Model { event: Event::Text { .. } })).unwrap();
    assert!(at < text, "told before the answer that follows it");
    assert_eq!(r.notices(), 0);
}

#[test]
fn the_program_gets_our_prompt_and_tools_and_no_key() {
    let r = run("plain", "Say hello.");
    let args = r.runs.args(0);
    let after = |flag: &str| args[args.iter().position(|a| a == flag).unwrap() + 1].clone();
    assert_eq!((after("--tools"), after("--setting-sources")), (String::new(), String::new()));
    assert_eq!(after("--allowedTools"), "mcp__host");
    assert!(args.iter().any(|a| a == "--strict-mcp-config") && !args.iter().any(|a| a == "--resume"));
    assert!(args.iter().any(|a| a == "--disable-slash-commands"), "no text of the person's runs a command");
    assert_eq!(std::fs::read_to_string(after("--system-prompt-file")).unwrap(), "You are the clerk.\n\nBe short.");
    assert!(!std::path::Path::new(&after("--mcp-config")).exists(), "the token's file is gone after the turn");
    let cmd = r.runs.commands.lock().unwrap()[0].clone();
    let runtime = std::path::PathBuf::from(&cmd.env[1].1);
    assert_eq!(cmd.env, [("HOME".into(), "/home/x".into()), ("XDG_RUNTIME_DIR".into(), runtime.clone().into())]);
    assert!(runtime.starts_with(cmd.cwd.unwrap()), "no other session finds the program in a runtime folder of its own");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(&runtime).unwrap().permissions().mode() & 0o777, 0o700);
    }
}

#[test]
fn a_tool_call_runs_here_under_its_own_name() {
    let r = run("tool", "What is on shelf 3?");
    r.sound();
    assert_eq!(r.end.reason, EndReason::Done);
    assert_eq!((r.messages().len(), r.end.steps), (4, 2));
    let Message::Assistant { reply: Reply { calls, .. } } = &r.messages()[1] else { unreachable!() };
    assert_eq!(calls[0].name, "shelf");
    assert_eq!(result(r.messages(), 0), ("Shelf 3: a red book.", false));
    assert_eq!(r.tools.ran(), ["shelf"]);
}

#[test]
fn two_calls_of_one_message_stay_in_one_message() {
    let r = run("parallel", "Read shelves 1 and 2 at the same time, then tell me both.");
    r.sound();
    let Message::Assistant { reply: Reply { calls, .. } } = &r.messages()[1] else { unreachable!() };
    assert_eq!(calls.len(), 2);
    assert_eq!((result(r.messages(), 0).1, result(r.messages(), 1).1), (false, false));
}

#[test]
fn a_rejected_call_does_not_run_and_the_model_hears_it() {
    let r = run("refused", "Label shelf 4 with the text 'maps'.");
    r.sound();
    assert_eq!(r.end.reason, EndReason::Done);
    assert_eq!(result(r.messages(), 0), ("The user rejected this call.", true));
    assert_eq!(r.tools.ran(), Vec::<String>::new());
    let asked = r.events.iter().position(|e| matches!(e, LoopEvent::ApprovalAsked { .. })).unwrap();
    let told = r.events.iter().position(
        |e| matches!(e, LoopEvent::Appended { message: Message::Assistant { reply } } if !reply.calls.is_empty()),
    );
    assert!(told.unwrap() < asked, "the call is in the history before anyone is asked");
}

#[test]
fn stopping_keeps_what_was_said() {
    let r = run("stop_text", "Write a story.");
    r.sound();
    assert_eq!(r.end.reason, EndReason::Cancelled);
    let Some(Message::Assistant { reply }) = r.messages().last() else { unreachable!() };
    assert_ne!(reply.text, "");
    assert!(r.agent.native().unwrap().holds(r.agent.conversation()), "the next turn can go on from here");
}

#[test]
fn stopping_a_turn_answers_its_calls() {
    let (server, cancel) = (Local::default(), Cancel::new());
    let runs = Replays::new(&["stop_tool"], &server, &cancel);
    let mut agent = agent("stop_tool", &runs, &server, Arc::new(Library::default()), Arc::new(NoApprovals));
    // stopped before the call could start: it is answered as never run
    let end = agent.run_turn("What is on shelf 3?", &cancel, &mut |e| {
        if matches!(e, LoopEvent::Model { event: Event::ToolCall { .. } }) {
            cancel.cancel();
        }
    });
    assert_eq!(end.reason, EndReason::Cancelled);
    let messages = &agent.conversation().messages;
    assert_eq!(messages.len(), 3, "{messages:?}");
    assert_eq!(result(messages, 0), (ABORTED_BEFORE_DISPATCH, true));
}

#[test]
fn a_message_during_the_turn_reaches_the_model() {
    let r = run("steer", "What is on shelf 5?");
    r.sound();
    assert_eq!(r.end.reason, EndReason::Done);
    assert!(matches!(&r.messages()[3], Message::User { text } if text.contains("MANGO")), "{:?}", r.messages());
    assert_eq!(r.agent.inbox().take(), Vec::<String>::new());
}

fn earlier() -> Conversation {
    let reply = Reply { text: "Shelf 7 holds a red book.".into(), calls: Vec::new() };
    Conversation { messages: vec![Message::user("What is on shelf 7?"), Message::Assistant { reply }] }
}

fn kept(history: &Conversation, seen: usize) -> Native {
    Native { runner: "claude".into(), id: "s-1".into(), seen, digest: history.digest(seen) }
}

#[test]
fn a_session_goes_on_where_it_was() {
    let history = earlier();
    let r = run_from("resume", &["resume"], "Which shelf?", history.clone(), Some(kept(&history, 2)));
    r.sound();
    let args = r.runs.args(0);
    assert_eq!(args[args.iter().position(|a| a == "--resume").unwrap() + 1], "s-1");
    assert_eq!(r.runs.message(0), "Which shelf?");
    assert_eq!(r.notices(), 0);
}

#[test]
fn what_the_program_missed_is_handed_over() {
    let mut history = earlier();
    let native = kept(&history, 2);
    history.messages.push(Message::user("Call me Minh."));
    let r = run_from("missed", &["resume"], "Which shelf?", history, Some(native));
    let sent = r.runs.message(0);
    assert!(sent.contains("Call me Minh.") && !sent.contains("What is on shelf 7?"), "{sent}");
    assert!(sent.ends_with("\n\nWhich shelf?"));
    assert!(r.runs.args(0).iter().any(|a| a == "--resume"));
}

#[test]
fn a_changed_history_starts_a_new_session_with_a_handoff() {
    let history = earlier();
    let mut native = kept(&history, 2);
    native.digest = "another".into();
    let r = run_from("changed", &["plain"], "Say hello.", history, Some(native));
    assert!(!r.runs.args(0).iter().any(|a| a == "--resume"));
    assert!(r.runs.message(0).contains("[Historical user]\nWhat is on shelf 7?"));
    assert_eq!(r.notices(), 1);
}

#[test]
fn a_lost_session_is_replaced_in_the_same_turn() {
    let history = earlier();
    let r = run_from("lost", &["lost", "plain"], "Say hello.", history.clone(), Some(kept(&history, 2)));
    r.sound();
    assert_eq!(r.end.reason, EndReason::Done);
    assert_eq!(r.messages().len(), 4, "the person's message is told once");
    assert!(r.runs.message(1).contains("Shelf 7 holds a red book."));
    assert_eq!(r.notices(), 1);
    assert_ne!(r.agent.native().unwrap().id, "s-1");
}

#[test]
fn a_compaction_asked_for_runs_the_programs_command_on_its_session() {
    let mut r =
        run_from("compact_asked", &["compact_first", "compact_asked"], "Say hello.", Conversation::default(), None);
    let (before, native) = (r.agent.conversation().clone(), r.agent.native().unwrap());
    let mut events = Vec::new();
    let outcome = r.agent.compact(&Cancel::new(), &mut |e| events.push(e));
    assert_eq!(outcome, CompactOutcome::Compacted);
    let usage = am_backend_proto::Usage::default();
    let compacted =
        LoopEvent::Compacted { reason: CompactReason::Manual, before: Some(1004), summary: None, kept: None, usage };
    assert_eq!(events, [LoopEvent::Compacting { reason: CompactReason::Manual }, compacted]);
    let args = r.runs.args(1);
    assert_eq!(args[args.iter().position(|a| a == "--resume").unwrap() + 1], native.id);
    assert!(!args.iter().any(|a| a == "--disable-slash-commands"));
    assert_eq!(r.runs.message(1), "/compact");
    assert_eq!(r.agent.conversation(), &before, "the host's history stays whole");
    assert!(r.agent.native().unwrap().holds(r.agent.conversation()), "the next turn goes on from the session");
}

#[test]
fn without_the_programs_session_there_is_nothing_to_compact() {
    let (server, cancel) = (Local::default(), Cancel::new());
    let runs = Replays::new(&[], &server, &cancel);
    let by = Arc::new(Always(Decision::Reject { reason: None }));
    let mut agent = agent("compact_none", &runs, &server, Arc::new(Library::default()), by);
    agent.restore(earlier(), None);
    let mut events = Vec::new();
    assert_eq!(agent.compact(&cancel, &mut |e| events.push(e)), CompactOutcome::Nothing);
    assert!(events.is_empty() && runs.commands.lock().unwrap().is_empty());
}

#[test]
fn a_compaction_of_a_lost_session_fails_and_lets_it_go() {
    let (server, cancel) = (Local::default(), Cancel::new());
    let runs = Replays::new(&["lost"], &server, &cancel);
    let by = Arc::new(Always(Decision::Reject { reason: None }));
    let mut agent = agent("compact_lost", &runs, &server, Arc::new(Library::default()), by);
    let history = earlier();
    agent.restore(history.clone(), Some(kept(&history, 2)));
    let mut events = Vec::new();
    assert_eq!(agent.compact(&cancel, &mut |e| events.push(e)), CompactOutcome::Failed);
    assert!(
        matches!(events.last(), Some(LoopEvent::CompactFailed { reason: CompactReason::Manual, .. })),
        "{events:?}"
    );
    assert!(agent.native().is_none());
}
