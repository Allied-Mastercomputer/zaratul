//! A program spoken to while it runs: lines written to its stdin, lines read from its stdout (JSON-RPC over stdio).

use std::collections::VecDeque;
use std::fmt::Debug;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use am_backend_proto::Exit;

use crate::runner::{exit_of, interrupt, kill};
use crate::{Cmd, SystemRunner};

/// What waiting for a line gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    /// A stdout line.
    Line(String),
    /// Nothing within the wait.
    Nothing,
    /// The program closed its stdout.
    Closed,
}

/// A running program to talk to.
pub trait Duplex: Send {
    /// Write `line` and a newline to its stdin.
    ///
    /// # Errors
    /// Its stdin is closed.
    fn send(&mut self, line: &str) -> io::Result<()>;

    /// The next stdout line, waiting at most `wait`.
    fn receive(&mut self, wait: Duration) -> Received;

    /// Close its stdin: it learns that no more lines come.
    fn close_input(&mut self);

    /// Ask it to stop what it is doing and end (SIGINT, to the program alone); it may still print. Where there are no
    /// signals this does nothing, and the caller goes on to [`Duplex::kill`].
    fn interrupt(&mut self);

    /// Stop it and every process it started.
    fn kill(&mut self);

    /// Wait for its end; its exit and stderr.
    ///
    /// # Errors
    /// Waiting failed.
    fn finish(&mut self) -> io::Result<(Exit, String)>;
}

/// Starts programs to talk to.
pub trait DuplexRunner: Debug + Send + Sync {
    /// Start `cmd` with piped stdin and stdout.
    ///
    /// # Errors
    /// The program could not be started.
    fn spawn_duplex(&self, cmd: &Cmd) -> io::Result<Box<dyn Duplex>>;
}

struct SystemDuplex {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr: Option<JoinHandle<Vec<u8>>>,
}

impl Duplex for SystemDuplex {
    fn send(&mut self, line: &str) -> io::Result<()> {
        let stdin = self.stdin.as_mut().ok_or_else(|| io::Error::other("stdin closed"))?;
        stdin.write_all(line.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()
    }

    fn receive(&mut self, wait: Duration) -> Received {
        match self.lines.recv_timeout(wait) {
            Ok(line) => Received::Line(line),
            Err(RecvTimeoutError::Timeout) => Received::Nothing,
            Err(RecvTimeoutError::Disconnected) => Received::Closed,
        }
    }

    fn close_input(&mut self) {
        self.stdin = None;
    }

    fn interrupt(&mut self) {
        interrupt(&self.child);
    }

    fn kill(&mut self) {
        kill(&mut self.child);
    }

    fn finish(&mut self) -> io::Result<(Exit, String)> {
        self.stdin = None;
        let status = self.child.wait()?;
        let stderr = self.stderr.take().and_then(|h| h.join().ok()).unwrap_or_default();
        Ok((exit_of(status), String::from_utf8_lossy(&stderr).into_owned()))
    }
}

impl DuplexRunner for SystemRunner {
    fn spawn_duplex(&self, cmd: &Cmd) -> io::Result<Box<dyn Duplex>> {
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
        let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or_else(|| io::Error::other("no stdout"))?;
        let mut err = child.stderr.take().ok_or_else(|| io::Error::other("no stderr"))?;
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err.read_to_end(&mut buf);
            buf
        });
        Ok(Box::new(SystemDuplex { child, stdin, lines, stderr: Some(stderr) }))
    }
}

/// What a scripted program does after a line is written to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reply {
    /// The lines it prints.
    pub lines: Vec<String>,
    /// It then exits with this code.
    pub exit: Option<i32>,
}

impl Reply {
    /// Print `lines`.
    #[must_use]
    pub fn lines(lines: impl IntoIterator<Item = impl Into<String>>) -> Reply {
        Reply { lines: lines.into_iter().map(Into::into).collect(), exit: None }
    }

    /// Print nothing.
    #[must_use]
    pub fn nothing() -> Reply {
        Reply::default()
    }

