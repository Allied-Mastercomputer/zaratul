//! A domain-free agent loop. An [`Agent`] runs turns: each turn appends the user's input to its [`Conversation`],
//! then steps (one model call through [`am_backend_proto::ModelCall`], then the tool calls it asked for) until the
//! model answers without a tool call, the step cap is reached, the turn is cancelled or a call fails.
//!
//! The host supplies everything domain-specific through ports: the tools ([`ToolHost`]), the system prompt
//! ([`PromptSource`]), context added to each turn's message ([`TurnContext`]) and the person who approves risky
//! calls ([`Approvals`]). Everything the model will see is
//! reported as a [`LoopEvent`] before the next request is built, so the host can log it. Input that arrives while a
//! turn runs goes to the [`Inbox`] and is claimed by the next step.
//!
//! A host that also runs turns another way (a program with its own loop) holds a [`TurnRunner`]; what may run is
//! decided in one place for all of them ([`Dispatch`]).
//!
//! The history always stays paired: every tool call gets a result. A call the turn never dispatched gets
//! [`ABORTED_BEFORE_DISPATCH`]; a call whose result was lost (a tool that panicked, a restored conversation that
//! ended mid-call) gets [`OUTCOME_UNKNOWN`].

mod agent;
mod compact;
mod conversation;
mod dispatch;
mod event;
mod inbox;
mod ports;
mod runner;

pub use agent::{Agent, EndReason, LoopConfig, TurnEnd};
pub use compact::{compacted_message, Compaction, COMPACTED_PREAMBLE, COMPACT_PROMPT, KEEP};
pub use conversation::Conversation;
pub use dispatch::Dispatch;
pub use event::{CompactReason, LoopEvent};
pub use inbox::Inbox;
pub use ports::{
    ApprovalRequest, Approvals, Decision, Gate, NoApprovals, NoContext, PromptSource, ToolHost, ToolInfo, ToolOutput,
    TurnContext,
};
pub use runner::{CompactOutcome, Native, TurnRunner};

/// The message a resumed turn opens with when the history does not end with the person's message or a tool result
/// (a model cannot be asked to go on from its own last answer), or when its runner needs a message to open a turn.
pub const RESUME: &str = "Continue where you left off.";

/// The result of a tool call the turn stopped before dispatching.
pub const ABORTED_BEFORE_DISPATCH: &str = "Not run: the turn stopped before this call was dispatched.";

/// The result of a tool call that was dispatched but whose result was lost.
pub const OUTCOME_UNKNOWN: &str = "Outcome unknown: the call was dispatched but its result was lost.";
