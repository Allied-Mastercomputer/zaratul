//! A model step a host harness hands to the session that called it (a profile routes the step's alias to a `host`
//! runner), and takes back once the session has written its files. The harness decides when to pause, how to resume
//! and how to check a file; this crate holds what every harness shares: the [`HandOut`] contract (one JSON shape on
//! MCP), [`how`] the session runs it, [`HandOut::written`], and the one [`Pending`] hand-out of a project or book
//! with the guard's question ([`Pending::allows`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub use am_routing::Dispatch;
use serde::{Deserialize, Serialize};

/// What the session does with a step handed out with `dispatch` on `model` (`None`: its own).
#[must_use]
pub fn how(dispatch: Dispatch, model: Option<&str>) -> String {
    match dispatch {
        Dispatch::Subagent => format!(
            "give the prompt, alone, to a fresh subagent on {}; it reads only the listed folders and writes exactly the listed files",
            model.unwrap_or("the alias's model")
        ),
        Dispatch::Inline => {
            "answer it yourself from the prompt; read only the listed folders and write exactly the listed files".into()
        }
    }
}

/// When `path` was last written (nanoseconds since the epoch, as text); `None` when it does not exist.
fn stamp(path: &Path) -> Option<String> {
    let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    Some(modified.duration_since(UNIX_EPOCH).ok()?.as_nanos().to_string())
}

/// A model step handed to the calling session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandOut {
    /// The step's id, the one its result is recorded under.
    pub id: String,
    /// The step's name.
    pub step: String,
    /// What the step does, when the harness names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The model alias.
    pub alias: String,
    /// How the session runs it.
    pub dispatch: Dispatch,
    /// The model it asks for (`None` inline: the session's own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// What the session does, in one line ([`how`]).
    pub how: String,
    /// The whole prompt.
    pub prompt: String,
    /// The folders the step may read.
    pub read: Vec<PathBuf>,
    /// The files the session must write.
    pub write: Vec<PathBuf>,
    /// Each file's last write when the step was handed out (absent: it did not exist).
    pub stamps: BTreeMap<PathBuf, Option<String>>,
}

impl HandOut {
    /// Step `id` (`step`, on `alias`) handed out with `dispatch` on `model`: `prompt`, the folders it may `read`,
    /// the files it must `write` (stamped now).
    #[must_use]
    #[allow(clippy::too_many_arguments, reason = "the contract's fields, each named at the call")]
    pub fn new(
        id: impl Into<String>,
        step: impl Into<String>,
        role: Option<String>,
        alias: impl Into<String>,
        dispatch: Dispatch,
        model: Option<String>,
        prompt: impl Into<String>,
        read: Vec<PathBuf>,
        write: Vec<PathBuf>,
    ) -> HandOut {
        let stamps = write.iter().map(|p| (p.clone(), stamp(p))).collect();
        let how = how(dispatch, model.as_deref());
        HandOut {
            id: id.into(),
            step: step.into(),
            role,
            alias: alias.into(),
            dispatch,
            model,
            how,
            prompt: prompt.into(),
            read,
            write,
            stamps,
        }
    }

    /// Every file it asks for was written since it was handed out and `accepts` it (the harness's check).
    pub fn written(&self, mut accepts: impl FnMut(&Path) -> bool) -> bool {
        !self.write.is_empty()
            && self.write.iter().all(|p| {
                let now = stamp(p);
                now.is_some() && now != self.stamps.get(p).cloned().flatten() && accepts(p)
            })
    }

    /// It asks for `path`.
    #[must_use]
    pub fn asks_for(&self, path: &Path) -> bool {
        self.write.iter().any(|p| p == path)
    }
}

/// The one hand-out a project or book waits on: `<dir>/handout.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    dir: PathBuf,
}

/// The file name of a pending hand-out.
const FILE: &str = "handout.json";

impl Pending {
    /// The pending hand-out kept in `dir` (the harness's state folder in a project or book).
    #[must_use]
    pub fn in_dir(dir: impl Into<PathBuf>) -> Pending {
        Pending { dir: dir.into() }
    }

    fn path(&self) -> PathBuf {
        self.dir.join(FILE)
    }

    /// Keep `handout` as the one waiting.
    ///
    /// # Errors
    /// The folder or the file cannot be written.
    pub fn put(&self, handout: &HandOut) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let text = serde_json::to_string_pretty(handout).map_err(std::io::Error::other)?;
        std::fs::write(self.path(), text)
    }

    /// The hand-out waiting, when there is one.
    #[must_use]
    pub fn get(&self) -> Option<HandOut> {
        let text = std::fs::read_to_string(self.path()).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Nothing waits any more.
    pub fn clear(&self) {
        let _ = std::fs::remove_file(self.path());
    }

    /// The guard's question: a pending hand-out kept in `<ancestor>/<state>` of `path` asks for `path`, so the session
    /// (or its subagent) may write it.
    #[must_use]
    pub fn allows(path: &Path, state: &str) -> bool {
        path.ancestors().skip(1).any(|dir| Pending::in_dir(dir.join(state)).get().is_some_and(|h| h.asks_for(path)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("am-handout-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        dir
    }

    fn handout(out: &Path) -> HandOut {
        HandOut::new(
            "r.write.1",
            "write",
            None,
            "main",
            Dispatch::Subagent,
            Some("sonnet".into()),
            "write it",
            vec![],
            vec![out.to_path_buf()],
        )
    }

    #[test]
    fn written_after_the_file_changes_and_its_check_accepts_it() {
        let dir = scratch("written");
        let out = dir.join("out.md");
        let h = handout(&out);
        assert!(h.how.contains("fresh subagent on sonnet"));
        assert!(!h.written(|_| true), "nothing written yet");
        std::fs::write(&out, "text").unwrap_or_else(|e| panic!("{e}"));
        assert!(h.written(|_| true));
        assert!(!h.written(|_| false), "the harness's check refuses it");
        let again = handout(&out);
        assert!(!again.written(|_| true), "unchanged since this hand-out");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pending_round_trip_and_the_guard_question() {
        let book = scratch("pending");
        let state = book.join(".state");
        let out = state.join("work").join("out.md");
        let pending = Pending::in_dir(&state);
        assert!(pending.get().is_none());
        pending.put(&handout(&out)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(pending.get().map(|h| h.id), Some("r.write.1".into()));
        assert!(Pending::allows(&out, ".state"));
        assert!(!Pending::allows(&state.join("work").join("other.md"), ".state"));
        pending.clear();
        assert!(!Pending::allows(&out, ".state"));
        let _ = std::fs::remove_dir_all(book);
    }

    #[test]
    fn inline_names_no_model() {
        assert!(how(Dispatch::Inline, None).starts_with("answer it yourself"));
    }
}
