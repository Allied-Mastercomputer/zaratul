//! What the host supplies: tools, the system prompt, per-turn context, approvals.

use am_backend_proto::{Cancel, Section, ToolCall, ToolSpec};
use serde::{Deserialize, Serialize};

/// A tool the host offers.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolInfo {
    /// What the model sees.
    pub spec: ToolSpec,
    /// It changes nothing, so calls of it may run at once.
    pub read_only: bool,
}

/// Whether a call may run, decided by the host before it is dispatched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gate {
    /// Run it.
    Run,
    /// Ask the person first; `summary` says in one line what the call will do.
    Ask {
        /// What the call will do.
        summary: String,
    },
    /// Never run it; the reason goes to the model.
    Refuse {
        /// Why.
        reason: String,
    },
}

/// What a tool call returned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    /// The text the model reads.
    pub text: String,
    /// The call failed or was refused.
    pub error: bool,
}

impl ToolOutput {
    /// A successful result.
    #[must_use]
    pub fn ok(text: impl Into<String>) -> ToolOutput {
        ToolOutput { text: text.into(), error: false }
    }

    /// A failure.
    #[must_use]
    pub fn failed(text: impl Into<String>) -> ToolOutput {
        ToolOutput { text: text.into(), error: true }
    }
}

/// The tools of an agent. Calls of read-only tools may run at once from several threads.
pub trait ToolHost: Send + Sync {
    /// The tools offered for the next step.
    fn tools(&self) -> Vec<ToolInfo>;

    /// Whether `call` may run.
    fn gate(&self, call: &ToolCall) -> Gate;

    /// Run `call`; a long call stops soon after `cancel` is set. A result for a program that runs its own loop stays
    /// under that program's limit (`am_agent_claude_code::RESULT_LIMIT` for one), or the model gets only a preview.
    fn run(&self, call: &ToolCall, cancel: &Cancel) -> ToolOutput;
}

/// The system prompt of the next step, in named sections.
pub trait PromptSource: Send + Sync {
    /// The sections, in order.
    fn sections(&self) -> Vec<Section>;
}

impl PromptSource for Vec<Section> {
    fn sections(&self) -> Vec<Section> {
        self.clone()
    }
}

/// Context the host adds to a turn, asked once as the turn starts. Its text goes before the person's input in the
/// turn's user message, so it is appended to the conversation like any message and nothing sent earlier changes:
/// the request prefix stays the same across turns and the provider's prompt cache keeps it.
pub trait TurnContext: Send + Sync {
    /// The text for this turn (`None`: nothing new to add).
    fn context(&self) -> Option<String>;
}

/// No context: every turn's message is the input alone.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoContext;

impl TurnContext for NoContext {
    fn context(&self) -> Option<String> {
        None
    }
}

/// A call waiting for approval.
#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRequest {
    /// The call.
    pub call: ToolCall,
    /// What it will do, in one line.
    pub summary: String,
}

/// The person's answer. Anything but [`Decision::Allow`] keeps the call from running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    /// Run this call.
    Allow,
    /// Do not run it.
    Reject {
        /// Why, for the model.
        reason: Option<String>,
    },
    /// The question was withdrawn (the turn was cancelled).
    Cancelled,
    /// No one can answer (no person attached).
    Unavailable,
}

/// Who approves risky calls. `ask` blocks until there is an answer or `cancel` is set.
pub trait Approvals: Send + Sync {
    /// The answer to `request`.
    fn ask(&self, request: &ApprovalRequest, cancel: &Cancel) -> Decision;
}

/// No one approves: every question is [`Decision::Unavailable`], so no risky call runs.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoApprovals;

impl Approvals for NoApprovals {
    fn ask(&self, _: &ApprovalRequest, _: &Cancel) -> Decision {
        Decision::Unavailable
    }
}
