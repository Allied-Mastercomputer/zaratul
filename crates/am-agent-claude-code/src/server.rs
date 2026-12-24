//! The port through which the program calls the host's tools.

use std::io;
use std::sync::Arc;

use am_agent_loop::{ToolInfo, ToolOutput};
use serde_json::Value;

/// The name the program knows the host's tool server under; it calls a tool `mcp__<server>__<tool>`.
pub const SERVER: &str = "host";

/// The tools of one running turn, as a server offers them. `call` blocks until the call has its answer, which may
/// take as long as a person takes to approve it; calls come from several threads at once.
pub trait ToolCalls: Send + Sync {
    /// The tools to list.
    fn tools(&self) -> Vec<ToolInfo>;

    /// Answer a call of `name` with `input`; `id` is the model's id of the call, when the program sends it.
    fn call(&self, id: Option<String>, name: &str, input: Value) -> ToolOutput;
}

/// Where one turn's tools are served; dropping it closes them.
pub struct Endpoint {
    /// The address of the MCP server (streamable HTTP).
    pub url: String,
    /// The bearer token its requests must carry.
    pub token: String,
    /// Closes the endpoint when dropped.
    pub guard: Box<dyn Send>,
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Endpoint").field("url", &self.url).finish_non_exhaustive()
    }
}

/// Serves tools to a program on this machine.
pub trait ToolServer: Send + Sync {
    /// Serve `calls` until the endpoint is dropped.
    ///
    /// # Errors
    /// No server can be started.
    fn open(&self, calls: Arc<dyn ToolCalls>) -> io::Result<Endpoint>;
}
