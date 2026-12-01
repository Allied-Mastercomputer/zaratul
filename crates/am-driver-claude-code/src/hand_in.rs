//! A run's hand-in through Claude Code hooks: the ledger (`am_backend_proto::HAND_IN_JS`) and its hook program are
//! written into the run's folder with the hand-in and a settings file whose `PostToolUse` hook (the file tools) and
//! `Stop` hook call it; `claude -p --settings <file>` loads them. The hook runs on Node, so a run has hooks only where the
//! instance found `node`.

use std::path::{Path, PathBuf};

use am_backend_proto::{DriverError, HandIn, HandInText, HAND_IN_JS};
use serde_json::json;

const HOOK_JS: &str = include_str!("hand_in_hook.mjs");

/// One word for a POSIX shell: single-quoted, a quote inside closed and escaped.
fn sh_word(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn write(path: &Path, text: &str) -> Result<(), DriverError> {
    std::fs::write(path, text)
        .map_err(|source| DriverError::Io { context: format!("cannot write {}", path.display()), source })
}

/// The settings JSON whose hooks run `hook` on `node` for the hand-in in `spec`, its state in `state`.
#[must_use]
pub fn settings(node: &Path, hook: &Path, spec: &Path, state: &Path) -> serde_json::Value {
    let call = [node, hook, spec, state].map(|p| sh_word(&p.display().to_string())).join(" ");
    let hook_of = |kind: &str| json!([{"type": "command", "command": format!("{call} {kind}")}]);
    json!({"hooks": {
        "PostToolUse": [{"matcher": "Write|Edit|MultiEdit", "hooks": hook_of("post")}],
        "Stop": [{"hooks": hook_of("stop")}],
    }})
}

/// Write the hand-in's files into `scratch`; the settings file `claude` loads.
///
/// # Errors
/// A file cannot be written.
pub fn write_hooks(scratch: &Path, hand_in: &HandIn, node: &Path) -> Result<PathBuf, DriverError> {
    let (hook, spec, state, path) = (
        scratch.join("hand_in_hook.mjs"),
        scratch.join("hand-in.json"),
        scratch.join("hand-in.state.json"),
        scratch.join("settings.json"),
    );
    write(&scratch.join("hand_in.mjs"), HAND_IN_JS)?;
    write(&hook, HOOK_JS)?;
    let files: Vec<String> = hand_in.files.iter().map(|f| f.display().to_string()).collect();
    let doc = json!({"files": files, "check": hand_in.check, "nudges": hand_in.nudges, "text": HandInText::default()});
    write(&spec, &doc.to_string())?;
    write(&path, &settings(node, &hook, &spec, &state).to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{settings, sh_word};

    #[test]
    fn the_hooks_call_the_program_with_quoted_paths() {
        assert_eq!(sh_word("/a b/it's"), r"'/a b/it'\''s'");
        let s = settings(Path::new("/bin/node"), Path::new("/s/hook.mjs"), Path::new("/s/h.json"), Path::new("/s/st"));
        let post = s["hooks"]["PostToolUse"][0]["hooks"][0]["command"].as_str().unwrap();
        assert_eq!(post, "'/bin/node' '/s/hook.mjs' '/s/h.json' '/s/st' post");
        assert_eq!(s["hooks"]["PostToolUse"][0]["matcher"], "Write|Edit|MultiEdit");
        assert!(s["hooks"]["Stop"][0]["hooks"][0]["command"].as_str().unwrap().ends_with(" stop"));
    }
}
