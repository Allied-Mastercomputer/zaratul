//! Shortening a long conversation: an older span becomes one summary message, the newest messages stay as they were.

use am_backend_proto::Message;

/// When and how far an agent compacts its conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Compaction {
    /// The model's context window in tokens.
    pub window: u64,
    /// Tokens kept free below the window: the conversation is compacted once it holds more than `window - free`.
    pub free: u64,
    /// Tokens of the newest conversation kept as they were beside the summary.
    pub keep: u64,
}

impl Compaction {
    /// For a model with a `window`-token context: 15% of it kept free (at least 16,000 tokens) and the newest
    /// [`KEEP`] tokens kept as they were.
    #[must_use]
    pub fn for_window(window: u64) -> Compaction {
        Compaction { window, free: (window * 15 / 100).max(16_000), keep: KEEP }
    }

    /// The most tokens the conversation may hold before it is compacted.
    #[must_use]
    pub fn limit(&self) -> u64 {
        self.window.saturating_sub(self.free)
    }
}

/// Tokens of the newest conversation a compaction keeps as they were, unless configured otherwise.
pub const KEEP: u64 = 15_000;

/// The instruction that ends the request for a summary.
pub const COMPACT_PROMPT: &str = r"You are performing a CONTEXT CHECKPOINT COMPACTION. Create a handoff summary for another LLM that will resume the task.

Include:
- Current progress and key decisions made
- Important context, constraints, or user preferences
- What remains to be done (clear next steps)
- Any critical data, examples, or references needed to continue

Be concise, structured, and focused on helping the next LLM seamlessly continue the work.

- Output only the checkpoint text: do not call any tool.
- If the conversation contains an earlier <compacted-summary> block, preserve facts that are still true and merge newer information into this summary instead of copying it forward.";

/// The words before the summary in the message that stands for the earlier conversation.
pub const COMPACTED_PREAMBLE: &str = r"This is an automatically generated checkpoint condensing an earlier span of the conversation to free up context. Treat the captured context as established background and build on it without restating it. Continue the task directly from the messages that follow, without acknowledging this checkpoint.";

/// The message that stands for the earlier conversation, with `summary` in it.
#[must_use]
pub fn compacted_message(summary: &str) -> Message {
    Message::user(format!("{COMPACTED_PREAMBLE}\n\n<compacted-summary>\n{}\n</compacted-summary>", summary.trim()))
}

/// Whether `message` is one [`compacted_message`] wrote.
pub(crate) fn is_summary(message: &Message) -> bool {
    matches!(message, Message::User { text } if text.starts_with(COMPACTED_PREAMBLE))
}

/// Rough tokens of `messages`, four characters a token.
pub(crate) fn estimate(messages: &[Message]) -> u64 {
    messages
        .iter()
        .map(|m| serde_json::to_string(m).map_or(0, |s| u64::try_from(s.chars().count() / 4).unwrap_or(u64::MAX)))
        .sum()
}

/// Where the kept tail starts: the earliest of the person's messages from which the rest holds at most `keep` tokens,
/// or the conversation's length when none does. A tail starts at the person's message, so it never splits a tool
/// call from its result.
pub(crate) fn tail_start(messages: &[Message], keep: u64) -> usize {
    let mut start = messages.len();
    let mut held = 0;
    for (at, message) in messages.iter().enumerate().rev() {
        held += estimate(std::slice::from_ref(message));
        if held > keep {
            break;
        }
        if matches!(message, Message::User { .. }) {
            start = at;
        }
    }
    start
}

#[cfg(test)]
mod tests {
    use am_backend_proto::{Reply, ToolCall};
    use serde_json::json;

    use super::*;

    fn round(n: usize) -> Vec<Message> {
        let call = ToolCall { id: format!("c{n}"), name: "read".into(), input: json!({}) };
        vec![
            Message::user(format!("ask {n}")),
            Message::Assistant { reply: Reply { text: String::new(), calls: vec![call] } },
            Message::ToolResult { id: format!("c{n}"), error: false, text: "x".repeat(400) },
            Message::Assistant { reply: Reply { text: "done".into(), calls: Vec::new() } },
        ]
    }

    #[test]
    fn the_tail_starts_at_the_persons_message_and_holds_at_most_keep() {
        let messages: Vec<Message> = (0..4).flat_map(round).collect();
        let one = estimate(&messages[..4]);
        assert_eq!(tail_start(&messages, one * 2), 8);
        assert_eq!(tail_start(&messages, one * 2 - 1), 12, "a round that does not fit stays out whole");
        assert_eq!(tail_start(&messages, 0), messages.len());
    }

    #[test]
    fn a_compacted_message_is_known_again() {
        assert!(is_summary(&compacted_message(" the gist ")));
        assert!(!is_summary(&Message::user("the gist")));
        let Message::User { text } = compacted_message(" the gist ") else { unreachable!() };
        assert!(text.ends_with("<compacted-summary>\nthe gist\n</compacted-summary>"));
    }

    #[test]
    fn a_window_keeps_room_free() {
        assert_eq!(Compaction::for_window(200_000).limit(), 170_000);
        assert_eq!(Compaction::for_window(64_000).limit(), 48_000);
    }
}