    /// Exit with `code`.
    #[must_use]
    pub fn exit(code: i32) -> Reply {
        Reply { lines: Vec::new(), exit: Some(code) }
    }
}

/// What a scripted program is given when it is interrupted, in place of a line.
pub const INTERRUPTED: &str = "\u{3}";

/// What a scripted program is given when its input is closed, in place of a line.
pub const INPUT_CLOSED: &str = "\u{4}";

/// A scripted program: given each line written to it ([`INTERRUPTED`] and [`INPUT_CLOSED`] too), what it does.
pub type Responder = Box<dyn FnMut(&str) -> Reply + Send>;

type Factory = dyn Fn(&Cmd) -> io::Result<Responder> + Send + Sync;

/// Starts scripted programs and keeps every command and line given to them.
pub struct FakeDuplexRunner {
    factory: Box<Factory>,
    calls: Mutex<Vec<Cmd>>,
    written: std::sync::Arc<Mutex<Vec<String>>>,
}

impl FakeDuplexRunner {
    /// A runner whose programs answer as `factory`'s responder for their command does.
    pub fn new(factory: impl Fn(&Cmd) -> io::Result<Responder> + Send + Sync + 'static) -> FakeDuplexRunner {
        FakeDuplexRunner {
            factory: Box::new(factory),
            calls: Mutex::new(Vec::new()),
            written: std::sync::Arc::default(),
        }
    }

    /// The commands started so far.
    #[must_use]
    pub fn calls(&self) -> Vec<Cmd> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Every line written to the programs, in order.
    #[must_use]
    pub fn written(&self) -> Vec<String> {
        self.written.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Debug for FakeDuplexRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeDuplexRunner").field("calls", &self.calls()).finish_non_exhaustive()
    }
}

struct FakeDuplex {
    respond: Responder,
    queue: VecDeque<String>,
    written: std::sync::Arc<Mutex<Vec<String>>>,
    killed: bool,
    exited: Option<i32>,
}

impl FakeDuplex {
    fn hear(&mut self, line: &str) {
        if self.killed || self.exited.is_some() {
            return;
        }
        let reply = (self.respond)(line);
        self.queue.extend(reply.lines);
        self.exited = reply.exit;
    }
}

impl Duplex for FakeDuplex {
    fn send(&mut self, line: &str) -> io::Result<()> {
        if self.killed {
            return Err(io::Error::other("killed"));
        }
        if self.exited.is_some() {
            return Err(io::Error::other("exited"));
        }
        self.written.lock().unwrap_or_else(PoisonError::into_inner).push(line.to_string());
        self.hear(line);
        Ok(())
    }

    fn receive(&mut self, wait: Duration) -> Received {
        if self.killed {
            return Received::Closed;
        }
        if let Some(line) = self.queue.pop_front() {
            Received::Line(line)
        } else if self.exited.is_some() {
            Received::Closed
        } else {
            thread::sleep(wait.min(Duration::from_millis(5)));
            Received::Nothing
        }
    }

    fn close_input(&mut self) {
        self.hear(INPUT_CLOSED);
    }

    fn interrupt(&mut self) {
        self.hear(INTERRUPTED);
    }

    fn kill(&mut self) {
        self.killed = true;
    }

    fn finish(&mut self) -> io::Result<(Exit, String)> {
        let exit = match (self.killed, self.exited) {
            (_, Some(code)) => Exit::Code(code),
            (true, None) => Exit::Signal(9),
            (false, None) => Exit::Code(0),
        };
        Ok((exit, String::new()))
    }
}

impl DuplexRunner for FakeDuplexRunner {
    fn spawn_duplex(&self, cmd: &Cmd) -> io::Result<Box<dyn Duplex>> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner).push(cmd.clone());
        let respond = (self.factory)(cmd)?;
        Ok(Box::new(FakeDuplex {
            respond,
            queue: VecDeque::new(),
            written: self.written.clone(),
            killed: false,
            exited: None,
        }))
    }
}
