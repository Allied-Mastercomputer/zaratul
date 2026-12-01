//! The files a run owes and the check each goes through while the run goes: a driver that can (see
//! [`crate::Capabilities::hand_in`]) runs the check as soon as the model writes one of the files and hands the
//! refusal back to the model in the same run, and sends the run back when it ends owing a file. The harness checks the
//! files again after the run either way, so a driver that cannot is still safe, only dearer when the files are wrong.
//!
//! One logic for every driver: [`HandInLedger`] is the state (what is accepted, what is owed, the nudges left) and
//! [`HandInText`] the words the model reads. A driver whose loop runs in Rust uses the ledger itself; a driver whose
//! loop runs in another program (a harness plugin, a hook) gets the texts with the policy and keeps the same ledger
//! there ([`HAND_IN_JS`], tested against the same cases).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The ledger as an ES module (`HandIn` class, Node built-ins only), for a driver to write beside the program code it
/// mounts into a harness (a plugin, a hook) and import from there.
pub const HAND_IN_JS: &str = include_str!("hand_in.mjs");

/// The files a run hands in and how they are checked.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandIn {
    /// The files the run owes (absolute).
    pub files: Vec<PathBuf>,
    /// The program checking one written file, run with the file's path as its last argument: exit 0 accepts the
    /// file; any other exit refuses it, its output being what the model is told. No check: a written file is accepted.
    pub check: Option<Vec<String>>,
    /// How often a run that stops owing a file (missing or refused) is sent back to finish it.
    pub nudges: u32,
}

impl HandIn {
    /// A hand-in of `files`, checked by `check` (its words), sending the run back up to `nudges` times.
    #[must_use]
    pub fn new(files: Vec<PathBuf>, check: Option<Vec<String>>, nudges: u32) -> HandIn {
        HandIn { files, check, nudges }
    }

    /// Whether `path` is one of the files the run owes.
    #[must_use]
    pub fn owes(&self, path: &Path) -> bool {
        self.files.iter().any(|f| f == path)
    }

    /// The command line checking `file`, when the hand-in has a check.
    #[must_use]
    pub fn check_command(&self, file: &Path) -> Option<Vec<String>> {
        self.check.as_ref().map(|words| words.iter().cloned().chain([file.display().to_string()]).collect())
    }
}

/// What the model reads about its hand-in. `{file}` and `{why}` are filled per file, `{owed}` with the owed lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandInText {
    /// A written file the check refused.
    pub refused: String,
    /// The message sending back a run that stops owing files.
    pub nudge: String,
    /// One owed line: a file not written.
    pub missing: String,
    /// One owed line: a file the check refused.
    pub refused_line: String,
    /// Every file is accepted: the run should end.
    pub done: String,
}

impl Default for HandInText {
    fn default() -> Self {
        HandInText {
            refused: "Hand-in check refused {file}:\n{why}\nFix these problems and write the whole file again.".into(),
            nudge: "You are not done: this run must hand in its files by writing them with the file tools. Text in \
                    your reply is not a hand-in and is lost.\n{owed}\nWrite each file now (the whole file), then stop."
                .into(),
            missing: "- {file}: not written yet".into(),
            refused_line: "- {file}: refused by the check:\n{why}".into(),
            done: "your files are handed in and accepted: end the run now with a one-line summary".into(),
        }
    }
}

impl HandInText {
    fn fill(template: &str, file: &Path, why: &str) -> String {
        template.replace("{file}", &file.display().to_string()).replace("{why}", why)
    }
}

/// A check's verdict on one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Verdict {
    Accepted,
    /// Refused, with what the model is told.
    Refused(String),
}

/// The state of one run's hand-in.
#[derive(Debug, Clone)]
pub struct HandInLedger {
    hand_in: HandIn,
    text: HandInText,
    nudges_left: u32,
    /// file -> its last verdict
    verdicts: BTreeMap<PathBuf, Verdict>,
}

impl HandInLedger {
    /// The ledger of a run handing in `hand_in`, told in `text`.
    #[must_use]
    pub fn new(hand_in: HandIn, text: HandInText) -> HandInLedger {
        let nudges_left = hand_in.nudges;
        HandInLedger { hand_in, text, nudges_left, verdicts: BTreeMap::new() }
    }

    fn judge(&mut self, path: &Path, check: &mut dyn FnMut(&[String]) -> Verdict) -> Verdict {
        let verdict = match self.hand_in.check_command(path) {
            Some(argv) => check(&argv),
            None => Verdict::Accepted,
        };
        self.verdicts.insert(path.to_path_buf(), verdict.clone());
        verdict
    }

