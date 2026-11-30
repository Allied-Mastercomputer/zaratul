//! Whether an instance can run at all: installed, signed in, which version.

use serde::{Deserialize, Serialize};

/// Whether the instance's credentials are in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Auth {
    /// Signed in or a key is set.
    Ok,
    /// No credentials: a run would fail.
    Missing,
    /// The program cannot say without spending a call.
    Unknown,
}

/// The state of one instance, read without running a model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    /// The program is found.
    pub installed: bool,
    /// Its credentials.
    pub auth: Auth,
    /// Its version, when it says.
    pub version: Option<String>,
    /// What to do about a problem, in one line.
    pub detail: Option<String>,
}

impl Health {
    /// Installed, credentials unknown, at `version`.
    #[must_use]
    pub fn installed(version: Option<String>) -> Health {
        Health { installed: true, auth: Auth::Unknown, version, detail: None }
    }

    /// Not installed, with what to do about it.
    #[must_use]
    pub fn missing(detail: impl Into<String>) -> Health {
        Health { installed: false, auth: Auth::Unknown, version: None, detail: Some(detail.into()) }
    }

    /// Whether a run may be started here.
    #[must_use]
    pub fn usable(&self) -> bool {
        self.installed && self.auth != Auth::Missing
    }
}
