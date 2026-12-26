//! A way to run a session's turns. The loop ([`crate::Agent`]) is one; a program that keeps its own loop is another.
//! The host holds either and sees the same events, the same history and the same inbox.

use am_backend_proto::Cancel;
use serde::{Deserialize, Serialize};

use crate::agent::TurnEnd;
use crate::conversation::Conversation;
use crate::event::LoopEvent;
use crate::inbox::Inbox;

/// The session a program keeps of its own beside the host's history, so a later turn can go on from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Native {
    /// Which runner's program keeps it.
    pub runner: String,
    /// The program's id of the session.
    pub id: String,
    /// How many of the host's messages the program has seen.
    pub seen: usize,
    /// The [`Conversation::digest`] of those messages: another digest means the history was changed since.
    pub digest: String,
}

impl Native {
    /// Whether the program's session still holds the start of `conversation`.
    #[must_use]
    pub fn holds(&self, conversation: &Conversation) -> bool {
        self.seen <= conversation.messages.len() && conversation.digest(self.seen) == self.digest
    }
}

/// How a compaction asked for ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactOutcome {
    /// The history is now a summary and its newest messages ([`LoopEvent::Compacted`] told it).
    Compacted,
    /// There was nothing to summarize.
    Nothing,
    /// The summary failed and the history stays as it was ([`LoopEvent::CompactFailed`] told why).
    Failed,
    /// It was cancelled; the history stays as it was.
    Cancelled,
    /// This runner cannot compact.
    Unsupported,
}

/// Runs the turns of one session.
pub trait TurnRunner: Send {
    /// Run one turn on `input`. Every message is reported as [`LoopEvent::Appended`] before the model acts on it,
    /// and every tool call gets a result, however the turn ends.
    fn run_turn(&mut self, input: &str, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> TurnEnd;

    /// Run a turn again from the history as it stands, after one that failed or was stopped: nothing the person
    /// sent is sent twice and no finished tool call runs again. By default the turn opens with [`crate::RESUME`].
    fn resume(&mut self, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> TurnEnd {
        self.run_turn(crate::RESUME, cancel, sink)
    }

    /// Compact the history now, at the person's word, between turns; by default this runner cannot.
    fn compact(&mut self, _cancel: &Cancel, _sink: &mut dyn FnMut(LoopEvent)) -> CompactOutcome {
        CompactOutcome::Unsupported
    }

    /// A handle to push input to while a turn runs.
    fn inbox(&self) -> Inbox;

    /// The conversation so far.
    fn conversation(&self) -> &Conversation;

    /// Continue from `conversation`, and from the program's own session when `native` names one it can still use.
    fn restore(&mut self, conversation: Conversation, native: Option<Native>);

    /// The program's own session as it stands (`None`: this runner keeps none).
    fn native(&self) -> Option<Native> {
        None
    }
}