    /// After the model wrote `path`: the feedback it gets, or `None` (accepted, or not an owed file).
    pub fn written(&mut self, path: &Path, check: &mut dyn FnMut(&[String]) -> Verdict) -> Option<String> {
        if !self.hand_in.owes(path) {
            return None;
        }
        match self.judge(path, check) {
            Verdict::Accepted => None,
            Verdict::Refused(why) => Some(HandInText::fill(&self.text.refused, path, &why)),
        }
    }

    /// Every owed file is written in this run and accepted.
    #[must_use]
    pub fn complete(&self) -> bool {
        self.hand_in.files.iter().all(|f| matches!(self.verdicts.get(f), Some(Verdict::Accepted)))
    }

    /// The refusal a finished hand-in gives any other call.
    #[must_use]
    pub fn done_text(&self) -> &str {
        &self.text.done
    }

    /// At the end of the run: the message sending it back while it owes a file and has nudges left. An owed file
    /// already on disk (`exists`) but not written in this run is checked now.
    pub fn nudge(
        &mut self,
        exists: &dyn Fn(&Path) -> bool,
        check: &mut dyn FnMut(&[String]) -> Verdict,
    ) -> Option<String> {
        let mut owed = Vec::new();
        for f in self.hand_in.files.clone() {
            if !self.verdicts.contains_key(&f) {
                if !exists(&f) {
                    owed.push(HandInText::fill(&self.text.missing, &f, ""));
                    continue;
                }
                let _ = self.judge(&f, check);
            }
            if let Some(Verdict::Refused(why)) = self.verdicts.get(&f) {
                owed.push(HandInText::fill(&self.text.refused_line, &f, why));
            }
        }
        if owed.is_empty() || self.nudges_left == 0 {
            return None;
        }
        self.nudges_left -= 1;
        Some(self.text.nudge.replace("{owed}", &owed.join("\n")))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{HandIn, HandInLedger, HandInText, Verdict};

    fn spec() -> HandIn {
        HandIn::new(vec!["/r/out/1.md".into(), "/r/out/tx.json".into()], Some(vec!["tool".into(), "handin".into()]), 1)
    }

    fn refuse_tx(argv: &[String]) -> Verdict {
        if argv.last().is_some_and(|f| f.ends_with("tx.json")) {
            Verdict::Refused("tx.chapter: must be 26".into())
        } else {
            Verdict::Accepted
        }
    }

    #[test]
    fn the_check_takes_the_file_last() {
        let h = spec();
        assert!(h.owes(Path::new("/r/out/1.md")) && !h.owes(Path::new("/r/2.md")));
        assert_eq!(h.check_command(Path::new("/r/out/1.md")).unwrap(), ["tool", "handin", "/r/out/1.md"]);
        assert_eq!(HandIn::default().check_command(Path::new("/x")), None);
    }

    #[test]
    fn a_written_file_is_checked_and_a_refusal_comes_back() {
        let mut l = HandInLedger::new(spec(), HandInText::default());
        assert_eq!(l.written(Path::new("/r/notes.md"), &mut refuse_tx), None, "not an owed file");
        assert_eq!(l.written(Path::new("/r/out/1.md"), &mut refuse_tx), None);
        let fb = l.written(Path::new("/r/out/tx.json"), &mut refuse_tx).unwrap();
        assert!(fb.starts_with("Hand-in check refused /r/out/tx.json:\ntx.chapter: must be 26"), "{fb}");
        assert!(!l.complete());
    }

    #[test]
    fn a_run_stopping_owing_a_file_is_sent_back_while_it_has_nudges() {
        let mut ok = |_: &[String]| Verdict::Accepted;
        let mut l = HandInLedger::new(spec(), HandInText::default());
        l.written(Path::new("/r/out/1.md"), &mut ok);
        let msg = l.nudge(&|_| false, &mut ok).unwrap();
        assert!(msg.contains("- /r/out/tx.json: not written yet") && !msg.contains("1.md"), "{msg}");
        assert_eq!(l.nudge(&|_| false, &mut ok), None, "no nudges left");
    }

    #[test]
    fn an_owed_file_on_disk_is_checked_at_the_end() {
        let mut ok = |_: &[String]| Verdict::Accepted;
        let mut l = HandInLedger::new(spec(), HandInText::default());
        l.written(Path::new("/r/out/1.md"), &mut ok);
        assert_eq!(l.nudge(&|_| true, &mut ok), None);
        assert!(l.complete());
    }
}
