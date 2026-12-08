//! Input that arrives while a turn runs.

use std::sync::{Arc, Mutex, PoisonError};

/// A handle the host pushes input to at any time; the agent's next step claims all of it as one user message.
/// Clones share the same inbox.
#[derive(Debug, Clone, Default)]
pub struct Inbox {
    waiting: Arc<Mutex<Vec<String>>>,
}

impl Inbox {
    /// Leave `text` for the next step.
    pub fn push(&self, text: impl Into<String>) {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner).push(text.into());
    }

    /// Everything waiting, oldest first, leaving the inbox empty.
    #[must_use]
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.waiting.lock().unwrap_or_else(PoisonError::into_inner))
    }
}
