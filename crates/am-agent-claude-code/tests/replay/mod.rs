//! A program that replays a recorded run (`fixtures/*.jsonl`, made by `record.py`): it prints what was printed, calls the
//! tool server where the real one did, and waits where the real one waited for us.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers: a failed unwrap is the report")]
#![allow(dead_code, reason = "each test file uses its own part")]

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use am_agent_claude_code::{ClaudeAgent, Endpoint, Settings, ToolCalls, ToolServer};
use am_agent_loop::{Approvals, Inbox, ToolHost, ToolOutput};
use am_backend_process::{Cmd, Duplex, DuplexRunner, Received};
use am_backend_proto::{Cancel, Env, Exit, Section};
use serde_json::Value;

type Answer = (String, ToolOutput);
type Slot = Arc<Mutex<Option<Arc<dyn ToolCalls>>>>;

/// Hands the open turn's tools to the replayed program.
#[derive(Default, Clone)]
pub struct Local(Slot);

impl ToolServer for Local {
    fn open(&self, calls: Arc<dyn ToolCalls>) -> io::Result<Endpoint> {
        *self.0.lock().unwrap() = Some(calls);
        Ok(Endpoint { url: "http://127.0.0.1:1/".into(), token: "t".into(), guard: Box::new(()) })
    }
}

/// Starts one recorded run per process, in order, and keeps the commands and the lines written.
pub struct Replays {
    runs: Mutex<VecDeque<&'static str>>,
    server: Local,
    cancel: Cancel,
    inbox: Mutex<Option<Inbox>>,
    pub commands: Mutex<Vec<Cmd>>,
    pub written: Arc<Mutex<Vec<Value>>>,
}

impl std::fmt::Debug for Replays {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Replays").finish_non_exhaustive()
    }
}

impl Replays {
    /// `cancel` is set where the recording was interrupted.
    pub fn new(runs: &[&'static str], server: &Local, cancel: &Cancel) -> Arc<Replays> {
        Arc::new(Replays {
            runs: Mutex::new(runs.iter().copied().collect()),
            server: server.clone(),
            cancel: cancel.clone(),
            inbox: Mutex::new(None),
            commands: Mutex::new(Vec::new()),
            written: Arc::default(),
        })
    }

    /// Where a message recorded during a turn is left, as a person would.
    pub fn steer_through(&self, inbox: Inbox) {
        *self.inbox.lock().unwrap() = Some(inbox);
    }

    pub fn args(&self, run: usize) -> Vec<String> {
        self.commands.lock().unwrap()[run].argv()
    }

    /// The text of the n-th message written.
    pub fn message(&self, n: usize) -> String {
        self.written.lock().unwrap()[n]["message"]["content"].as_str().unwrap().to_string()
    }
}

impl DuplexRunner for Replays {
    fn spawn_duplex(&self, cmd: &Cmd) -> io::Result<Box<dyn Duplex>> {
        self.commands.lock().unwrap().push(cmd.clone());
        let name = self.runs.lock().unwrap().pop_front().expect("one more recorded run");
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/{name}.jsonl"));
        let text = std::fs::read_to_string(path).unwrap();
        let steps = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        Ok(Box::new(Replay {
            steps,
            calls: self.server.0.lock().unwrap().clone().expect("the tools are served before the program starts"),
            answers: mpsc::channel(),
            answered: BTreeMap::new(),
            cancel: self.cancel.clone(),
            inbox: self.inbox.lock().unwrap().clone(),
            sent: VecDeque::new(),
            ids: Vec::new(),
            written: self.written.clone(),
            interrupted: false,
            closed: false,
            steered: false,
            pause: 0,
            stderr: String::new(),
        }))
    }
}

struct Replay {
    steps: VecDeque<Value>,
    calls: Arc<dyn ToolCalls>,
    answers: (Sender<Answer>, Receiver<Answer>),
    answered: BTreeMap<String, ToolOutput>,
    cancel: Cancel,
    inbox: Option<Inbox>,
    sent: VecDeque<Value>,
    ids: Vec<String>,
    written: Arc<Mutex<Vec<Value>>>,
    interrupted: bool,
    closed: bool,
    steered: bool,
    /// Looks at the output that find nothing, while a call just sent could be answered too early.
    pause: u32,
    stderr: String,
}

impl Replay {
    /// The recorded line with the ids our own messages had in this run.
    fn line(&self, out: &Value) -> String {
        let mut text = out.to_string();
        for (k, id) in self.ids.iter().enumerate() {
            text = text.replace(&format!("message-{}", k + 1), id);
        }
        text
    }

