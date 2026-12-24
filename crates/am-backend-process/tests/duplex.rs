//! Talking to a running program.
#![allow(clippy::unwrap_used, reason = "test helpers: a failed unwrap is the report")]

use std::time::Duration;

use am_backend_process::{Cmd, DuplexRunner, Received, SystemRunner};
use am_backend_proto::Exit;

#[test]
fn lines_go_in_and_come_out() {
    let cmd = Cmd::new("/bin/sh").args(["-c", "while read l; do echo \"got $l\"; done"]);
    let mut p = SystemRunner.spawn_duplex(&cmd).unwrap();
    p.send("a").unwrap();
    assert_eq!(p.receive(Duration::from_secs(5)), Received::Line("got a".into()));
    assert_eq!(p.receive(Duration::from_millis(50)), Received::Nothing);
    let (exit, _) = p.finish().unwrap();
    assert_eq!(exit, Exit::Code(0));
}

#[test]
fn closed_input_ends_a_reader() {
    let cmd = Cmd::new("/bin/sh").args(["-c", "while read l; do :; done; echo bye"]);
    let mut p = SystemRunner.spawn_duplex(&cmd).unwrap();
    p.close_input();
    assert_eq!(p.receive(Duration::from_secs(5)), Received::Line("bye".into()));
    assert!(p.send("late").is_err());
}

#[test]
fn an_interrupted_program_ends_on_its_own_terms() {
    let script = "trap 'echo stopped; exit 0' INT; echo ready; while :; do :; done";
    let mut p = SystemRunner.spawn_duplex(&Cmd::new("/bin/sh").args(["-c", script])).unwrap();
    assert_eq!(p.receive(Duration::from_secs(5)), Received::Line("ready".into()));
    p.interrupt();
    assert_eq!(p.receive(Duration::from_secs(5)), Received::Line("stopped".into()));
    assert_eq!(p.finish().unwrap().0, Exit::Code(0));
}
