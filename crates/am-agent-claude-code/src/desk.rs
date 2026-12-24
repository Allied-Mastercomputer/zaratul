//! Where the tool server's threads leave the program's calls and wait for their answers, while the turn's own thread
//! takes them in order.

use std::sync::mpsc::{self, Sender};

use am_agent_loop::{Dispatch, ToolInfo, ToolOutput, ABORTED_BEFORE_DISPATCH};
use serde_json::Value;

use crate::server::ToolCalls;

/// One call as the program sent it.
pub(crate) struct Request {
    pub(crate) id: Option<String>,
    pub(crate) name: String,
    pub(crate) input: Value,
    pub(crate) reply: Sender<ToolOutput>,
}

/// The server's side of a turn.
pub(crate) struct Desk {
    pub(crate) dispatch: Dispatch,
    pub(crate) requests: Sender<Request>,
}

impl ToolCalls for Desk {
    fn tools(&self) -> Vec<ToolInfo> {
        self.dispatch.tools()
    }

    fn call(&self, id: Option<String>, name: &str, input: Value) -> ToolOutput {
        let (reply, answer) = mpsc::channel();
        let sent = self.requests.send(Request { id, name: name.to_string(), input, reply });
        // the turn drops what it will not answer
        sent.ok().and_then(|()| answer.recv().ok()).unwrap_or_else(|| ToolOutput::failed(ABORTED_BEFORE_DISPATCH))
    }
}
