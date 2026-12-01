//! Answering an agent's permission requests from the run's policy: allowed only when the policy grants it, denied
//! otherwise and by default.

use std::path::{Path, PathBuf};

use am_backend_proto::{Deny, Grant, Policy, Tool};
use serde_json::Value;

/// The answer to one permission request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Allow this once.
    Allow,
    /// Refuse, with why.
    Deny(String),
}

/// Decides permission requests.
pub trait PermissionResolver: Send + Sync {
    /// The answer for the ACP `toolCall` of a request.
    fn decide(&self, call: &Value) -> Decision;
}

/// Characters that chain, pipe or redirect a shell command.
const SHELL_META: &[&str] = &[";", "&", "|", "`", "<", ">", "$(", "\n"];

/// Decides from a policy: reads under the run's folder or a granted tree and never under a denial; writes to granted
/// files and trees; one granted command; the web tools only when granted.
#[derive(Debug, Clone)]
pub struct PolicyResolver<'p> {
    policy: &'p Policy,
    cwd: &'p Path,
}

fn glob_match(path: &str, glob: &str) -> bool {
    let parts: Vec<&str> = glob.split('*').collect();
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else { return false };
    if parts.len() == 1 {
        return path == glob;
    }
    if !path.starts_with(first) || !path.ends_with(last) || path.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &path[first.len()..path.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

impl<'p> PolicyResolver<'p> {
    /// A resolver for runs under `policy` starting in `cwd`.
    #[must_use]
    pub fn new(policy: &'p Policy, cwd: &'p Path) -> PolicyResolver<'p> {
        PolicyResolver { policy, cwd }
    }

    fn has(&self, tool: Tool) -> bool {
        self.policy.tools.contains(&tool)
    }

    fn absolute(&self, p: &str) -> PathBuf {
        let p = Path::new(p);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            self.cwd.join(p)
        }
    }

    fn may_read(&self, p: &Path) -> bool {
        let denied = self.policy.denies.iter().any(|d| match d {
            Deny::ReadTree(t) => p.starts_with(t),
            Deny::ReadGlob(g) => glob_match(&p.display().to_string(), g),
        });
        !denied
            && (p.starts_with(self.cwd)
                || self.policy.grants.iter().any(|g| matches!(g, Grant::ReadTree(t) if p.starts_with(t))))
    }

    fn may_write(&self, p: &Path) -> bool {
        self.policy.grants.iter().any(|g| match g {
            Grant::EditFile(f) => p == f,
            Grant::EditTree(t) => p.starts_with(t),
            _ => false,
        })
    }

    fn locations(&self, call: &Value) -> Vec<PathBuf> {
        call.get("locations")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|l| l.get("path").and_then(Value::as_str))
            .map(|p| self.absolute(p))
            .collect()
    }

    fn command(call: &Value) -> Option<String> {
        let input = call.get("rawInput")?;
        match input.get("command")? {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Array(parts) => {
                Some(parts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ").trim().to_string())
            }
            _ => None,
        }
    }
}

impl PermissionResolver for PolicyResolver<'_> {
    fn decide(&self, call: &Value) -> Decision {
        let deny = |why: String| Decision::Deny(why);
        let paths = self.locations(call);
        match call.get("kind").and_then(Value::as_str) {
            Some("read" | "search") => {
                let tool =
                    if call.get("kind").and_then(Value::as_str) == Some("read") { Tool::Read } else { Tool::Grep };
                if !(self.has(tool) || (tool == Tool::Grep && self.has(Tool::Glob))) {
                    return deny(format!("{} is not allowed in this run", tool.name()));
                }
                match paths.iter().find(|p| !self.may_read(p)) {
                    Some(p) => deny(format!("may not read {}", p.display())),
                    None => Decision::Allow,
                }
            }
            Some("edit" | "delete" | "move") => {
                if !self.has(Tool::Write) && !self.has(Tool::Edit) {
                    return deny("no writing in this run".into());
                }
                if paths.is_empty() {
                    return deny("a write must name its files".into());
                }
                match paths.iter().find(|p| !self.may_write(p)) {
                    Some(p) => deny(format!("may not write {}", p.display())),
                    None => Decision::Allow,
                }
            }
            Some("execute") => {
                if !self.has(Tool::Bash) {
                    return deny("no shell in this run".into());
                }
                let Some(cmd) = Self::command(call) else { return deny("a command must be given".into()) };
                if SHELL_META.iter().any(|m| cmd.contains(m)) {
                    return deny("one command only: no chaining, pipes or redirection".into());
                }
                let ok = self.policy.commands().any(|c| cmd == c || cmd.starts_with(&format!("{c} ")));
                if ok {
                    Decision::Allow
                } else {
                    deny(format!(
                        "only these commands may run: {}",
                        self.policy.commands().collect::<Vec<_>>().join(", ")
                    ))
                }
            }
            Some("fetch") => {
                if self.has(Tool::WebFetch) || self.policy.grants.contains(&Grant::Use(Tool::WebFetch)) {
                    Decision::Allow
                } else {
                    deny("no web in this run".into())
                }
            }
            other => deny(format!("{} is not allowed in this run", other.unwrap_or("this tool"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_policy_decides() {
        let policy = Policy {
            tools: vec![Tool::Read, Tool::Write, Tool::Bash],
            grants: vec![
                Grant::ReadTree("/r".into()),
                Grant::EditFile("/r/out.md".into()),
                Grant::Command("tool check".into()),
            ],
            denies: vec![Deny::ReadGlob("/r/.env*".into())],
            max_turns: None,
            hand_in: None,
        };
        let r = PolicyResolver::new(&policy, Path::new("/w"));
        let call = |kind: &str, extra: Value| {
            let mut v = json!({"kind": kind});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            r.decide(&v)
        };
        assert_eq!(call("read", json!({"locations": [{"path": "/r/a.md"}, {"path": "notes.md"}]})), Decision::Allow);
        assert!(matches!(call("read", json!({"locations": [{"path": "/r/.env.local"}]})), Decision::Deny(_)));
        assert!(matches!(call("read", json!({"locations": [{"path": "/etc/passwd"}]})), Decision::Deny(_)));
        assert_eq!(call("edit", json!({"locations": [{"path": "/r/out.md"}]})), Decision::Allow);
        assert!(matches!(call("edit", json!({"locations": [{"path": "/r/a.md"}]})), Decision::Deny(_)));
        assert_eq!(call("execute", json!({"rawInput": {"command": "tool check 3"}})), Decision::Allow);
        assert!(matches!(call("execute", json!({"rawInput": {"command": "tool check; rm -rf /"}})), Decision::Deny(_)));
        assert!(matches!(call("execute", json!({"rawInput": {"command": ["rm", "x"]}})), Decision::Deny(_)));
        assert!(matches!(call("fetch", json!({})), Decision::Deny(_)));
        assert!(matches!(call("think", json!({})), Decision::Deny(_)));
        assert!(glob_match("/r/.env.local", "/r/.env*"));
        assert!(!glob_match("/r/env", "/r/.env*"));
    }
}
