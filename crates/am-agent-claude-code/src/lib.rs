//! A session's turns run by the Claude Code program, for a person who chats on their own signed-in account. It is a
//! [`am_agent_loop::TurnRunner`] beside the API loop: the host keeps the history, the tools, the approvals and the
//! screens, and either way tells the same [`am_agent_loop::LoopEvent`]s.
//!
//! - The program gets the host's system prompt and only the host's tools, which it calls back over a local tool server
//!   ([`ToolServer`]); each call passes the same [`am_agent_loop::Dispatch`] as the loop's.
//! - One process runs one turn. Its input stays open meanwhile, so a message sent during the turn reaches the model.
//! - The host's history is the record. The program's own session is only a shortcut to go on from
//!   ([`am_agent_loop::Native`]); without it the turn carries a handoff of what the program has not seen.
//! - No key or token is read, kept or passed: the program signs in with its own login.
//! - A compaction the person asks for runs the program's own command on its session, between turns.

mod command;
mod compact;
mod desk;
mod handoff;
mod runner;
mod server;
mod turn;

pub use command::Settings;
pub use runner::ClaudeAgent;
pub use server::{Endpoint, ToolCalls, ToolServer, SERVER};

/// About the most characters of one tool result the program hands its model whole: a longer one reaches the model as
/// a short preview and a path it cannot read, so a host keeps its results under it. It is a cap of the program's own
/// that its `MAX_MCP_OUTPUT_TOKENS` variable does not raise.
pub const RESULT_LIMIT: usize = 50_000;
