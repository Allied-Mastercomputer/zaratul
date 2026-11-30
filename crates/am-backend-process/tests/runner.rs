//! The system runner and the fake keep the same contract.
#![allow(clippy::unwrap_used, reason = "test helpers: a failed unwrap is the report")]

use std::time::{Duration, Instant};

use am_backend_process::{child_env, find_executable, Cmd, FakeProgram, FakeRunner, ProcessRunner, SystemRunner};
use am_backend_proto::{Cancel, Env, Exit};

/// `/bin/sh -c script` with this test's `PATH`, since a command sees only the environment it is given.
fn sh(script: &str) -> Cmd {
    Cmd::new("/bin/sh").args(["-c", script]).env("PATH", std::env::var("PATH").unwrap_or_default())
}

#[test]
fn output_runs_with_only_the_given_environment() {
    let out = SystemRunner.output(&sh("printf %s \"$X$HOME\"; cat").env("X", "a").stdin("b"), None).unwrap();
    assert_eq!((out.code, out.stdout.as_slice()), (Some(0), b"ab".as_slice()));
    let slow = SystemRunner.output(&sh("sleep 5"), Some(Duration::from_millis(100))).unwrap();
    assert_eq!(slow.code, None);
}

#[test]
fn stream_hands_lines_and_ends_with_the_code() {
    let mut lines = Vec::new();
    let done = SystemRunner
        .stream(&sh("printf 'a\\n\\n  \\nb\\n'; echo e >&2; exit 2"), None, &Cancel::new(), &mut |l| {
            lines.push(l.to_string());
        })
        .unwrap();
    assert_eq!(lines, ["a", "b"]);
    assert_eq!((done.exit, done.stderr.as_str()), (Exit::Code(2), "e\n"));
}

#[test]
fn stream_stops_at_timeout_and_on_cancel() {
    let mut lines = Vec::new();
    let done = SystemRunner
        .stream(&sh("echo first; exec sleep 5"), Some(Duration::from_millis(300)), &Cancel::new(), &mut |l| {
            lines.push(l.to_string());
        })
        .unwrap();
    assert_eq!((done.exit, lines), (Exit::TimedOut, vec!["first".to_string()]));

    let cancel = Cancel::new();
    let later = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        later.cancel();
    });
    let start = Instant::now();
    let done = SystemRunner.stream(&sh("exec sleep 5"), None, &cancel, &mut |_| {}).unwrap();
    assert_eq!(done.exit, Exit::Cancelled);
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn a_missing_program_is_an_error() {
    assert!(SystemRunner.output(&Cmd::new("/nonexistent/am-backend-no-such"), None).is_err());
}

#[test]
fn the_fake_streams_its_script_and_records_calls() {
    let fake = FakeRunner::new(|cmd| {
        Ok(if cmd.args.is_empty() { FakeProgram::hang() } else { FakeProgram::ok(["a", "", "b"]) })
    });
    let mut lines = Vec::new();
    let done = fake.stream(&Cmd::new("x").arg("1"), None, &Cancel::new(), &mut |l| lines.push(l.to_string())).unwrap();
    assert_eq!((done.exit, lines), (Exit::Code(0), vec!["a".to_string(), "b".to_string()]));
    let hung = fake.stream(&Cmd::new("x"), Some(Duration::from_millis(50)), &Cancel::new(), &mut |_| {}).unwrap();
    assert_eq!(hung.exit, Exit::TimedOut);
    assert_eq!(fake.calls().len(), 2);
}

#[test]
fn executables_and_environment_come_from_the_harness() {
    let env = Env::new().var("PATH", "/bin:/usr/bin").var("CLAUDECODE", "1").var("CLAUDE_CODE_X", "1").var("K", "v");
    assert!(find_executable(&env, "sh").is_some());
    assert_eq!(find_executable(&Env::new(), "sh"), None);
    assert_eq!(
        find_executable(&Env::new().executable("claude", "/opt/claude"), "claude").unwrap(),
        std::path::PathBuf::from("/opt/claude")
    );
    let vars: Vec<String> = child_env(&env).into_iter().map(|(k, _)| k).collect();
    assert_eq!(vars, ["K", "PATH"]);
}
