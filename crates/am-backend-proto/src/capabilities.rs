//! What an instance can enforce or report, checked against a run's policy before it starts: a run whose rules the
//! instance cannot enforce is refused with the reason, never run looser.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::Policy;

/// What one instance can do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools, reason = "independent yes/no capabilities")]
pub struct Capabilities {
    /// Only the run's tools are offered.
    pub tool_allow_list: bool,
    /// Reads, writes and commands are confined to the run's grants, and its denials hold.
    pub path_guard: bool,
    /// The run stops at its turn cap.
    pub turn_cap: bool,
    /// Events arrive while the run goes, not only at its end.
    pub streaming: bool,
    /// Token usage per model call.
    pub usage: bool,
    /// The program prices its own run.
    pub cost: bool,
    /// A run can resume an earlier one.
    pub resume: bool,
    /// MCP servers can be mounted into a run.
    pub mcp: bool,
    /// A running run stops when cancelled.
    pub cancel: bool,
    /// The instance lists the models it offers.
    pub list_models: bool,
    /// A run's hand-in files are checked while it goes, a refusal reaching the model in the same run, and a run that
    /// stops owing a file is sent back (best effort: a policy with a hand-in runs on an instance without it, and the
    /// harness checks the files after the run).
    pub hand_in: bool,
}

/// A rule of a policy an instance cannot enforce.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Need {
    /// The policy limits the tools; the instance offers them all.
    Tools,
    /// The policy has path or command rules; the instance cannot enforce them.
    PathGuard,
    /// The policy caps the turns; the instance cannot.
    TurnCap,
}

impl fmt::Display for Need {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Need::Tools => "cannot limit the run to its tools",
            Need::PathGuard => "cannot enforce the run's path grants and denials",
            Need::TurnCap => "cannot cap the run's turns",
        })
    }
}

impl Capabilities {
    /// Every capability.
    #[must_use]
    pub fn all() -> Capabilities {
        Capabilities {
            tool_allow_list: true,
            path_guard: true,
            turn_cap: true,
            streaming: true,
            usage: true,
            cost: true,
            resume: true,
            mcp: true,
            cancel: true,
            list_models: true,
            hand_in: true,
        }
    }

    /// The rules of `policy` these capabilities cannot enforce (empty: the run may go here).
    #[must_use]
    pub fn unmet(&self, policy: &Policy) -> Vec<Need> {
        let mut out = Vec::new();
        if !self.tool_allow_list && !policy.offers_every_tool() {
            out.push(Need::Tools);
        }
        if !self.path_guard && policy.has_rules() {
            out.push(Need::PathGuard);
        }
        if !self.turn_cap && policy.max_turns.is_some() {
            out.push(Need::TurnCap);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Grant, Tool};

    #[test]
    fn unmet_names_each_missing_rule() {
        let policy = Policy {
            tools: vec![Tool::Read],
            grants: vec![Grant::ReadTree("/r".into())],
            denies: vec![],
            max_turns: Some(3),
            hand_in: None,
        };
        assert_eq!(Capabilities::default().unmet(&policy), [Need::Tools, Need::PathGuard, Need::TurnCap]);
        assert_eq!(Capabilities::all().unmet(&policy), Vec::<Need>::new());
        let open = Policy { tools: Tool::ALL.to_vec(), ..Policy::default() };
        assert_eq!(Capabilities::default().unmet(&open), Vec::<Need>::new());
    }
}
