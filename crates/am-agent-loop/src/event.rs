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
    /// Something the person should know that is no part of the conversation (the program shortened its context, say).
    Notice {
        /// What happened.
        text: String,
    },
    /// A turn ended.
    TurnEnded {
        /// Its number.
        turn: u32,
        /// How.
        end: TurnEnd,
    },
}
