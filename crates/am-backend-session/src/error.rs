//! Why a session call failed.

use am_backend_proto::Alias;
use am_backend_router::{RouteError, RunError};

use crate::SessionId;

/// A session call that could not be done.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// No open session has this id.
    #[error("no session {0}")]
    Unknown(SessionId),
    /// The session is running a turn; one turn at a time.
    #[error("session {0} is running a turn")]
    Busy(SessionId),
    /// A delegation came while the session ran no turn.
    #[error("session {0} is not running a turn: delegation belongs to a turn")]
    NotInTurn(SessionId),
    /// The delegation policy does not let the alias delegate there.
    #[error("{from} may not delegate to {to} (see [delegation])")]
    NotAllowed {
        /// The session's alias.
        from: Alias,
        /// The alias asked for.
        to: Alias,
    },
    /// A delegated policy asks for more than the session holds.
    #[error("a delegated task may not do more than its session: narrow its tools, grants or turns")]
    Widened,
    /// The transition policy refused the switch.
    #[error("{0}")]
    Rejected(String),
    /// No target could take it.
    #[error(transparent)]
    Route(#[from] RouteError),
    /// The run failed.
    #[error(transparent)]
    Run(#[from] RunError),
}
