//! Sessions over fake instances: resume, switches, handoff, one turn at a time, delegation.
#![allow(clippy::unwrap_used, clippy::panic, reason = "test helpers: a failed unwrap or a panic is the report")]

use std::sync::Arc;
use std::time::Duration;

use am_backend_proto::{Alias, Cancel, Env, Event, Exit, InstanceId, Policy, SelectionTransition, Tool};
use am_backend_router::{Config, Registry, Router};
use am_backend_session::{DelegationPolicy, HistoryItem, Role, SessionConfig, SessionError, Sessions, Transition};
use am_backend_testkit::{FakeDriver, FakeInstance, Step};
use serde_json::json;

fn alias(s: &str) -> Alias {
    Alias::new(s).unwrap()
}

struct World {
    claude: FakeInstance,
    dsh: FakeInstance,
    sessions: Sessions,
}

fn world(claude_script: Vec<Step>) -> World {
    let claude = FakeInstance::new(InstanceId::new("claude").unwrap())
        .conversational(SelectionTransition::ApplyNextTurn)
        .script(claude_script);
    let dsh = FakeInstance::new(InstanceId::new("dsh").unwrap());
    let registry = Registry::new().with(FakeDriver::new().with(claude.clone()).with(dsh.clone()));
    let config: Config = serde_json::from_value(json!({
        "backends": { "claude": { "driver": "fake" }, "dsh": { "driver": "fake" } },
        "models": {
            "strong": { "backend": "claude", "model": "opus" },
            "main": { "backend": "claude", "model": "sonnet" },
            "cheap": { "backend": "dsh", "model": "deepseek-flash" }
        }
    }))
    .unwrap();
    let router = Arc::new(Router::new(&registry, config, &Env::new()).unwrap());
    let scratch = std::env::temp_dir().join(format!("am-backend-session-{}", std::process::id()));
    let sessions = Sessions::new(router, SessionConfig::new(scratch))
        .with_delegation(DelegationPolicy::default().allow(alias("strong"), alias("cheap")));
    World { claude, dsh, sessions }
}

fn history() -> Vec<HistoryItem> {
    vec![
        HistoryItem { id: "h1".into(), role: Role::User, text: "plan chapter 3".into() },
        HistoryItem { id: "h2".into(), role: Role::Assistant, text: "here is the plan".into() },
    ]
}

fn policy() -> Policy {
    Policy { tools: vec![Tool::Read, Tool::Write], ..Policy::default() }
}

#[test]
fn turns_resume_and_a_model_change_in_place_adds_a_notice() {
    let w = world(vec![Step::Exit(Exit::Code(0))]);
    let id = w.sessions.open(alias("strong"), "/w".into(), policy()).unwrap();
    for prompt in ["one", "two"] {
        w.sessions.turn(&id, prompt, &history(), &Cancel::new(), &mut |_| {}).unwrap();
    }
    assert_eq!(w.sessions.switch(&id, alias("main")).unwrap(), Transition::SwitchModelInPlace);
    w.sessions.turn(&id, "three", &history(), &Cancel::new(), &mut |_| {}).unwrap();
    let runs = w.claude.runs();
    assert_eq!(
        runs.iter().map(|r| r.resume.as_deref()).collect::<Vec<_>>(),
        [None, Some("claude-1"), Some("claude-2")]
    );
    assert_eq!(runs[2].model, "sonnet");
    assert!(runs[2].prompt.starts_with("[Model changed: the turns above were answered by claude/opus"));
    assert!(runs[2].prompt.ends_with("three"));
    assert_eq!(runs[1].prompt, "two");
}

#[test]
fn another_instance_starts_anew_with_a_handoff() {
    let w = world(vec![Step::Exit(Exit::Code(0))]);
    let id = w.sessions.open(alias("strong"), "/w".into(), policy()).unwrap();
    w.sessions.turn(&id, "one", &history(), &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(w.sessions.switch(&id, alias("cheap")).unwrap(), Transition::NewWithHandoff);
    let b = w.sessions.binding(&id).unwrap();
    assert_eq!((b.instance.as_str(), b.model.as_str()), ("dsh", "deepseek-flash"));
    w.sessions.turn(&id, "two", &history(), &Cancel::new(), &mut |_| {}).unwrap();
    w.sessions.turn(&id, "three", &history(), &Cancel::new(), &mut |_| {}).unwrap();
    let runs = w.dsh.runs();
    assert!(runs.iter().all(|r| r.resume.is_none()));
    for (run, prompt) in runs.iter().zip(["two", "three"]) {
        assert!(run.prompt.starts_with("[Conversation handoff: 2 of 2 earlier items follow]"), "{}", run.prompt);
        assert!(run.prompt.contains("[Historical assistant]\nhere is the plan"));
        assert!(run.prompt.ends_with(prompt));
    }
}

#[test]
fn one_turn_at_a_time() {
    let w = Arc::new(world(vec![Step::Hang]));
    let id = w.sessions.open(alias("strong"), "/w".into(), policy()).unwrap();
    let cancel = Cancel::new();
    let (w2, id2, c2) = (w.clone(), id.clone(), cancel.clone());
    let running = std::thread::spawn(move || w2.sessions.turn(&id2, "long", &history(), &c2, &mut |_| {}));
    std::thread::sleep(Duration::from_millis(100));
    assert!(matches!(
        w.sessions.turn(&id, "again", &history(), &Cancel::new(), &mut |_| {}),
        Err(SessionError::Busy(_))
    ));
    assert!(matches!(w.sessions.switch(&id, alias("cheap")), Err(SessionError::Busy(_))));
    assert!(matches!(w.sessions.close(&id), Err(SessionError::Busy(_))));
    cancel.cancel();
    assert_eq!(running.join().unwrap().unwrap().exit, Exit::Cancelled);
    w.sessions.close(&id).unwrap();
    assert_eq!(w.sessions.ids().len(), 0);
}

#[test]
fn delegation_belongs_to_a_turn_and_never_widens() {
    let w = world(vec![Step::Emit(Event::Text { text: "parent".into() }), Step::Exit(Exit::Code(0))]);
    let id = w.sessions.open(alias("strong"), "/w".into(), policy()).unwrap();
    assert!(matches!(
        w.sessions.delegate(&id, alias("cheap"), "x", None, &Cancel::new(), &mut |_| {}),
        Err(SessionError::NotInTurn(_))
    ));
    let mut results = Vec::new();
    w.sessions
        .turn(&id, "go", &history(), &Cancel::new(), &mut |_| {
            results.push(w.sessions.delegate(&id, alias("cheap"), "summarise", None, &Cancel::new(), &mut |_| {}));
            let wide = Policy { tools: vec![Tool::Bash], ..Policy::default() };
            results.push(w.sessions.delegate(&id, alias("cheap"), "x", Some(wide), &Cancel::new(), &mut |_| {}));
            results.push(w.sessions.delegate(&id, alias("main"), "x", None, &Cancel::new(), &mut |_| {}));
        })
        .unwrap();
    let ok = results.remove(0).unwrap();
    assert_eq!(ok.text, "ok");
    assert!(ok.report.succeeded());
    assert!(matches!(results.remove(0), Err(SessionError::Widened)));
    assert!(matches!(results.remove(0), Err(SessionError::NotAllowed { .. })));
    let child = &w.dsh.runs()[0];
    assert_eq!((child.prompt.as_str(), child.label.as_str()), ("summarise", "s1.delegate.1"));
    assert_eq!(child.policy, policy());
}
