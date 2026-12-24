//! The Claude Code driver: flags from the policy, events from the stream, health, settings, conformance.
#![allow(clippy::unwrap_used, reason = "test helpers: a failed unwrap is the report")]

use std::path::Path;
use std::sync::Arc;

use am_backend_process::{FakeProgram, FakeRunner, StreamParser as _};
use am_backend_proto::{
    Alias, Cancel, Deny, Driver, Effort, Env, Event, Exit, Grant, Instance, InstanceId, Policy, Request, ResumeToken,
    Run, Settings, Tool, Usage, UsageTally,
};
use am_backend_testkit::{assert_settings_described, conformance, Behaviour, Fixture};
use am_driver_claude_code::stream::ClaudeStream;
use am_driver_claude_code::{ClaudeCode, ClaudeInstance};
use serde_json::json;

fn request() -> Request {
    let mut r = Request::new(
        "Read /r/p.md and write /r/out.md.",
        Alias::new("main").unwrap(),
        "/work".into(),
        std::env::temp_dir().join("am-driver-claude-code-test"),
    );
    r.policy = Policy {
        tools: vec![Tool::Read, Tool::Write, Tool::Bash],
        grants: vec![
            Grant::ReadTree("/r".into()),
            Grant::EditFile("/r/out.md".into()),
            Grant::Command("tool check".into()),
            Grant::Use(Tool::WebSearch),
        ],
        denies: vec![Deny::ReadGlob("/r/.env*".into())],
        max_turns: Some(12),
        hand_in: None,
    };
    r.dirs = vec!["/r".into()];
    r
}

#[test]
fn every_setting_is_described() {
    assert_settings_described(&ClaudeCode::new());
}

#[test]
fn the_effort_of_the_route_is_passed() {
    let req = request();
    let id = InstanceId::new("claude").unwrap();
    let run = Run { request: &req, instance: &id, model: "sonnet", effort: Some(Effort::High) };
    let argv = ClaudeInstance::command(Path::new("/bin/claude"), &run, None);
    assert_eq!(argv[3..7], ["--model", "sonnet", "--effort", "high"]);
}

#[test]
fn the_policy_renders_as_flags() {
    let req = request();
    let id = InstanceId::new("claude").unwrap();
    let run = Run { request: &req, instance: &id, model: "sonnet", effort: None };
    let argv = ClaudeInstance::command(Path::new("/bin/claude"), &run, None);
    assert_eq!(
        argv,
        [
            "/bin/claude",
            "-p",
            "Read /r/p.md and write /r/out.md.",
            "--model",
            "sonnet",
            "--output-format",
            "stream-json",
            "--verbose",
            "--tools",
            "Read,Write,Bash",
            "--allowedTools",
            "Read(//r/**)",
            "Edit(//r/out.md)",
            "Bash(tool check:*)",
            "WebSearch",
            "--disallowedTools",
            "Read(//r/.env*)",
            "--permission-mode",
            "dontAsk",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--setting-sources",
            "project",
            "--add-dir",
            "/r",
            "--max-turns",
            "12",
            "--no-session-persistence",
        ]
    );
    let mut kept = req.clone();
    kept.resumable = true;
    let run = Run { request: &kept, instance: &id, model: "sonnet", effort: None };
    assert!(
        !ClaudeInstance::command(Path::new("claude"), &run, None).contains(&"--no-session-persistence".to_string()),
        "a session turn keeps its session file for the next turn"
    );
    let mut resumed = req.clone();
    resumed.resume = Some(ResumeToken("s-1".into()));
    let run = Run { request: &resumed, instance: &id, model: "sonnet", effort: None };
    assert_eq!(
        ClaudeInstance::command(Path::new("claude"), &run, Some(Path::new("/s/settings.json"))).last().unwrap(),
        "s-1"
    );
    let with_hooks = ClaudeInstance::command(Path::new("claude"), &run, Some(Path::new("/s/settings.json")));
    assert!(!with_hooks.contains(&"--no-session-persistence".to_string()), "a resumed run keeps saving");
    assert!(with_hooks.windows(2).any(|w| w == ["--settings", "/s/settings.json"]), "the hand-in hooks load");
}

const STREAM: &[&str] = &[
    r#"{"type":"system","subtype":"init","session_id":"s-9"}"#,
    r#"{"type":"assistant","message":{"id":"m1","model":"claude-sonnet-5-5","content":[{"type":"thinking","thinking":"plan"},{"type":"text","text":"Reading."},{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"/r/p.md"}}],"usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":100}}}"#,
    r#"{"type":"assistant","message":{"id":"m1","model":"claude-sonnet-5-5","content":[],"usage":{"input_tokens":10,"output_tokens":7,"cache_read_input_tokens":100}}}"#,
    r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","is_error":false,"content":[{"type":"text","text":"line 1"},{"type":"text","text":"line 2"}]}]}}"#,
    "not json",
    r#"{"type":"result","subtype":"success","is_error":false,"num_turns":2,"total_cost_usd":0.0123,"session_id":"s-9","usage":{}}"#,
];

