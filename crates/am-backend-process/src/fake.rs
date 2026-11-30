//! A runner that answers from a script, for tests.

use std::collections::VecDeque;
use std::fmt::Debug;
use std::io;
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use am_backend_proto::{Cancel, Exit};

use crate::runner::{should_stop, Stop, TICK};
use crate::{Cmd, Output, ProcessRunner, Streamed};

/// A scripted program for [`FakeRunner`]: its stdout lines, stderr and exit code, or a hang.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FakeProgram {
    /// Its stdout lines.
    pub lines: Vec<String>,
    /// Its stderr.
    pub stderr: String,
    /// Its exit code; `None` hangs until stopped.
    pub code: Option<i32>,
}

impl FakeProgram {
    /// Prints `lines` and exits 0.
    #[must_use]
    pub fn ok(lines: impl IntoIterator<Item = impl Into<String>>) -> FakeProgram {
        FakeProgram { lines: lines.into_iter().map(Into::into).collect(), stderr: String::new(), code: Some(0) }
    }

    /// Exits with `code` and this stderr.
    #[must_use]
    pub fn failed(code: i32, stderr: impl Into<String>) -> FakeProgram {
        FakeProgram { lines: Vec::new(), stderr: stderr.into(), code: Some(code) }
    }

    /// Never ends on its own.
    #[must_use]
    pub fn hang() -> FakeProgram {
        FakeProgram::default()
    }
}

type Script = dyn Fn(&Cmd) -> io::Result<FakeProgram> + Send + Sync;

/// Answers each command from a script and keeps every command it was given, in order.
pub struct FakeRunner {
    script: Box<Script>,
    calls: Mutex<VecDeque<Cmd>>,
}

impl FakeRunner {
    /// A runner answering with `script`.
    pub fn new(script: impl Fn(&Cmd) -> io::Result<FakeProgram> + Send + Sync + 'static) -> FakeRunner {
        FakeRunner { script: Box::new(script), calls: Mutex::new(VecDeque::new()) }
    }

    /// The commands run so far.
    #[must_use]
    pub fn calls(&self) -> Vec<Cmd> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).iter().cloned().collect()
    }

    fn answer(&self, cmd: &Cmd) -> io::Result<FakeProgram> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).push_back(cmd.clone());
        (self.script)(cmd)
    }
}

impl Debug for FakeRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeRunner").field("calls", &self.calls()).finish_non_exhaustive()
    }
}

impl ProcessRunner for FakeRunner {
    fn output(&self, cmd: &Cmd, timeout: Option<Duration>) -> io::Result<Output> {
        let program = self.answer(cmd)?;
        if program.code.is_none() {
            thread::sleep(timeout.unwrap_or(TICK));
        }
        let mut stdout = program.lines.join("\n").into_bytes();
        if !stdout.is_empty() {
            stdout.push(b'\n');
        }
        Ok(Output { code: program.code, stdout, stderr: program.stderr.into_bytes() })
    }

    fn stream(
        &self,
        cmd: &Cmd,
        timeout: Option<Duration>,
        cancel: &Cancel,
        on_line: &mut dyn FnMut(&str),
    ) -> io::Result<Streamed> {
        if cancel.is_cancelled() {
            return Ok(Streamed { exit: Exit::Cancelled, stderr: String::new() });
        }
        let program = self.answer(cmd)?;
        for line in program.lines.iter().filter(|l| !l.trim().is_empty()) {
            on_line(line);
        }
        let exit = if let Some(code) = program.code {
            Exit::Code(code)
        } else {
            let deadline = timeout.map(|t| Instant::now() + t);
            loop {
                match should_stop(deadline, Some(cancel)) {
                    Some(Stop::TimedOut) => break Exit::TimedOut,
                    Some(Stop::Cancelled) => break Exit::Cancelled,
                    None => thread::sleep(TICK),
                }
            }
        };
        Ok(Streamed { exit, stderr: program.stderr })
    }
}
