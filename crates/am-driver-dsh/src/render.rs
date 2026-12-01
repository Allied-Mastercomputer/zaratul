//! The files and the command line of one run: the overlay, the policy plugin and its policy.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use am_backend_proto::{Deny, DriverError, Grant, HandInText, Request, Tool, HAND_IN_JS};
use serde_json::{json, Value};

use crate::Boot;

const POLICY_JS: &str = include_str!("run_policy.mjs");

/// Rows every run turns off: workspace instructions and skills (tokens), delegation, background jobs and scheduling
/// (a run is one agent), the LLM session title (tokens), plugin management.
pub const ALWAYS_OFF: &[&str] = &[
    "agent-instructions",
    "skill-filesystem",
    "tool-skill",
    "session-title-llm",
    "tool-jobs",
    "tool-subagent",
    "tool-subagent-fork",
    "tool-subagent-control",
    "tool-agent-team",
    "tool-workflow",
    "tool-todo",
    "tool-goal",
    "command-goal",
    "goal-round-driver",
    "plan-mode",
    "tool-plugin-manager",
    "tool-pwsh",
    "mcp-resources",
];

/// Rows every run turns on: the headless profile turns the credentials store off (keys from the environment only).
pub const ALWAYS_ON: &[&str] = &["credentials"];

/// The files a run writes into its scratch folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Files {
    /// The overlay applied last.
    pub overlay: PathBuf,
    /// The policy plugin.
    pub plugin: PathBuf,
    /// The policy it reads.
    pub policy: PathBuf,
}

/// `provider/model` → (provider, model).
///
/// # Errors
/// The model is not `provider/model`.
pub fn split_model(model: &str) -> Result<(&str, &str), DriverError> {
    match model.split_once('/') {
        Some((p, m)) if !p.is_empty() && !m.is_empty() => Ok((p, m)),
        _ => Err(DriverError::Unsupported(format!(
            "dsh model {model:?} must be provider/model (for example deepseek-official/deepseek-flash)"
        ))),
    }
}

/// The rows a run turns off.
#[must_use]
pub fn off(request: &Request, boot: &Boot) -> Vec<String> {
    let has = |t| request.policy.tools.contains(&t);
    let mut off: Vec<String> = ALWAYS_OFF.iter().map(|s| (*s).to_string()).collect();
    if !has(Tool::Bash) {
        off.push("tool-bash".into());
    }
    if !has(Tool::Grep) && !has(Tool::Glob) {
        off.push("tool-fs-search".into());
    }
    if !has(Tool::WebSearch) && !has(Tool::WebFetch) {
        off.extend(["tool-web", "web-search-deepseek"].map(String::from));
    }
    off.extend(boot.disable.iter().cloned());
    off
}

/// YAML scalar: a JSON string is a valid YAML double-quoted scalar.
fn q(s: &str) -> String {
    Value::from(s).to_string()
}

/// The overlay: the model, the rows on and off, the policy plugin.
#[must_use]
pub fn overlay(provider: &str, model: &str, off: &[String], plugin: &Path, policy: &Path) -> String {
    let mut y = format!(
        "# run overlay (generated per run)\n- id: agent-default-model\n  config:\n    provider: {}\n    model: {}\n",
        q(provider),
        q(model)
    );
    for id in ALWAYS_ON {
        let _ = writeln!(y, "- id: {}\n  disabled: false", q(id));
    }
    for id in off {
        let _ = writeln!(y, "- id: {}\n  disabled: true", q(id));
    }
    let _ = writeln!(
        y,
        "- insert:\n    - id: run-policy\n      name: {}\n      config:\n        policy: {}",
        q(&plugin.display().to_string()),
        q(&policy.display().to_string())
    );
    y
}

/// The policy the plugin reads.
#[must_use]
pub fn policy(request: &Request) -> Value {
    let (mut read_trees, mut edit_files, mut edit_trees, mut commands, mut deny_trees, mut deny_globs) =
        (vec![], vec![], vec![], vec![], vec![], vec![]);
    for g in &request.policy.grants {
        match g {
            Grant::ReadTree(p) => read_trees.push(p.display().to_string()),
            Grant::EditFile(p) => edit_files.push(p.display().to_string()),
            Grant::EditTree(p) => edit_trees.push(p.display().to_string()),
            Grant::Command(c) => commands.push(c.clone()),
            Grant::Use(_) => {}
        }
    }
    for d in &request.policy.denies {
        match d {
            Deny::ReadTree(p) => deny_trees.push(p.display().to_string()),
            Deny::ReadGlob(g) => deny_globs.push(g.clone()),
        }
    }
    let tools: Vec<&str> = request.policy.tools.iter().map(|t| t.name()).collect();
    let hand_in = request.policy.hand_in.as_ref().map(|h| {
        json!({"files": h.files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>(), "check": h.check,
               "nudges": h.nudges, "text": HandInText::default()})
    });
    json!({"cwd": request.cwd.display().to_string(), "tools": tools, "readTrees": read_trees, "editFiles": edit_files,
           "editTrees": edit_trees, "commands": commands, "denyTrees": deny_trees, "denyGlobs": deny_globs,
           "maxTurns": request.policy.max_turns, "handIn": hand_in})
}

fn write(path: &Path, text: &str) -> Result<(), DriverError> {
    std::fs::write(path, text)
        .map_err(|source| DriverError::Io { context: format!("cannot write {}", path.display()), source })
}

/// Write the overlay, the plugin and its policy into `scratch`.
///
/// # Errors
/// A file cannot be written.
pub fn write_files(
    scratch: &Path,
    request: &Request,
    provider: &str,
    model: &str,
    boot: &Boot,
) -> Result<Files, DriverError> {
    let files = Files {
        overlay: scratch.join("overlay.yml"),
        plugin: scratch.join("run-policy.mjs"),
        policy: scratch.join("policy.json"),
    };
    write(&files.plugin, POLICY_JS)?;
    write(&scratch.join("hand_in.mjs"), HAND_IN_JS)?;
    write(&files.policy, &serde_json::to_string_pretty(&policy(request)).unwrap_or_default())?;
    write(&files.overlay, &overlay(provider, model, &off(request, boot), &files.plugin, &files.policy))?;
    Ok(files)
}

/// The command line of a run whose files are written.
#[must_use]
pub fn command(exe: &Path, boot: &Boot, files: &Files, request: &Request) -> Vec<String> {
    let mut cmd = vec![exe.display().to_string(), "--profile".into(), boot.profile.clone()];
    for p in boot.patches.iter().chain(std::iter::once(&files.overlay)) {
        cmd.push("--patch".into());
        cmd.push(p.display().to_string());
    }
    cmd.extend(["--json", "--approval-policy", "never", "--permission-mode", "workspace-write"].map(String::from));
    for d in &request.dirs {
        cmd.push("--add-dir".into());
        cmd.push(d.display().to_string());
    }
    cmd.push(request.prompt.clone());
    cmd
}
