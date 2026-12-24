//! Running a program: to its end ([`ProcessRunner::output`]) or streaming its stdout line by line until it ends,
//! times out or is cancelled ([`ProcessRunner::stream`]).

use std::ffi::{OsStr, OsString};
use std::fmt::Debug;
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use am_backend_proto::{Cancel, Exit};

/// How often a streaming run checks its cancel flag and deadline while no line comes.
pub(crate) const TICK: Duration = Duration::from_millis(50);

/// A program to run: name or path, arguments, folder, its whole environment and stdin bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cmd {
    /// The program.
    pub program: OsString,
    /// Its arguments.
    pub args: Vec<OsString>,
    /// Its working folder.
    pub cwd: Option<PathBuf>,
    /// Its whole environment: the program sees nothing else.
    pub env: Vec<(OsString, OsString)>,
    /// Bytes written to its stdin; `None` gives it an empty stdin.
    pub stdin: Option<Vec<u8>>,
}

impl Cmd {
    /// `program` with no arguments and an empty environment.
    #[must_use]
    pub fn new(program: impl AsRef<OsStr>) -> Cmd {
        Cmd { program: program.as_ref().to_os_string(), ..Cmd::default() }
    }

    /// The same with `arg` added.
    #[must_use]
    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Cmd {
        self.args.push(arg.as_ref().to_os_string());
        self
    }

    /// The same with `args` added.
    #[must_use]
    pub fn args<I: IntoIterator<Item = S>, S: AsRef<OsStr>>(mut self, args: I) -> Cmd {
        self.args.extend(args.into_iter().map(|a| a.as_ref().to_os_string()));
        self
    }

    /// The same starting in `dir`.
    #[must_use]
    pub fn current_dir(mut self, dir: impl AsRef<Path>) -> Cmd {
        self.cwd = Some(dir.as_ref().to_path_buf());
        self
    }

    /// The same with the variable `key` set.
    #[must_use]
    pub fn env(mut self, key: impl AsRef<OsStr>, value: impl AsRef<OsStr>) -> Cmd {
        self.env.push((key.as_ref().to_os_string(), value.as_ref().to_os_string()));
        self
    }

    /// The same with these bytes on stdin.
    #[must_use]
    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Cmd {
        self.stdin = Some(bytes.into());
        self
    }

    /// The program and its arguments as text.
    #[must_use]
    pub fn argv(&self) -> Vec<String> {
        std::iter::once(&self.program).chain(&self.args).map(|a| a.to_string_lossy().into_owned()).collect()
    }
}

/// What a finished program left.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Output {
    /// Its exit code (`None` when a signal ended it or it was stopped).
    pub code: Option<i32>,
    /// Its stdout.
    pub stdout: Vec<u8>,
    /// Its stderr.
    pub stderr: Vec<u8>,
}

/// What a streamed program left besides its stdout lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Streamed {
    /// How it ended.
    pub exit: Exit,
    /// Its stderr.
    pub stderr: String,
}

/// Runs programs.
pub trait ProcessRunner: Debug + Send + Sync {
    /// Run `cmd` to its end, stopping it after `timeout` (its code is then `None`).
    ///
    /// # Errors
    /// The program could not be started or its pipes failed.
    fn output(&self, cmd: &Cmd, timeout: Option<Duration>) -> io::Result<Output>;

    /// Run `cmd`, handing each non-blank stdout line to `on_line` as it comes; stop it at `timeout` or once
    /// `cancel` is set.
    ///
    /// # Errors
    /// The program could not be started or its pipes failed.
    fn stream(
        &self,
        cmd: &Cmd,
        timeout: Option<Duration>,
        cancel: &Cancel,
        on_line: &mut dyn FnMut(&str),
    ) -> io::Result<Streamed>;
}

/// Spawns programs on this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemRunner;

type StdinWriter = JoinHandle<io::Result<()>>;

