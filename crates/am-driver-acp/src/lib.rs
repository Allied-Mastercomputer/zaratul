//! The Agent Client Protocol driver (kind `acp`): a run starts the agent, talks JSON-RPC to it over stdio
//! (`initialize`, `session/new` or `session/load`, `session/set_model` when the route names a model,
//! `session/prompt`), streams its `session/update`s as events and answers its `session/request_permission`s from the
//! request's policy, denying by default ([`permission`]). The protocol itself is a state machine with no IO
//! ([`protocol::AcpRun`]).
//!
//! An agent asks permission only for what it chooses to ask about, so the instance claims no tool allow-list and no
//! path guard unless `trust_permission_requests = true` says the agent asks for every tool use.
//!
//! Settings: `command` (the agent and its arguments, for example `["gemini", "--experimental-acp"]`; required),
//! `trust_permission_requests` (default false).

pub mod permission;
pub mod protocol;
pub mod translate;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use am_backend_process::{child_env, find_executable, fresh_folder, Cmd, DuplexRunner, Received, SystemRunner};
use am_backend_proto::{
    Cancel, Capabilities, Conversational, Driver, DriverError, DriverInfo, Env, Event, Exit, Health, Instance,
    InstanceId, Report, ResumeToken, Run, SelectionTransition, SettingGate, SettingInfo, SettingValue, Settings,
    SettingsReader, UsageTally,
};
use serde_json::Value;

use crate::permission::PolicyResolver;
use crate::protocol::{AcpRun, Outcome};

/// The driver kind configuration names.
pub const KIND: &str = "acp";

/// The driver and its settings.
pub const INFO: DriverInfo = DriverInfo {
    kind: KIND,
    title: "Agent Client Protocol",
    about: "Runs each step with an agent program on this machine that speaks the Agent Client Protocol.",
    effort: false,
    settings: &[
        SettingInfo {
            key: "command",
            about: "The agent program and its arguments.",
            value: SettingValue::List,
            required: true,
            gate: Some(SettingGate::StartsProgram),
        },
        SettingInfo {
            key: "trust_permission_requests",
            about: "The agent asks before every tool use, so its requests are enough to hold a step to its rules; no \
                    when unset.",
            value: SettingValue::Flag,
            required: false,
            gate: Some(SettingGate::LoosensRules),
        },
    ],
};

/// How often the run checks its cancel flag and deadline while the agent is quiet.
const TICK: Duration = Duration::from_millis(50);

/// How long a cancelled run waits for the agent's own `cancelled` answer before stopping it.
const GRACE: Duration = Duration::from_secs(2);

/// The driver; starts agents through its runner.
#[derive(Debug, Clone)]
pub struct Acp {
    runner: Arc<dyn DuplexRunner>,
}

impl Default for Acp {
    fn default() -> Self {
        Acp { runner: Arc::new(SystemRunner) }
    }
}

impl Acp {
    /// The driver over this machine's processes.
    #[must_use]
    pub fn new() -> Acp {
        Acp::default()
    }

    /// The driver over `runner` (tests).
    #[must_use]
    pub fn with_runner(runner: Arc<dyn DuplexRunner>) -> Acp {
        Acp { runner }
    }
}

impl Driver for Acp {
    fn info(&self) -> DriverInfo {
        INFO
    }

    fn create(&self, id: InstanceId, settings: &Settings, env: &Env) -> Result<Arc<dyn Instance>, DriverError> {
        let mut reader = SettingsReader::new(&id, settings);
        let command = reader.strings("command")?;
        let trust = reader.boolean("trust_permission_requests")?.unwrap_or(false);
        reader.finish()?;
        let Some((program, args)) = command.split_first() else {
            return Err(DriverError::Settings {
                instance: id.to_string(),
                message: "command must name the agent, for example [\"gemini\", \"--experimental-acp\"]".into(),
            });
        };
        let exe = find_executable(env, program);
        Ok(Arc::new(AcpInstance {
            id,
            program: program.clone(),
            exe,
            args: args.to_vec(),
            trust,
            env: env.clone(),
            runner: self.runner.clone(),
        }))
    }
}

/// One configured ACP agent.
#[derive(Debug)]
pub struct AcpInstance {
    id: InstanceId,
    program: String,
    exe: Option<PathBuf>,
    args: Vec<String>,
    trust: bool,
    env: Env,
    runner: Arc<dyn DuplexRunner>,
}

impl AcpInstance {
    fn missing(&self) -> String {
        format!("no {} executable: fix command under [backends.{}] or put it on PATH", self.program, self.id)
    }

