//! What happens to one tool call, whoever asks for it: the host's gate, the person's approval, then the tool. Every
//! way of running a turn goes through here, so what may run is decided once.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;

use am_backend_proto::{Cancel, ToolCall};

use crate::event::LoopEvent;
use crate::ports::{ApprovalRequest, Approvals, Decision, Gate, ToolHost, ToolInfo, ToolOutput};
use crate::{ABORTED_BEFORE_DISPATCH, OUTCOME_UNKNOWN};

/// The tools of a session and the person who approves risky calls. Clones share both.
#[derive(Clone)]
pub struct Dispatch {
    tools: Arc<dyn ToolHost>,
    approvals: Arc<dyn Approvals>,
}

impl std::fmt::Debug for Dispatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dispatch").finish_non_exhaustive()
    }
}

impl Dispatch {
    /// Calls of `tools`, the risky ones approved by `approvals`.
    #[must_use]
    pub fn new(tools: Arc<dyn ToolHost>, approvals: Arc<dyn Approvals>) -> Dispatch {
        Dispatch { tools, approvals }
    }

    /// The same tools with `approvals` asked instead.
    #[must_use]
    pub fn with_approvals(self, approvals: Arc<dyn Approvals>) -> Dispatch {
        Dispatch { approvals, ..self }
    }

    /// The tools offered now.
    #[must_use]
    pub fn tools(&self) -> Vec<ToolInfo> {
        self.tools.tools()
    }

    /// Whether `call` may run, given the tools that were offered.
    ///
    /// # Errors
    /// The refusal the model reads: no such tool, refused by the host, or not approved.
    pub fn admit(
        &self,
        call: &ToolCall,
        offered: &[ToolInfo],
        cancel: &Cancel,
        sink: &mut dyn FnMut(LoopEvent),
    ) -> Result<(), ToolOutput> {
        if !offered.iter().any(|t| t.spec.name == call.name) {
            return Err(ToolOutput::failed(format!("There is no tool named {}.", call.name)));
        }
        match self.tools.gate(call) {
            Gate::Run => Ok(()),
            Gate::Refuse { reason } => Err(ToolOutput::failed(reason)),
            Gate::Ask { summary } => {
                sink(LoopEvent::ApprovalAsked { id: call.id.clone(), summary: summary.clone() });
                let decision = self.approvals.ask(&ApprovalRequest { call: call.clone(), summary }, cancel);
                sink(LoopEvent::ApprovalDecided { id: call.id.clone(), decision: decision.clone() });
                match decision {
                    Decision::Allow => Ok(()),
                    Decision::Reject { reason } => Err(ToolOutput::failed(match reason {
                        Some(r) => format!("The user rejected this call: {r}"),
                        None => "The user rejected this call.".to_string(),
                    })),
                    Decision::Cancelled => Err(ToolOutput::failed("Not run: the approval was withdrawn.")),
                    Decision::Unavailable => Err(ToolOutput::failed("Not run: no one could approve this call.")),
                }
            }
        }
    }

    /// Run an admitted `call`; a tool that panics gives [`OUTCOME_UNKNOWN`].
    #[must_use]
    pub fn run(&self, call: &ToolCall, cancel: &Cancel) -> ToolOutput {
        catch_unwind(AssertUnwindSafe(|| self.tools.run(call, cancel)))
            .unwrap_or_else(|_| ToolOutput::failed(OUTCOME_UNKNOWN))
    }

    /// Admit and run one call: what a tool server does with a request.
    pub fn answer(&self, call: &ToolCall, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> ToolOutput {
        if cancel.is_cancelled() {
            return ToolOutput::failed(ABORTED_BEFORE_DISPATCH);
        }
        if let Err(refused) = self.admit(call, &self.tools(), cancel, sink) {
            return refused;
        }
        sink(LoopEvent::ToolStarted { id: call.id.clone(), name: call.name.clone() });
        self.run(call, cancel)
    }
}
