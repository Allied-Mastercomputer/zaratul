//! What a turn reports while it runs.

use am_backend_proto::{CallError, Event, Message, Stop, Usage};
use serde::{Deserialize, Serialize};

use crate::agent::TurnEnd;
use crate::ports::Decision;

/// One thing a turn did, in order. [`LoopEvent::Appended`] carries every message the model will see, before the
/// next request is built.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LoopEvent {
    /// A turn began.
    TurnStarted {
        /// Its number in this agent, from 1.
        turn: u32,
    },
    /// A message joined the conversation.
    Appended {
        /// The message.
        message: Message,
    },
    /// Input waiting in the inbox was claimed (it follows as one appended user message).
    InboxClaimed {
        /// How many pieces.
        count: usize,
    },
    /// A model call began.
    StepStarted {
        /// Its number in the turn, from 1.
        step: u32,
    },
    /// What the model streamed: text, thinking, tool calls, retries.
    Model {
        /// The event.
        event: Event,
    },
    /// A model call ended.
    StepEnded {
        /// Its number in the turn.
        step: u32,
        /// Why it stopped.
        stop: Stop,
        /// Its token counts.
        usage: Usage,
        /// The model that answered.
        model: String,
        /// The provider that served it, when a gateway names it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
    },
    /// A model call failed.
    StepFailed {
        /// Its number in the turn.
        step: u32,
        /// Why.
        error: CallError,
    },
    /// A tool call needs the person's approval.
    ApprovalAsked {
        /// The call's id.
        id: String,
        /// What it will do.
        summary: String,
    },
    /// The person answered.
    ApprovalDecided {
        /// The call's id.
        id: String,
        /// The answer.
        decision: Decision,
    },
    /// A tool call was dispatched.
    ToolStarted {
        /// The call's id.
        id: String,
        /// The tool.
        name: String,
    },
    /// A tool call has its result (also for calls that were refused or never dispatched).
    ToolEnded {
        /// The call's id.
        id: String,
        /// The tool.
        name: String,
        /// The call failed or was refused.
        error: bool,
    },
    /// Something the person should know that is no part of the conversation.
    Notice {
        /// What happened.
        text: String,
    },
    /// A compaction began: the model is asked for the summary.
    Compacting {
        /// Whether the person asked for it or the context ran full.
        reason: CompactReason,
    },
    /// A compaction failed and the conversation stays as it was.
    CompactFailed {
        /// Whether the person asked for it or the context ran full.
        reason: CompactReason,
        /// Why, in one line for the person.
        error: String,
    },
    /// The earlier conversation was shortened to fit the model's context; told in its place among the turn's events.
    Compacted {
        /// Whether the person asked for it or the context ran full.
        reason: CompactReason,
        /// The tokens the context held before, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<u64>,
        /// The summary that stands for the earlier conversation, when the runner hands it over.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        /// How many of the newest messages stayed as they were after the summary, when the history itself was
        /// rewritten; `None` when the runner shortened only its own copy and the history is unchanged.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kept: Option<usize>,
        /// The tokens the summary cost.
        #[serde(default)]
        usage: Usage,
    },
    /// A turn ended.
    TurnEnded {
        /// Its number.
        turn: u32,
        /// How.
        end: TurnEnd,
    },
}

/// Why a conversation was compacted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactReason {
    /// The person asked for it.
    Manual,
    /// The context ran full.
    Auto,
}

impl LoopEvent {
    /// One line telling a compaction, for a client that shows it as a notice.
    #[must_use]
    pub fn compacted_line(before: Option<u64>) -> String {
        let held = before.map_or_else(String::new, |n| format!(" (it held {n} tokens)"));
        format!("The earlier conversation was shortened to fit the model's context{held}.")
    }
}
