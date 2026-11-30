//! What an instance that can carry a conversation across runs tells a session layer: which runs continue each
//! other, and what a model change costs. An instance without it starts every run afresh.

use serde::{Deserialize, Serialize};

/// What changing the model of a conversation on the same instance takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SelectionTransition {
    /// The next run takes the new model and resumes the conversation.
    ApplyNextTurn,
    /// The conversation restarts on the new model and resumes from its token.
    RestartSession,
    /// The conversation cannot carry over; a new one starts with a handoff of the history.
    CreateWithHandoff,
    /// The change is refused (the reason).
    Reject,
}

/// An instance's conversation behaviour.
pub trait Conversational: Send + Sync {
    /// Runs whose resume tokens continue each other share this key; a different key means a new conversation.
    fn continuation_key(&self) -> String;

    /// What moving a conversation from `from_model` to `to_model` takes.
    fn selection_transition(&self, from_model: &str, to_model: &str) -> SelectionTransition;
}
