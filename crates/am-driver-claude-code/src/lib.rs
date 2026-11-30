//! The Claude Code driver (kind `claude-code`): a run is one `claude -p`, non-interactively.
//!
//! The policy renders as Claude Code flags: the tools in `--tools`, each grant as an `--allowedTools` rule (absolute
//! paths take a leading `//`), each denial as a `--disallowedTools` rule, `dontAsk` permissions, no MCP servers, no
//! slash commands, only project settings (a run starts in the folder the harness chose, so another project's
//! instructions and hooks add nothing), the request's folders as `--add-dir`, the turn cap as `--max-turns`, a
//! resume token as `--resume`. Its `--output-format stream-json` lines become events ([`stream::ClaudeStream`]).
//!
//! Settings: `executable` (a path; else the harness's `claude` executable, else `claude` on its `PATH`).

pub mod stream;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use am_backend_process::{
    child_env, find_executable, fresh_folder, run_streamed, version, Cmd, ProcessRunner, SystemRunner,
};
use am_backend_proto::{
    Cancel, Capabilities, Deny, Driver, DriverError, Env, Event, Grant, Health, Instance, InstanceId, Report, Run,
    Settings,
};
use serde_json::Value;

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

fn settings_error(id: &InstanceId, message: impl Into<String>) -> DriverError {
    DriverError::Settings { instance: id.to_string(), message: message.into() }
}

impl Driver for ClaudeCode {
    fn kind(&self) -> &'static str {
        "claude-code"
    }

    fn create(&self, id: InstanceId, settings: &Settings, env: &Env) -> Result<Arc<dyn Instance>, DriverError> {
        let mut exe = None;
        for (key, value) in settings {
            match key.as_str() {
                "executable" => {
                    let Some(path) = value.as_str().filter(|s| !s.is_empty()) else {
                        return Err(settings_error(&id, "executable must be a path"));
                    };
                    exe = Some(PathBuf::from(path));
                }
                other => return Err(settings_error(&id, format!("unknown key {other} (known: executable)"))),
            }
        }
        let exe = exe.or_else(|| find_executable(env, "claude"));
        Ok(Arc::new(ClaudeInstance { id, exe, env: env.clone(), runner: self.runner.clone() }))
    }
}

/// One configured Claude Code.
#[derive(Debug)]
pub struct ClaudeInstance {
    id: InstanceId,
    exe: Option<PathBuf>,
    env: Env,
    runner: Arc<dyn ProcessRunner>,
}

impl ClaudeInstance {
    /// The command line of `run` with the program at `exe`.
    #[must_use]
    pub fn command(exe: &Path, run: &Run<'_>) -> Vec<String> {
        let request = run.request;
        let policy = &request.policy;
        let tools: Vec<&str> = policy.tools.iter().map(|t| t.name()).collect();
        let mut cmd: Vec<String> = vec![
            exe.display().to_string(),
            "-p".into(),
            request.prompt.clone(),
            "--model".into(),
            run.model.to_string(),
            "--output-format".into(),
            "stream-json".into(),
            "--verbose".into(),
            "--tools".into(),
            tools.join(","),
            "--allowedTools".into(),
        ];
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
        if let Some(token) = &request.resume {
            cmd.push("--resume".into());
            cmd.push(token.0.clone());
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
        "claude-code"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities { list_models: false, ..Capabilities::all() }
    }

    fn health(&self) -> Health {
        match &self.exe {
            None => Health::missing(format!(
                "no claude executable: set executable under [backends.{}] or put claude on PATH",
                self.id
            )),
            Some(exe) => match version(self.runner.as_ref(), exe, &self.env) {
                Some(v) => Health::installed(Some(v)),
                None => {
                    Health { detail: Some(format!("{} --version failed", exe.display())), ..Health::installed(None) }
                }
            },
        }
    }

    fn run(&self, run: &Run<'_>, cancel: &Cancel, on_event: &mut dyn FnMut(Event)) -> Result<Report, DriverError> {
        let Some(exe) = &self.exe else {
            return Err(DriverError::NotInstalled(format!(
                "no claude executable: set executable under [backends.{}] or put claude on PATH",
                self.id
            )));
        };
        let scratch = &run.request.scratch;
        fresh_folder(scratch).map_err(|source| DriverError::Io {
            context: format!("cannot make the run's folder {}", scratch.display()),
            source,
        })?;
        let argv = Self::command(exe, run);
        let mut cmd = Cmd::new(&argv[0]).args(&argv[1..]).current_dir(&run.request.cwd);
        for (k, v) in child_env(&self.env) {
            cmd = cmd.env(k, v);
        }
        let mut parser = stream::ClaudeStream::default();
        run_streamed(self.runner.as_ref(), &cmd, run.request.timeout, cancel, &mut parser, on_event)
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
