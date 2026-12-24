//! The `DeepSeek` Harness driver (kind `dsh`): a run is one `dsh headless`.
//!
//! `dsh headless` has no model flag, no per-path permissions, no tool allow-list and no turn cap, so the policy goes
//! into files in the run's scratch folder, applied as the last `--patch` overlay ([`render`]):
//! - `overlay.yml` picks the model (`agent-default-model`), turns the credentials store on (the headless profile
//!   reads keys from the environment only), turns off what a run must not load or spend tokens on (workspace
//!   instructions, skills, subagents, the web unless granted, LLM session titles, …) and mounts
//! - `run-policy.mjs` with `policy.json`: a `tools/pre-execute` plugin that enforces the grants, the denials and the
//!   turn cap.
//!
//! Writes are also confined by DSH's own `workspace-write` sandbox to the request's folders (`--add-dir`), and
//! nothing asks for approval (`--approval-policy never`). The routed model is `provider/model`
//! (`deepseek-official/deepseek-flash`); the provider must be configured in the DSH profile or a patch. The `--json`
//! events become events ([`stream`]).
//!
//! Settings: `executable` (a path; else the harness's `dsh`, else `dsh` on its `PATH`), `profile` (default
//! `headless`), `patches` (overlays applied before the run's own), `disable` (more row ids to turn off).

pub mod render;
pub mod stream;

use std::path::PathBuf;
use std::sync::Arc;

use am_backend_process::{
    child_env, find_executable, fresh_folder, run_streamed, version, Cmd, ProcessRunner, SystemRunner,
};
use am_backend_proto::{
    Cancel, Capabilities, Driver, DriverError, DriverInfo, Env, Event, Health, Instance, InstanceId, Report, Run,
    SettingGate, SettingInfo, SettingValue, Settings, SettingsReader,
};

/// The driver kind configuration names.
pub const KIND: &str = "dsh";

/// The driver and its settings.
pub const INFO: DriverInfo = DriverInfo {
    kind: KIND,
    title: "DeepSeek Harness",
    about: "Runs each step with the dsh program on this machine, on the providers its profile holds.",
    effort: false,
    settings: &[
        SettingInfo {
            key: "executable",
            about: "The dsh program to run; the one on the PATH when unset.",
            value: SettingValue::Path,
            required: false,
            gate: Some(SettingGate::StartsProgram),
        },
        SettingInfo {
            key: "profile",
            about: "The profile the program starts with; headless when unset.",
            value: SettingValue::Text,
            required: false,
            gate: None,
        },
        SettingInfo {
            key: "patches",
            about: "Overlay files applied before the run's own; they may load plugins.",
            value: SettingValue::List,
            required: false,
            gate: Some(SettingGate::StartsProgram),
        },
        SettingInfo {
            key: "disable",
            about: "More rows of the profile to turn off, besides the ones every run turns off.",
            value: SettingValue::List,
            required: false,
            gate: None,
        },
    ],
};

/// The driver; starts programs through its runner.
#[derive(Debug, Clone)]
pub struct Dsh {
    runner: Arc<dyn ProcessRunner>,
}

impl Default for Dsh {
    fn default() -> Self {
        Dsh { runner: Arc::new(SystemRunner) }
    }
}

impl Dsh {
    /// The driver over this machine's processes.
    #[must_use]
    pub fn new() -> Dsh {
        Dsh::default()
    }

    /// The driver over `runner` (tests).
    #[must_use]
    pub fn with_runner(runner: Arc<dyn ProcessRunner>) -> Dsh {
        Dsh { runner }
    }
}

/// How an instance boots DSH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Boot {
    /// The profile (`--profile`).
    pub profile: String,
    /// Overlays applied before the run's own.
    pub patches: Vec<PathBuf>,
    /// Row ids turned off besides the ones every run turns off.
    pub disable: Vec<String>,
}

impl Default for Boot {
    fn default() -> Self {
        Boot { profile: "headless".into(), patches: Vec::new(), disable: Vec::new() }
    }
}

impl Driver for Dsh {
    fn info(&self) -> DriverInfo {
        INFO
    }

    fn create(&self, id: InstanceId, settings: &Settings, env: &Env) -> Result<Arc<dyn Instance>, DriverError> {
        let mut reader = SettingsReader::new(&id, settings);
        let exe = reader.path("executable")?;
        let profile = reader.string("profile")?;
        let patches = reader.strings("patches")?.into_iter().map(PathBuf::from).collect();
        let disable = reader.strings("disable")?;
        reader.finish()?;
        let boot = Boot { profile: profile.unwrap_or_else(|| Boot::default().profile), patches, disable };
        let exe = exe.or_else(|| find_executable(env, "dsh"));
        Ok(Arc::new(DshInstance { id, exe, boot, env: env.clone(), runner: self.runner.clone() }))
    }
}

/// One configured DSH.
#[derive(Debug)]
pub struct DshInstance {
    id: InstanceId,
    exe: Option<PathBuf>,
    boot: Boot,
    env: Env,
    runner: Arc<dyn ProcessRunner>,
}

impl DshInstance {
    fn missing(&self) -> String {
        format!("no dsh executable: set executable under [backends.{}] or put dsh on PATH", self.id)
    }
}

impl Instance for DshInstance {
    fn id(&self) -> &InstanceId {
        &self.id
    }

    fn kind(&self) -> &'static str {
        KIND
    }

    /// Tools, paths and the turn cap are enforced by the run's policy plugin; DSH prices nothing and the driver does
    /// not resume.
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            tool_allow_list: true,
            path_guard: true,
            turn_cap: true,
            streaming: true,
            usage: true,
            cost: false,
            resume: false,
            mcp: false,
            cancel: true,
            list_models: false,
            hand_in: true,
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

    fn run(&self, run: &Run<'_>, cancel: &Cancel, on_event: &mut dyn FnMut(Event)) -> Result<Report, DriverError> {
        let Some(exe) = &self.exe else {
            return Err(DriverError::NotInstalled(self.missing()));
        };
        let request = run.request;
        let (provider, model) = render::split_model(run.model)?;
        fresh_folder(&request.scratch).map_err(|source| DriverError::Io {
            context: format!("cannot make the run's folder {}", request.scratch.display()),
            source,
        })?;
        let files = render::write_files(&request.scratch, request, provider, model, &self.boot)?;
        let argv = render::command(exe, &self.boot, &files, request);
        let mut cmd = Cmd::new(&argv[0]).args(&argv[1..]).current_dir(&request.cwd);
        for (k, v) in child_env(&self.env) {
            cmd = cmd.env(k, v);
        }
        let mut parser = stream::DshStream::new(model);
        // DSH has no turn cap of its own: past the cap the run policy lets only writes through, and a run that still
        // goes on is stopped here (its own flag, so the harness's flag stays as it is)
        let stop = cancel.child();
        if let Some(max) = request.policy.max_turns {
            parser = parser.capped_at(max, stop.clone());
        }
        run_streamed(self.runner.as_ref(), &cmd, request.timeout, &stop, &mut parser, on_event)
    }
}
