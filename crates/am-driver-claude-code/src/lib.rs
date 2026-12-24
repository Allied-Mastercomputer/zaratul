//! The Claude Code driver (kind `claude-code`): a run is one `claude -p`, non-interactively.
//!
//! The policy renders as Claude Code flags: the tools in `--tools`, each grant as an `--allowedTools` rule (absolute
//! paths take a leading `//`), each denial as a `--disallowedTools` rule, `dontAsk` permissions, no MCP servers, no
//! slash commands, only project settings (a run starts in the folder the harness chose, so another project's
//! instructions and hooks add nothing), the route's effort as `--effort`, the request's folders as `--add-dir`, the turn cap as `--max-turns`, a
//! resume token as `--resume`, and `--no-session-persistence` for a run that is neither resumed nor resumable. Its `--output-format stream-json` lines become events ([`stream::ClaudeStream`]).
//!
//! A run with a hand-in gets Claude Code hooks checking its files while it goes ([`hand_in`]), where `node` is found.
//!
//! Settings: `executable` (a path; else the harness's `claude` executable, else `claude` on its `PATH`).

pub mod hand_in;
pub mod lines;
pub mod stream;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use am_backend_process::{
    child_env, find_executable, fresh_folder, run_streamed, version, Cmd, ProcessRunner, SystemRunner,
};
use am_backend_proto::{
    Cancel, Capabilities, Conversational, Deny, Driver, DriverError, DriverInfo, Env, Event, Grant, Health, Instance,
    InstanceId, Report, Run, SelectionTransition, SettingGate, SettingInfo, SettingValue, Settings, SettingsReader,
};
use serde_json::Value;

/// The driver kind configuration names.
pub const KIND: &str = "claude-code";

/// The driver and its settings.
pub const INFO: DriverInfo = DriverInfo {
    kind: KIND,
    title: "Claude Code",
    about: "Runs each step with the claude program on this machine, signed in as that program is.",
    effort: true,
    settings: &[SettingInfo {
        key: "executable",
        about: "The claude program to run; the one on the PATH when unset.",
        value: SettingValue::Path,
        required: false,
        gate: Some(SettingGate::StartsProgram),
    }],
};

/// The driver; starts programs through its runner.
#[derive(Debug, Clone)]
pub struct ClaudeCode {
    runner: Arc<dyn ProcessRunner>,
}

impl Default for ClaudeCode {
    fn default() -> Self {
        ClaudeCode { runner: Arc::new(SystemRunner) }
    }
}

impl ClaudeCode {
    /// The driver over this machine's processes.
    #[must_use]
    pub fn new() -> ClaudeCode {
        ClaudeCode::default()
    }

    /// The driver over `runner` (tests).
    #[must_use]
    pub fn with_runner(runner: Arc<dyn ProcessRunner>) -> ClaudeCode {
        ClaudeCode { runner }
    }
}

impl Driver for ClaudeCode {
    fn info(&self) -> DriverInfo {
        INFO
    }

    fn create(&self, id: InstanceId, settings: &Settings, env: &Env) -> Result<Arc<dyn Instance>, DriverError> {
        let mut reader = SettingsReader::new(&id, settings);
        let exe = reader.path("executable")?;
        reader.finish()?;
        let exe = exe.or_else(|| find_executable(env, "claude"));
        let node = find_executable(env, "node");
        Ok(Arc::new(ClaudeInstance { id, exe, node, env: env.clone(), runner: self.runner.clone() }))
    }
}

/// One configured Claude Code.
#[derive(Debug)]
pub struct ClaudeInstance {
    id: InstanceId,
    exe: Option<PathBuf>,
    /// Runs the hand-in hooks.
    node: Option<PathBuf>,
    env: Env,
    runner: Arc<dyn ProcessRunner>,
}

impl ClaudeInstance {
    fn missing(&self) -> String {
        format!("no claude executable: set executable under [backends.{}] or put claude on PATH", self.id)
    }

