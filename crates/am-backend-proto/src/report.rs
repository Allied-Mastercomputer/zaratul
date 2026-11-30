//! How a run ended.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Usage;

/// How the program or provider of a run finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Exit {
    /// It ended with this exit code (0: success).
    Code(i32),
    /// A signal killed it.
    Signal(i32),
    /// It ran past the request's timeout and was stopped.
    TimedOut,
    /// The harness cancelled it.
    Cancelled,
    /// It stopped without an exit code or report (a dropped connection, a broken stream); the reason.
    Crashed(String),
}

impl Exit {
    /// Whether the program exited 0.
    #[must_use]
    pub fn success(&self) -> bool {
        *self == Exit::Code(0)
    }
}

/// What a later run passes to continue this one (a session id, a thread id); opaque to the harness.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ResumeToken(pub String);

/// The end of a run: the normalised fields every driver fills, and the program's own record as it gave it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// How it ended.
    pub exit: Exit,
    /// The program ran but reported a failure (its message); `None` when it reported none.
    pub error: Option<String>,
    /// Model turns taken, when the program counts them.
    pub turns: Option<u32>,
    /// Tokens of every call.
    pub usage: Usage,
    /// The price, when the program prices its own run.
    pub cost_usd: Option<f64>,
    /// The model that answered.
    pub model: Option<String>,
    /// How to resume the run, when the instance can.
    pub resume: Option<ResumeToken>,
    /// The program's stderr.
    pub stderr: String,
    /// The program's own final record, verbatim, for the harness's logs.
    pub raw: Option<Value>,
}

impl Report {
    /// Whether the run succeeded: exit 0 and no failure reported.
    #[must_use]
    pub fn succeeded(&self) -> bool {
        self.exit.success() && self.error.is_none()
    }

    /// A report of `exit` with nothing else known.
    #[must_use]
    pub fn new(exit: Exit) -> Report {
        Report {
            exit,
            error: None,
            turns: None,
            usage: Usage::default(),
            cost_usd: None,
            model: None,
            resume: None,
            stderr: String::new(),
            raw: None,
        }
    }
}
