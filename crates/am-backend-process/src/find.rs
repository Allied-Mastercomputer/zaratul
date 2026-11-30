//! Finding a program, the environment a child gets, the run's scratch folder, and a program's version.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use am_backend_proto::Env;

use crate::{Cmd, ProcessRunner};

/// Where `name` is: the path the harness gave for it, else the first `PATH` entry of the harness's environment
/// holding a file of that name; an absolute or relative path in `name` is used as it is when it exists.
#[must_use]
pub fn find_executable(env: &Env, name: &str) -> Option<PathBuf> {
    if let Some(p) = env.executable_of(name) {
        return Some(p.to_path_buf());
    }
    if name.contains('/') {
        let p = PathBuf::from(name);
        return p.is_file().then_some(p);
    }
    env.path_dirs().into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

/// Variables of an enclosing Claude Code session; a child agent must start as its own top-level session.
const PARENT_VARS: &[&str] = &["CLAUDECODE", "CLAUDE_PID", "CLAUDE_EFFORT"];
const PARENT_PREFIX: &str = "CLAUDE_CODE_";

/// The child's whole environment: the harness's variables without those of an enclosing Claude Code session.
#[must_use]
pub fn child_env(env: &Env) -> Vec<(String, String)> {
    env.vars()
        .filter(|(k, _)| !PARENT_VARS.contains(k) && !k.starts_with(PARENT_PREFIX))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Make `dir` an empty folder (removing what was there).
///
/// # Errors
/// The folder cannot be removed or created.
pub fn fresh_folder(dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    std::fs::create_dir_all(dir)
}

/// The first line `<exe> --version` prints, within five seconds.
#[must_use]
pub fn version(runner: &dyn ProcessRunner, exe: &Path, env: &Env) -> Option<String> {
    let mut cmd = Cmd::new(exe).arg("--version");
    for (k, v) in child_env(env) {
        cmd = cmd.env(k, v);
    }
    let out = runner.output(&cmd, Some(Duration::from_secs(5))).ok()?;
    if out.code != Some(0) {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string)
}
