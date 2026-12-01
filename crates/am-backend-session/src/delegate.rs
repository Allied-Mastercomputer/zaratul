//! Sub-tasks a session's turn hands to another alias: which aliases may delegate to which, and the result.

use std::collections::BTreeMap;

use am_backend_proto::{Alias, Policy, Report};
use serde::Deserialize;

/// Which alias may hand sub-tasks to which (`[delegation] strong = ["cheap"]`); nothing is allowed by default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct DelegationPolicy {
    allow: BTreeMap<Alias, Vec<Alias>>,
}

impl DelegationPolicy {
    /// The same also letting `from` delegate to `to`.
    #[must_use]
    pub fn allow(mut self, from: Alias, to: Alias) -> DelegationPolicy {
        self.allow.entry(from).or_default().push(to);
        self
    }

    /// Whether `from` may delegate to `to`.
    #[must_use]
    pub fn allows(&self, from: &Alias, to: &Alias) -> bool {
        self.allow.get(from).is_some_and(|tos| tos.contains(to))
    }
}

/// Whether `child` asks for nothing `parent` does not hold: its tools and grants are the parent's or fewer, and
/// every denial of the parent stays.
#[must_use]
pub fn narrower(child: &Policy, parent: &Policy) -> bool {
    child.tools.iter().all(|t| parent.tools.contains(t))
        && child.grants.iter().all(|g| parent.grants.contains(g))
        && parent.denies.iter().all(|d| child.denies.contains(d))
        && match (child.max_turns, parent.max_turns) {
            (_, None) => true,
            (Some(c), Some(p)) => c <= p,
            (None, Some(_)) => false,
        }
}

/// What a delegated sub-task left.
#[derive(Debug, Clone, PartialEq)]
pub struct Delegated {
    /// Its text, in order.
    pub text: String,
    /// Its report.
    pub report: Report,
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_backend_proto::{Deny, Grant, Tool};

    #[test]
    fn a_child_never_widens() {
        let parent = Policy {
            tools: vec![Tool::Read, Tool::Write],
            grants: vec![Grant::ReadTree("/r".into())],
            denies: vec![Deny::ReadGlob("/r/.env*".into())],
            max_turns: Some(10),
            hand_in: None,
        };
        assert!(narrower(&parent, &parent));
        let read_only = Policy { tools: vec![Tool::Read], max_turns: Some(3), ..parent.clone() };
        assert!(narrower(&read_only, &parent));
        let more = Policy { tools: vec![Tool::Bash], ..parent.clone() };
        assert!(!narrower(&more, &parent));
        let undenied = Policy { denies: vec![], ..parent.clone() };
        assert!(!narrower(&undenied, &parent));
        let uncapped = Policy { max_turns: None, ..parent.clone() };
        assert!(!narrower(&uncapped, &parent));
    }
}
