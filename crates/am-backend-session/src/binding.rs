//! What a session is bound to.

use std::fmt;
use std::path::PathBuf;

use am_backend_proto::{Alias, Effort, InstanceId, Policy};

/// A session's id, unique within its [`crate::Sessions`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(pub(crate) String);

impl SessionId {
    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The instance, model and rules a session's turns run with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// The alias the session was opened or switched to.
    pub alias: Alias,
    /// The instance its turns run on.
    pub instance: InstanceId,
    /// That instance's driver kind.
    pub kind: &'static str,
    /// The instance's continuation key; `None` when every run there starts afresh.
    pub continuation: Option<String>,
    /// The model.
    pub model: String,
    /// The thinking effort of its turns.
    pub effort: Option<Effort>,
    /// The folder turns start in.
    pub cwd: PathBuf,
    /// What every turn may do.
    pub policy: Policy,
}