    /// The command line of `run` with the program at `exe`, loading `settings` (the hand-in hooks) when given.
    #[must_use]
    pub fn command(exe: &Path, run: &Run<'_>, settings: Option<&Path>) -> Vec<String> {
        let request = run.request;
        let policy = &request.policy;
        let tools: Vec<&str> = policy.tools.iter().map(|t| t.name()).collect();
        let mut cmd: Vec<String> = vec![
            exe.display().to_string(),
            "-p".into(),
            request.prompt.clone(),
            "--model".into(),
            run.model.to_string(),
        ];
        if let Some(effort) = run.effort {
            cmd.extend(["--effort", effort.as_str()].map(String::from));
        }
        cmd.extend([
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--tools".into(),
            tools.join(","),
            "--allowedTools".into(),
        ]);
        cmd.extend(policy.grants.iter().map(rule));
        cmd.push("--disallowedTools".into());
        cmd.extend(policy.denies.iter().map(deny_rule));
        cmd.extend(
            [
                "--permission-mode",
                "dontAsk",
                "--strict-mcp-config",
                "--disable-slash-commands",
                "--setting-sources",
                "project",
            ]
            .map(String::from),
        );
        for d in &request.dirs {
            cmd.push("--add-dir".into());
            cmd.push(d.display().to_string());
        }
        if let Some(t) = policy.max_turns {
            cmd.push("--max-turns".into());
            cmd.push(t.to_string());
        }
        if let Some(s) = settings {
            cmd.push("--settings".into());
            cmd.push(s.display().to_string());
        }
        if let Some(token) = &request.resume {
            cmd.push("--resume".into());
            cmd.push(token.0.clone());
        } else if !request.resumable {
            // a one-shot run is never resumed: Claude Code keeps no session file for it
            cmd.push("--no-session-persistence".into());
        }
        cmd
    }
}

fn rule(grant: &Grant) -> String {
    match grant {
        Grant::ReadTree(p) => format!("Read(/{}/**)", p.display()),
        Grant::EditFile(p) => format!("Edit(/{})", p.display()),
        Grant::EditTree(p) => format!("Edit(/{}/**)", p.display()),
        Grant::Command(c) => format!("Bash({c}:*)"),
        Grant::Use(t) => t.name().to_string(),
    }
}

fn deny_rule(deny: &Deny) -> String {
    match deny {
        Deny::ReadTree(p) => format!("Read(/{}/**)", p.display()),
        Deny::ReadGlob(g) => format!("Read(/{g})"),
    }
}

impl Instance for ClaudeInstance {
    fn id(&self) -> &InstanceId {
        &self.id
    }

    fn kind(&self) -> &'static str {
        KIND
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            tool_allow_list: true,
            path_guard: true,
            turn_cap: true,
            streaming: true,
            usage: true,
            cost: true,
            resume: true,
            mcp: true,
            cancel: true,
            list_models: false,
            hand_in: self.node.is_some(),
        }
    }

    fn health(&self) -> Health {
        match &self.exe {
            None => Health::missing(self.missing()),
            Some(exe) => match version(self.runner.as_ref(), exe, &self.env) {
                Some(v) => Health::installed(Some(v)),
                None => {
                    Health { detail: Some(format!("{} --version failed", exe.display())), ..Health::installed(None) }
                }
            },
        }
    }

    fn conversational(&self) -> Option<&dyn Conversational> {
        Some(self)
    }

    fn run(&self, run: &Run<'_>, cancel: &Cancel, on_event: &mut dyn FnMut(Event)) -> Result<Report, DriverError> {
        let Some(exe) = &self.exe else {
            return Err(DriverError::NotInstalled(self.missing()));
        };
        let scratch = &run.request.scratch;
        fresh_folder(scratch).map_err(|source| DriverError::Io {
            context: format!("cannot make the run's folder {}", scratch.display()),
            source,
        })?;
        let hooks = match (&run.request.policy.hand_in, &self.node) {
            (Some(h), Some(node)) => Some(hand_in::write_hooks(scratch, h, node)?),
            _ => None,
        };
        let argv = Self::command(exe, run, hooks.as_deref());
        let mut cmd = Cmd::new(&argv[0]).args(&argv[1..]).current_dir(&run.request.cwd);
        for (k, v) in child_env(&self.env) {
            cmd = cmd.env(k, v);
        }
        let mut parser = stream::ClaudeStream::default();
        run_streamed(self.runner.as_ref(), &cmd, run.request.timeout, cancel, &mut parser, on_event)
    }
}

/// A session resumed with `--resume` takes whatever `--model` the next run passes.
impl Conversational for ClaudeInstance {
    fn continuation_key(&self) -> String {
        format!("{KIND}:instance:{}", self.id)
    }

    fn selection_transition(&self, _from_model: &str, _to_model: &str) -> SelectionTransition {
        SelectionTransition::ApplyNextTurn
    }
}

/// Whether a JSON value counts as present: not null, false, zero or empty.
#[must_use]
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// A JSON value as text: a string as it is, anything else as JSON.
#[must_use]
pub(crate) fn text_of(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_string)
}