    fn report(outcome: Outcome, session: Option<String>, can_load: bool, tally: &UsageTally, model: &str) -> Report {
        let (exit, error) = match outcome {
            Outcome::Stopped(reason) => match reason.as_str() {
                "end_turn" => (Exit::Code(0), None),
                "cancelled" => (Exit::Cancelled, None),
                other => (Exit::Code(0), Some(format!("the agent stopped: {other}"))),
            },
            Outcome::Failed(message) => (Exit::Code(1), Some(message)),
        };
        let mut report = Report::new(exit);
        report.error = error;
        report.usage = tally.total();
        report.model = (model != "default").then(|| model.to_string());
        report.resume = session.filter(|_| can_load).map(ResumeToken);
        report
    }
}

impl Instance for AcpInstance {
    fn id(&self) -> &InstanceId {
        &self.id
    }

    fn kind(&self) -> &'static str {
        KIND
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            tool_allow_list: self.trust,
            path_guard: self.trust,
            turn_cap: false,
            streaming: true,
            usage: false,
            cost: false,
            resume: true,
            mcp: false,
            cancel: true,
            list_models: false,
            hand_in: false,
        }
    }

    /// Read without starting the agent: only whether its program is there.
    fn health(&self) -> Health {
        if self.exe.is_some() {
            Health::installed(None)
        } else {
            Health::missing(self.missing())
        }
    }

    fn conversational(&self) -> Option<&dyn Conversational> {
        Some(self)
    }

    fn run(&self, run: &Run<'_>, cancel: &Cancel, on_event: &mut dyn FnMut(Event)) -> Result<Report, DriverError> {
        let Some(exe) = &self.exe else {
            return Err(DriverError::NotInstalled(self.missing()));
        };
        if cancel.is_cancelled() {
            return Ok(Report::new(Exit::Cancelled));
        }
        let request = run.request;
        fresh_folder(&request.scratch).map_err(|source| DriverError::Io {
            context: format!("cannot make the run's folder {}", request.scratch.display()),
            source,
        })?;
        let mut cmd = Cmd::new(exe).args(&self.args).current_dir(&request.cwd);
        for (k, v) in child_env(&self.env) {
            cmd = cmd.env(k, v);
        }
        let program = exe.display().to_string();
        let mut agent =
            self.runner.spawn_duplex(&cmd).map_err(|source| DriverError::Spawn { program: program.clone(), source })?;
        let resolver = PolicyResolver::new(&request.policy, &request.cwd);
        let resume = request.resume.as_ref().map(|t| t.0.clone());
        let mut acp = AcpRun::new(&request.prompt, &request.cwd, run.model, resume, &resolver);
        let send = |agent: &mut Box<dyn am_backend_process::Duplex>, v: &Value| {
            agent
                .send(&v.to_string())
                .map_err(|source| DriverError::Io { context: format!("cannot write to {program}"), source })
        };
        for w in acp.start() {
            send(&mut agent, &w)?;
        }
        let deadline = request.timeout.map(|t| Instant::now() + t);
        let mut cancelled_at: Option<Instant> = None;
        let mut tally = UsageTally::default();
        let stop = loop {
            if cancel.is_cancelled() && cancelled_at.is_none() {
                cancelled_at = Some(Instant::now());
                match acp.cancel() {
                    Some(note) => {
                        let _ = send(&mut agent, &note);
                    }
                    None => break Err(Exit::Cancelled),
                }
            }
            if cancelled_at.is_some_and(|t| t.elapsed() >= GRACE) {
                break Err(Exit::Cancelled);
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                break Err(Exit::TimedOut);
            }
            match agent.receive(TICK) {
                Received::Line(line) => {
                    let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                    let step = acp.push(&message);
                    for e in step.events {
                        tally.observe(&e);
                        on_event(e);
                    }
                    for w in &step.writes {
                        let _ = send(&mut agent, w);
                    }
                    if let Some(outcome) = step.done {
                        break Ok(outcome);
                    }
                }
                Received::Nothing => {}
                Received::Closed => break Err(Exit::Crashed(String::new())),
            }
        };
        agent.kill();
        let (process_exit, stderr) = agent.finish().unwrap_or((Exit::Crashed(String::new()), String::new()));
        let mut report = match stop {
            Ok(outcome) => Self::report(outcome, acp.session_id(), acp.can_load(), &tally, run.model),
            Err(Exit::Crashed(_)) => {
                let mut r = Report::new(process_exit);
                r.error = Some("the agent ended before it answered".into());
                r.usage = tally.total();
                r
            }
            Err(exit) => {
                let mut r = Report::new(exit);
                r.usage = tally.total();
                r
            }
        };
        report.stderr = stderr;
        Ok(report)
    }
}

/// An agent session resumed with `session/load` keeps its conversation; another model goes through
/// `session/set_model` on the next run, which keeps it too.
impl Conversational for AcpInstance {
    fn continuation_key(&self) -> String {
        format!("{KIND}:instance:{}", self.id)
    }

    fn selection_transition(&self, _from_model: &str, _to_model: &str) -> SelectionTransition {
        SelectionTransition::ApplyNextTurn
    }
}
