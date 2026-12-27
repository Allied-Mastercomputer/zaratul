//! The program's command line and the files it reads for one turn.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use am_backend_process::{child_env, Cmd};
use am_backend_proto::{Effort, Env, Section};
use serde_json::json;

use crate::server::{Endpoint, SERVER};

/// Variables that would send the chat to another account than the one the person signed in with.
const CREDENTIALS: [&str; 3] = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_BASE_URL"];

/// The runtime folder the program finds other sessions of itself through, and is found by them; it gets one of its own
/// inside the session's folder, so no other session can reach the program or send it text during a turn.
const RUNTIME_VAR: &str = "XDG_RUNTIME_DIR";

const SYSTEM: &str = "system.md";
const TOOLS: &str = "tools.json";
const RUNTIME: &str = "run";

/// How a session's turns run.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The runner's id in the host's configuration, kept with the program's session.
    pub runner: String,
    /// The program.
    pub exe: PathBuf,
    /// The variables it may see; those naming another account or key are left out.
    pub env: Env,
    /// The model, as the program names it.
    pub model: String,
    /// Thinking effort (`None`: the model's default).
    pub effort: Option<Effort>,
    /// The most model calls in one turn.
    pub max_steps: u32,
    /// The session's own folder for the program. It must stay the same: the program finds its sessions by the folder
    /// it runs in.
    pub folder: PathBuf,
}

/// Make the folder at `path`, open to this user alone.
fn private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Write `text` to `path`, readable by this user alone.
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)?.write_all(text.as_bytes())
}

/// Take away the file holding the endpoint's token.
pub(crate) fn clean(settings: &Settings) {
    let _ = fs::remove_file(settings.folder.join(TOOLS));
}

/// The command of one run, its files written: a new session, or `resume`d. The program's own commands stay off unless
/// `commands`, which only a run whose one message is such a command asks for.
pub(crate) fn prepare(
    settings: &Settings,
    system: &[Section],
    endpoint: &Endpoint,
    resume: Option<&str>,
    commands: bool,
) -> io::Result<Cmd> {
    let folder = &settings.folder;
    fs::create_dir_all(folder)?;
    let (system_file, tools_file) = (folder.join(SYSTEM), folder.join(TOOLS));
    let prompt = system.iter().map(|s| s.text.as_str()).collect::<Vec<_>>().join("\n\n");
    write_private(&system_file, &prompt)?;
    let headers = json!({"Authorization": format!("Bearer {}", endpoint.token)});
    let servers = json!({"mcpServers": {SERVER: {"type": "http", "url": endpoint.url, "headers": headers}}});
    write_private(&tools_file, &servers.to_string())?;

    let mut cmd = Cmd::new(&settings.exe)
        .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"])
        .args(["--include-partial-messages", "--replay-user-messages", "--model", settings.model.as_str()])
        .arg("--system-prompt-file")
        .arg(&system_file)
        .args(["--tools", "", "--strict-mcp-config", "--mcp-config"])
        .arg(&tools_file)
        .arg("--allowedTools")
        .arg(format!("mcp__{SERVER}"))
        .args(["--setting-sources", "", "--max-turns"])
        .arg(settings.max_steps.to_string())
        .current_dir(folder);
    if !commands {
        cmd = cmd.arg("--disable-slash-commands");
    }
    if let Some(effort) = settings.effort {
        cmd = cmd.args(["--effort", effort.as_str()]);
    }
    if let Some(id) = resume {
        cmd = cmd.args(["--resume", id]);
    }
    for (k, v) in child_env(&settings.env) {
        if !CREDENTIALS.contains(&k.as_str()) && k != RUNTIME_VAR {
            cmd = cmd.env(k, v);
        }
    }
    let runtime = folder.join(RUNTIME);
    private_dir(&runtime)?;
    Ok(cmd.env(RUNTIME_VAR, &runtime))
}
