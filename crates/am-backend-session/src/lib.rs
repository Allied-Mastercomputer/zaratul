//! Conversations over the router. A [`Sessions`] facade opens a session bound to an instance and a model, runs its
//! turns one at a time (resuming the program's own conversation when the instance can), switches its alias through
//! a [`TransitionPolicy`] (reuse, switch the model in place, restart and resume, start anew with a handoff of the
//! history, refuse), builds that handoff from the history the harness keeps ([`TranscriptSource`],
//! [`HandoffBuilder`]) and runs delegated sub-tasks on other aliases a [`DelegationPolicy`] allows.
//!
//! The history is the harness's: a session holds its binding, the resume token and what the next turn must carry.

mod binding;
mod delegate;
mod error;
mod handoff;
mod sessions;
mod transition;

pub use binding::{Binding, SessionId};
pub use delegate::{Delegated, DelegationPolicy};
pub use error::SessionError;
pub use handoff::{BytesOverFour, Handoff, HandoffBuilder, HistoryItem, Role, TokenEstimator, TranscriptSource};
pub use sessions::{SessionConfig, Sessions};
pub use transition::{DefaultTransitions, Destination, Transition, TransitionPolicy};
