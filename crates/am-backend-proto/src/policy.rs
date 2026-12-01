//! What a run may do. Everything not granted is denied, and a denial wins over any grant.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::HandIn;

/// A tool a run may use. Each driver maps these onto its program's own tools; a harness never names those.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Tool {
    Read,
    Write,
    Edit,
    Grep,
    Glob,
    Bash,
    WebSearch,
    WebFetch,
}

impl Tool {
    /// Every tool, in a stable order.
    pub const ALL: [Tool; 8] =
        [Tool::Read, Tool::Write, Tool::Edit, Tool::Grep, Tool::Glob, Tool::Bash, Tool::WebSearch, Tool::WebFetch];

    /// The tool's name (`Read`, `WebFetch`).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Tool::Read => "Read",
            Tool::Write => "Write",
            Tool::Edit => "Edit",
            Tool::Grep => "Grep",
            Tool::Glob => "Glob",
            Tool::Bash => "Bash",
            Tool::WebSearch => "WebSearch",
            Tool::WebFetch => "WebFetch",
        }
    }

    /// The tool of `name`, as [`Tool::name`] writes it.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|t| t.name() == name)
    }
}

/// One permission a run holds. Paths are absolute and resolved by the harness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Grant {
    /// Read anything under the folder.
    ReadTree(PathBuf),
    /// Write (create or edit) exactly this file.
    EditFile(PathBuf),
    /// Write anything under the folder.
    EditTree(PathBuf),
    /// Run a shell command starting with these words; one command, nothing chained.
    Command(String),
    /// Use this tool without a path rule (the web tools).
    Use(Tool),
}

/// One thing a run may never do, whatever its grants say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Deny {
    /// Read anything under the folder.
    ReadTree(PathBuf),
    /// Read paths matching the pattern (absolute, `*` as the only wildcard: `/repo/.env*`).
    ReadGlob(String),
}

/// What one run may do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    /// The tools offered to the model; none offered when empty.
    pub tools: Vec<Tool>,
    /// The permissions, in order.
    pub grants: Vec<Grant>,
    /// The denials, which win over every grant.
    pub denies: Vec<Deny>,
    /// The most model turns the run may take.
    pub max_turns: Option<u32>,
    /// The files the run owes and their check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_in: Option<HandIn>,
}

impl Policy {
    /// Whether the policy holds path or command rules a backend must enforce.
    #[must_use]
    pub fn has_rules(&self) -> bool {
        !self.grants.is_empty() || !self.denies.is_empty()
    }

    /// Whether every tool is offered, so no allow-list is needed.
    #[must_use]
    pub fn offers_every_tool(&self) -> bool {
        Tool::ALL.iter().all(|t| self.tools.contains(t))
    }

    /// The commands the run may start (the prefixes of [`Grant::Command`]).
    pub fn commands(&self) -> impl Iterator<Item = &str> {
        self.grants.iter().filter_map(|g| match g {
            Grant::Command(c) => Some(c.as_str()),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_round_trip() {
        for t in Tool::ALL {
            assert_eq!(Tool::from_name(t.name()), Some(t));
        }
        assert_eq!(Tool::from_name("read"), None);
    }

    #[test]
    fn rules_and_commands() {
        let mut p = Policy::default();
        assert!(!p.has_rules());
        p.grants.push(Grant::Command("tool check".into()));
        p.grants.push(Grant::ReadTree("/r".into()));
        assert!(p.has_rules());
        assert_eq!(p.commands().collect::<Vec<_>>(), ["tool check"]);
        p.tools = Tool::ALL.to_vec();
        assert!(p.offers_every_tool());
    }
}