    /// Whether the step at the front is done; a line it prints.
    fn step(&mut self) -> Option<Received> {
        let step = self.steps.front()?.clone();
        let (kind, value) = step.as_object().unwrap().iter().next().unwrap();
        match kind.as_str() {
            "out" => {
                self.steps.pop_front();
                return Some(Received::Line(self.line(value)));
            }
            "in" => {
                let Some(line) = self.sent.pop_front() else {
                    // a message recorded during the turn: the person writes it now
                    if let (false, false, Some(inbox)) = (self.ids.is_empty(), self.steered, &self.inbox) {
                        inbox.push(value["message"]["content"].as_str().unwrap());
                        self.steered = true;
                    }
                    return Some(Received::Nothing);
                };
                self.ids.push(line["uuid"].as_str().unwrap().to_string());
            }
            "call" => {
                let (calls, tx) = (self.calls.clone(), self.answers.0.clone());
                let (id, name) =
                    (value["id"].as_str().unwrap().to_string(), value["name"].as_str().unwrap().to_string());
                let input = value["input"].clone();
                thread::spawn(move || {
                    let output = calls.call(Some(id.clone()), &name, input);
                    let _ = tx.send((id, output));
                });
                self.pause = 10;
            }
            "answer" => {
                self.answered.extend(self.answers.1.try_iter());
                let id = value["id"].as_str().unwrap();
                match self.answered.get(id) {
                    Some(output) => assert_eq!(output.error, value["error"].as_bool().unwrap(), "{output:?}"),
                    None => return Some(Received::Nothing),
                }
            }
            "signal" => {
                self.cancel.cancel();
                if !self.interrupted {
                    return Some(Received::Nothing);
                }
            }
            "eof" => {
                if !self.closed {
                    return Some(Received::Nothing);
                }
            }
            "stderr" => self.stderr = value.as_str().unwrap().to_string(),
            "exit" => {}
            other => unreachable!("a recording holds no {other}"),
        }
        self.steps.pop_front();
        None
    }
}

impl Duplex for Replay {
    fn send(&mut self, line: &str) -> io::Result<()> {
        let line: Value = serde_json::from_str(line).unwrap();
        self.written.lock().unwrap().push(line.clone());
        self.sent.push_back(line);
        Ok(())
    }

    fn receive(&mut self, _: Duration) -> Received {
        while !self.steps.is_empty() {
            if self.pause > 0 {
                self.pause -= 1;
                thread::sleep(Duration::from_millis(2));
                return Received::Nothing;
            }
            match self.step() {
                Some(Received::Nothing) => {
                    thread::sleep(Duration::from_millis(2));
                    return Received::Nothing;
                }
                Some(line) => return line,
                None => {}
            }
        }
        Received::Closed
    }

    fn close_input(&mut self) {
        self.closed = true;
    }

    fn interrupt(&mut self) {
        self.interrupted = true;
    }

    fn kill(&mut self) {
        self.steps.clear();
    }

    fn finish(&mut self) -> io::Result<(Exit, String)> {
        Ok((Exit::Code(0), self.stderr.clone()))
    }
}

/// An empty folder of the caller's own: two tests may replay the same run at the same time.
pub fn folder(tag: &str) -> std::path::PathBuf {
    static MADE: AtomicUsize = AtomicUsize::new(0);
    let (process, made) = (std::process::id(), MADE.fetch_add(1, Ordering::Relaxed));
    let dir = std::env::temp_dir().join(format!("am-agent-claude-code-{tag}-{process}-{made}"));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// A runner over recorded runs.
pub fn agent(
    tag: &str,
    runs: &Arc<Replays>,
    server: &Local,
    tools: Arc<dyn ToolHost>,
    by: Arc<dyn Approvals>,
) -> ClaudeAgent {
    let env = Env::new().var("HOME", "/home/x").var("ANTHROPIC_API_KEY", "k").var("CLAUDE_CODE_SSE_PORT", "1");
    let settings = Settings {
        runner: "claude".into(),
        exe: "claude".into(),
        env,
        model: "haiku".into(),
        effort: None,
        max_steps: 50,
        folder: folder(tag),
    };
    let prompt = vec![Section::new("role", "You are the clerk."), Section::new("rules", "Be short.")];
    ClaudeAgent::new(settings, Arc::new(server.clone()), tools, Arc::new(prompt))
        .with_approvals(by)
        .with_programs(runs.clone())
}