/// Starts `cmd` as the leader of its own process group, so [`kill`] stops what it started too.
fn spawn(cmd: &Cmd) -> io::Result<(Child, Option<StdinWriter>)> {
    let mut c = std::process::Command::new(&cmd.program);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        c.process_group(0);
    }
    c.env_clear().args(&cmd.args).envs(cmd.env.iter().map(|(k, v)| (k, v)));
    if let Some(dir) = &cmd.cwd {
        c.current_dir(dir);
    }
    c.stdin(if cmd.stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn()?;
    let writer = match (cmd.stdin.clone(), child.stdin.take()) {
        (Some(bytes), Some(mut pipe)) => Some(thread::spawn(move || pipe.write_all(&bytes))),
        _ => None,
    };
    Ok((child, writer))
}

/// Stop the child and every process of its group (a program's own children keep its pipes open otherwise).
pub(crate) fn kill(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = rustix::process::Pid::from_child(child);
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
}

/// Send the child SIGINT, as a terminal's Ctrl-C does; its own children are left to it.
pub(crate) fn interrupt(child: &Child) {
    #[cfg(unix)]
    {
        let pid = rustix::process::Pid::from_child(child);
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::INT);
    }
    #[cfg(not(unix))]
    let _ = child;
}

fn join_writer(writer: Option<StdinWriter>) {
    if let Some(w) = writer {
        // A program may exit without reading its whole stdin; that is its answer, not a pipe failure.
        let _ = w.join();
    }
}

fn read_all(mut pipe: impl io::Read + Send + 'static) -> JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        buf
    })
}

/// Why a watched program stopped early.
pub(crate) enum Stop {
    TimedOut,
    Cancelled,
}

pub(crate) fn should_stop(deadline: Option<Instant>, cancel: Option<&Cancel>) -> Option<Stop> {
    if cancel.is_some_and(Cancel::is_cancelled) {
        Some(Stop::Cancelled)
    } else if deadline.is_some_and(|d| Instant::now() >= d) {
        Some(Stop::TimedOut)
    } else {
        None
    }
}

pub(crate) fn exit_of(status: std::process::ExitStatus) -> Exit {
    if let Some(code) = status.code() {
        return Exit::Code(code);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(signal) = status.signal() {
            return Exit::Signal(signal);
        }
    }
    Exit::Crashed("the program ended without an exit code".into())
}

impl ProcessRunner for SystemRunner {
    fn output(&self, cmd: &Cmd, timeout: Option<Duration>) -> io::Result<Output> {
        let (mut child, writer) = spawn(cmd)?;
        let out = read_all(child.stdout.take().ok_or_else(|| io::Error::other("no stdout"))?);
        let err = read_all(child.stderr.take().ok_or_else(|| io::Error::other("no stderr"))?);
        let deadline = timeout.map(|t| Instant::now() + t);
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break Some(status);
            }
            if should_stop(deadline, None).is_some() {
                kill(&mut child);
                let _ = child.wait();
                break None;
            }
            thread::sleep(Duration::from_millis(10));
        };
        join_writer(writer);
        let stdout = out.join().unwrap_or_default();
        let stderr = err.join().unwrap_or_default();
        Ok(Output { code: status.and_then(|s| s.code()), stdout, stderr })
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
        let (mut child, writer) = spawn(cmd)?;
        let stdout = child.stdout.take().ok_or_else(|| io::Error::other("no stdout"))?;
        let err = read_all(child.stderr.take().ok_or_else(|| io::Error::other("no stderr"))?);
        let (tx, rx) = mpsc::channel::<String>();
        let reader = thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut stopped = None;
        loop {
            match rx.recv_timeout(TICK) {
                Ok(line) => {
                    if !line.trim().is_empty() {
                        on_line(&line);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if let Some(stop) = should_stop(deadline, Some(cancel)) {
                kill(&mut child);
                stopped = Some(stop);
                break;
            }
        }
        let status = child.wait()?;
        drop(rx);
        let _ = reader.join();
        join_writer(writer);
        let stderr = String::from_utf8_lossy(&err.join().unwrap_or_default()).into_owned();
        let exit = match stopped {
            Some(Stop::TimedOut) => Exit::TimedOut,
            Some(Stop::Cancelled) => Exit::Cancelled,
            None => exit_of(status),
        };
        Ok(Streamed { exit, stderr })
    }
}
