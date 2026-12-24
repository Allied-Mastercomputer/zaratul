//! The DSH driver: the overlay and policy files, the command, events from the stream, settings, conformance.
#![allow(clippy::unwrap_used, clippy::panic, reason = "test helpers: a failed unwrap or a panic is the report")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use am_backend_process::{FakeProgram, FakeRunner, StreamParser as _};
use am_backend_proto::{
    Alias, Cancel, Deny, Driver, Env, Event, Exit, Grant, HandIn, Instance, InstanceId, Policy, Request, Run, Settings,
    Tool, Usage, UsageTally,
};
use am_backend_testkit::{assert_settings_described, conformance, Behaviour, Fixture};
use am_driver_dsh::stream::DshStream;
use am_driver_dsh::{render, Boot, Dsh};
use serde_json::{json, Value};

fn request(scratch: &Path) -> Request {
    let mut r = Request::new(
        "Read /r/p.md and do exactly what it says.",
        Alias::new("cheap").unwrap(),
        "/cwd".into(),
        scratch.to_path_buf(),
    );
    r.policy = Policy {
        tools: vec![Tool::Read, Tool::Write, Tool::Edit, Tool::Bash],
        grants: vec![
            Grant::ReadTree("/r".into()),
            Grant::EditFile("/r/out/1.md".into()),
            Grant::Command("tool check".into()),
        ],
        denies: vec![Deny::ReadGlob("/r/.env*".into())],
        max_turns: Some(12),
        hand_in: Some(HandIn::new(vec!["/r/out/1.md".into()], Some(vec!["tool".into(), "handin".into()]), 2)),
    };
    r.dirs = vec!["/r".into()];
    r
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("am-driver-dsh-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn settings(v: Value) -> Settings {
    match v {
        Value::Object(m) => m,
        other => panic!("{other}"),
    }
}

#[test]
fn every_setting_is_described() {
    assert_settings_described(&Dsh::new());
}

#[test]
fn the_files_and_the_command() {
    let dir = scratch("files");
    let req = request(&dir);
    let boot = Boot { disable: vec!["mcp-qmd".into()], ..Boot::default() };
    let files = render::write_files(&dir, &req, "anthropic", "claude-sonnet-5-5", &boot).unwrap();
    let cmd = render::command(Path::new("dsh"), &boot, &files, &req);
    let overlay_path = files.overlay.display().to_string();
    assert_eq!(
        cmd,
        [
            "dsh",
            "--profile",
            "headless",
            "--patch",
            &overlay_path,
            "--json",
            "--approval-policy",
            "never",
            "--permission-mode",
            "workspace-write",
            "--add-dir",
            "/r",
            "Read /r/p.md and do exactly what it says."
        ]
    );
    let overlay = std::fs::read_to_string(&files.overlay).unwrap();
    assert!(overlay.contains("provider: \"anthropic\"\n    model: \"claude-sonnet-5-5\""));
    assert!(overlay.contains("- id: \"credentials\"\n  disabled: false"));
    assert!(overlay.contains("- id: \"agent-instructions\"\n  disabled: true"));
    assert!(overlay.contains("- id: \"mcp-qmd\"\n  disabled: true"));
    assert!(overlay.contains("- id: \"tool-web\"\n  disabled: true"));
    assert!(!overlay.contains("\"tool-bash\""));
    let policy: Value = serde_json::from_str(&std::fs::read_to_string(&files.policy).unwrap()).unwrap();
    assert_eq!(policy["editFiles"], json!(["/r/out/1.md"]));
    assert_eq!(policy["commands"], json!(["tool check"]));
    assert_eq!(policy["maxTurns"], json!(12));
    assert_eq!(policy["cwd"], json!("/cwd"));
    assert_eq!(policy["handIn"]["files"], json!(["/r/out/1.md"]));
    assert_eq!((&policy["handIn"]["check"], &policy["handIn"]["nudges"]), (&json!(["tool", "handin"]), &json!(2)));
    assert!(policy["handIn"]["text"]["nudge"].as_str().unwrap().contains("{owed}"));
    assert!(dir.join("hand_in.mjs").is_file(), "the ledger the plugin imports sits beside it");
    assert!(files.plugin.is_file());
    assert!(render::split_model("sonnet").unwrap_err().to_string().contains("must be provider/model"));
    let _ = std::fs::remove_dir_all(&dir);
}

fn feed(s: &mut DshStream, v: &Value) -> Vec<Event> {
    let mut out = Vec::new();
    s.line(&v.to_string(), &mut |e| out.push(e));
    out
}

#[test]
fn events_become_events_and_the_final_a_report() {
    let mut s = DshStream::new("claude-sonnet-5-5");
    assert_eq!(feed(&mut s, &json!({"type": "session", "sessionId": "x"})), []);
    assert_eq!(feed(&mut s, &json!({"type": "status", "phase": "step_start"})), []);
    let call = feed(
        &mut s,
        &json!({"type": "tool_call", "callId": "c1", "tool": "str_replace_editor", "input": {"command": "create", "path": "/r/a.md"}}),
    );
    let input = json!({"command": "create", "path": "/r/a.md", "file_path": "/r/a.md"});
    assert_eq!(call, [Event::ToolCall { id: Some("c1".into()), name: "Edit".into(), input }]);
    let used = feed(
        &mut s,
        &json!({"type": "status", "phase": "step_end",
                "usage": {"inputTokens": 100, "outputTokens": 20, "cacheReadTokens": 5000}}),
    );
    let usage = Usage { input: 100, output: 20, cache_read: 5000, cache_write: 0 };
    assert_eq!(used, [Event::Usage { call: Some("dsh-1".into()), model: Some("claude-sonnet-5-5".into()), usage }]);
    feed(&mut s, &json!({"type": "final", "reason": {"kind": "completed"}, "text": "done"}));
    let report = s.finish(Exit::Code(0), &UsageTally::default());
    assert!(report.succeeded());
    assert_eq!((report.turns, report.usage), (Some(1), usage));
    let raw = report.raw.unwrap();
    assert_eq!((raw["is_error"].as_bool(), raw["result"].as_str()), (Some(false), Some("done")));
    assert_eq!(raw["modelUsage"]["claude-sonnet-5-5"]["inputTokens"], 100);

    let mut failed = DshStream::new("m");
    feed(&mut failed, &json!({"type": "final", "reason": {"kind": "error", "error": {"message": "no API key"}}}));
    let report = failed.finish(Exit::Code(1), &UsageTally::default());
    assert_eq!(report.error.as_deref(), Some("no API key"));
    assert_eq!(report.raw.unwrap()["is_error"], true);
    let mut gone = DshStream::new("m");
    assert_eq!(gone.finish(Exit::TimedOut, &UsageTally::default()).error.as_deref(), Some("timed out"));
}

#[test]
fn a_retry_line_of_the_run_policy_is_a_retry_event() {
    let mut s = DshStream::new("m");
    let line = json!({"type": "retry", "attempt": 4, "of": null, "delayMs": 16_000, "why": "TRANSPORT socket hang up"});
    let retry = Event::Retry { attempt: 4, of: None, delay_ms: 16_000, why: "TRANSPORT socket hang up".into() };
    assert_eq!(feed(&mut s, &line), [retry]);
}

#[test]
fn a_run_past_its_turn_cap_is_stopped_and_reads_as_capped() {
    let harness = Cancel::new();
    let stop = harness.child();
    let mut s = DshStream::new("m").capped_at(2, stop.clone());
    let started = json!({"type": "status", "phase": "step_start"});
    for _ in 0..2 + am_driver_dsh::stream::STEPS_PAST_CAP {
        feed(&mut s, &started);
    }
    assert!(!stop.is_cancelled(), "the steps past the cap that may still write go on");
    feed(&mut s, &started);
    assert!(stop.is_cancelled());
    assert!(!harness.is_cancelled(), "stopping the run leaves the harness's flag alone");
    let report = s.finish(Exit::Cancelled, &UsageTally::default());
    assert_eq!(report.error.as_deref(), Some(am_driver_dsh::stream::CAP_REASON));
    let raw = report.raw.unwrap();
    assert_eq!((raw["subtype"].as_str(), raw["num_turns"].as_u64()), (Some("error_max_turns"), Some(7)));
}

fn instance(program: FakeProgram, settings: &Settings) -> (Arc<FakeRunner>, Arc<dyn Instance>) {
    let runner = Arc::new(FakeRunner::new(move |cmd| {
        Ok(if cmd.args.first().is_some_and(|a| a == "--version") {
            FakeProgram::ok(["0.2.2"])
        } else {
            program.clone()
        })
    }));
    let env = Env::new().executable("dsh", "/opt/dsh").var("DSH_HOME", "/h");
    let i = Dsh::with_runner(runner.clone()).create(InstanceId::new("dsh").unwrap(), settings, &env).unwrap();
    (runner, i)
}

#[test]
fn a_run_boots_the_configured_profile_and_patches() {
    let s = settings(json!({"profile": "lean", "patches": ["/p/keys.yml"], "disable": ["mcp-x"]}));
    let final_line = json!({"type": "final", "reason": {"kind": "completed"}, "text": "ok"}).to_string();
    let (runner, i) = instance(FakeProgram::ok([final_line]), &s);
    let dir = scratch("run");
    let req = request(&dir);
    let id = InstanceId::new("dsh").unwrap();
    let run = Run { request: &req, instance: &id, model: "deepseek-official/deepseek-flash", effort: None };
    let report = i.run(&run, &Cancel::new(), &mut |_| {}).unwrap();
    assert!(report.succeeded());
    let argv = runner.calls()[0].argv();
    assert_eq!(argv[..6], ["/opt/dsh", "--profile", "lean", "--patch", "/p/keys.yml", "--patch"]);
    assert_eq!(runner.calls()[0].env.len(), 1);
    assert!(std::fs::read_to_string(dir.join("overlay.yml")).unwrap().contains("\"mcp-x\""));
    assert_eq!(i.health().version.as_deref(), Some("0.2.2"));
    let plain = Run { request: &req, instance: &id, model: "plain", effort: None };
    assert!(i.run(&plain, &Cancel::new(), &mut |_| {}).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn settings_are_checked() {
    let err = Dsh::new().create(InstanceId::new("d").unwrap(), &settings(json!({"profile": 3})), &Env::new());
    assert_eq!(err.err().unwrap().to_string(), "instance d: profile must be a non-empty string");
}

struct DshFixture;

impl Fixture for DshFixture {
    fn instance(&self, behaviour: &Behaviour) -> Arc<dyn Instance> {
        let program = match behaviour {
            Behaviour::Succeed { text } => FakeProgram::ok([
                json!({"type": "text", "text": text}).to_string(),
                json!({"type": "final", "reason": {"kind": "completed"}, "text": text}).to_string(),
            ]),
            Behaviour::ExitWith(code) => FakeProgram::failed(*code, "failed"),
            Behaviour::Hang => FakeProgram::hang(),
        };
        instance(program, &Settings::new()).1
    }

    fn model(&self) -> String {
        "deepseek-official/deepseek-flash".into()
    }
}

#[test]
fn the_driver_conforms() {
    conformance::assert_conforms(&DshFixture);
}