#[test]
fn the_stream_becomes_events_and_a_report() {
    let mut parser = ClaudeStream::default();
    let mut events = Vec::new();
    let mut tally = UsageTally::default();
    for line in STREAM {
        parser.line(line, &mut |e| {
            tally.observe(&e);
            events.push(e);
        });
    }
    assert_eq!(
        events[..3],
        [
            Event::Thinking { text: "plan".into() },
            Event::Text { text: "Reading.".into() },
            Event::ToolCall { id: Some("t1".into()), name: "Read".into(), input: json!({"file_path": "/r/p.md"}) },
        ]
    );
    assert_eq!(events[5], Event::ToolResult { id: Some("t1".into()), error: false, text: "line 1\nline 2".into() });
    let report = parser.finish(Exit::Code(0), &tally);
    assert_eq!(report.usage, Usage { input: 10, output: 7, cache_read: 100, cache_write: 0 });
    assert_eq!(report.turns, Some(2));
    assert_eq!(report.cost_usd, Some(0.0123));
    assert_eq!(report.resume, Some(ResumeToken("s-9".into())));
    assert_eq!(report.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(report.raw.unwrap()["subtype"], "success");
}

#[test]
fn an_api_retry_is_a_retry_event() {
    let line = r#"{"type":"system","subtype":"api_retry","attempt":2,"max_retries":10,"retry_delay_ms":1200,"error_status":529,"error":"overloaded"}"#;
    let mut events = Vec::new();
    ClaudeStream::default().line(line, &mut |e| events.push(e));
    assert_eq!(events, [Event::Retry { attempt: 2, of: Some(10), delay_ms: 1200, why: "529 overloaded".into() }]);
}

fn fake_driver(program: FakeProgram) -> (Arc<FakeRunner>, Arc<dyn Instance>) {
    let runner = Arc::new(FakeRunner::new(move |cmd| {
        Ok(if cmd.args.first().is_some_and(|a| a == "--version") {
            FakeProgram::ok(["2.1.0 (Claude Code)"])
        } else {
            program.clone()
        })
    }));
    let env = Env::new().executable("claude", "/opt/claude").var("CLAUDECODE", "1").var("HOME", "/home/x");
    let instance = ClaudeCode::with_runner(runner.clone())
        .create(InstanceId::new("claude").unwrap(), &Settings::new(), &env)
        .unwrap();
    (runner, instance)
}

#[test]
fn a_run_starts_claude_in_the_request_folder_with_a_clean_environment() {
    let (runner, instance) = fake_driver(FakeProgram::ok(STREAM.iter().copied()));
    let req = request();
    let id = InstanceId::new("claude").unwrap();
    let report = instance
        .run(&Run { request: &req, instance: &id, model: "sonnet", effort: None }, &Cancel::new(), &mut |_| {})
        .unwrap();
    assert!(report.exit.success());
    let call = &runner.calls()[0];
    assert_eq!(call.program, "/opt/claude");
    assert_eq!(call.cwd.as_deref(), Some(Path::new("/work")));
    let vars: Vec<_> = call.env.iter().map(|(k, _)| k.to_string_lossy().into_owned()).collect();
    assert_eq!(vars, ["HOME"]);
    assert!(req.scratch.is_dir());
}

#[test]
fn health_reads_the_version_or_says_what_is_missing() {
    let (_, instance) = fake_driver(FakeProgram::ok(Vec::<String>::new()));
    assert_eq!(instance.health().version.as_deref(), Some("2.1.0 (Claude Code)"));
    let missing = ClaudeCode::new().create(InstanceId::new("c").unwrap(), &Settings::new(), &Env::new()).unwrap();
    let h = missing.health();
    assert!(!h.usable());
    assert!(h.detail.unwrap().contains("[backends.c]"));
}

#[test]
fn settings_are_checked() {
    let mut s = Settings::new();
    s.insert("colour".into(), json!("red"));
    let err = ClaudeCode::new().create(InstanceId::new("c").unwrap(), &s, &Env::new()).err().unwrap();
    assert_eq!(err.to_string(), "instance c: unknown key colour (known: executable)");
    let mut s = Settings::new();
    s.insert("executable".into(), json!("/x/claude"));
    let h = ClaudeCode::with_runner(Arc::new(FakeRunner::new(|_| Ok(FakeProgram::failed(1, "")))))
        .create(InstanceId::new("c").unwrap(), &s, &Env::new())
        .unwrap()
        .health();
    assert_eq!(h.detail.as_deref(), Some("/x/claude --version failed"));
}

struct ClaudeFixture;

impl Fixture for ClaudeFixture {
    fn instance(&self, behaviour: &Behaviour) -> Arc<dyn Instance> {
        let program = match behaviour {
            Behaviour::Succeed { text } => FakeProgram::ok([
                json!({"type": "assistant", "message": {"id": "m", "content": [{"type": "text", "text": text}]}})
                    .to_string(),
                json!({"type": "result", "num_turns": 1}).to_string(),
            ]),
            Behaviour::ExitWith(code) => FakeProgram::failed(*code, "failed"),
            Behaviour::Hang => FakeProgram::hang(),
        };
        fake_driver(program).1
    }
}

#[test]
fn the_driver_conforms() {
    conformance::assert_conforms(&ClaudeFixture);
}
