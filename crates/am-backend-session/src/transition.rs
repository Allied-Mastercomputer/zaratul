//! What moving a session to another target takes, decided by a policy object the facade asks.

use am_backend_proto::{InstanceId, SelectionTransition};

use crate::Binding;

/// Where a switch would take a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    /// The instance.
    pub instance: InstanceId,
    /// Its driver kind.
    pub kind: &'static str,
    /// Its continuation key; `None` when every run there starts afresh.
    pub continuation: Option<String>,
    /// The model.
    pub model: String,
    /// What the instance says a model change takes, when it is the session's own instance.
    pub selection: Option<SelectionTransition>,
}

/// What a switch does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transition {
    /// Nothing changes but the alias.
    Reuse,
    /// The next turn takes the new model and resumes the conversation; the history gets a model-change notice.
    SwitchModelInPlace,
    /// The conversation restarts on the new model from its resume token; the history gets a notice.
    RestartAndResume,
    /// A new conversation starts; the next turn carries a handoff of the history.
    NewWithHandoff,
    /// The switch is refused (the reason).
    Reject(String),
}

/// Decides what a switch takes.
pub trait TransitionPolicy: Send + Sync {
    /// The transition from `current` (with a resume token or not) to `to`.
    fn decide(&self, current: &Binding, has_resume: bool, to: &Destination) -> Transition;
}

/// The decision table: another conversation (no key, another key or kind) starts anew with a handoff; the same
/// model reuses; a model change does what the instance says, a restart needing a resume token.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultTransitions;

impl TransitionPolicy for DefaultTransitions {
    fn decide(&self, current: &Binding, has_resume: bool, to: &Destination) -> Transition {
        let same_conversation =
            current.kind == to.kind && current.continuation.is_some() && current.continuation == to.continuation;
        if !same_conversation {
            return Transition::NewWithHandoff;
        }
        if current.model == to.model {
            return Transition::Reuse;
        }
        match to.selection {
            Some(SelectionTransition::ApplyNextTurn) => Transition::SwitchModelInPlace,
            Some(SelectionTransition::RestartSession) if has_resume => Transition::RestartAndResume,
            Some(SelectionTransition::RestartSession | SelectionTransition::CreateWithHandoff) | None => {
                Transition::NewWithHandoff
            }
            Some(SelectionTransition::Reject) => Transition::Reject(format!(
                "{} cannot change model from {} to {}",
                to.instance, current.model, to.model
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_backend_proto::{Alias, Policy};

    fn binding(instance: &str, key: Option<&str>, model: &str) -> Binding {
        Binding {
            alias: Alias::new("a").unwrap(),
            instance: InstanceId::new(instance).unwrap(),
            kind: "k",
            continuation: key.map(str::to_string),
            model: model.into(),
            effort: None,
            cwd: "/".into(),
            policy: Policy::default(),
        }
    }

    fn to(instance: &str, key: Option<&str>, model: &str, selection: Option<SelectionTransition>) -> Destination {
        Destination {
            instance: InstanceId::new(instance).unwrap(),
            kind: "k",
            continuation: key.map(str::to_string),
            model: model.into(),
            selection,
        }
    }

    #[test]
    fn the_table() {
        let p = DefaultTransitions;
        let here = binding("c", Some("k:c"), "opus");
        let apply = Some(SelectionTransition::ApplyNextTurn);
        let restart = Some(SelectionTransition::RestartSession);
        assert_eq!(p.decide(&here, true, &to("c", Some("k:c"), "opus", apply)), Transition::Reuse);
        assert_eq!(p.decide(&here, true, &to("c", Some("k:c"), "haiku", apply)), Transition::SwitchModelInPlace);
        assert_eq!(p.decide(&here, true, &to("c", Some("k:c"), "haiku", restart)), Transition::RestartAndResume);
        assert_eq!(p.decide(&here, false, &to("c", Some("k:c"), "haiku", restart)), Transition::NewWithHandoff);
        assert_eq!(p.decide(&here, true, &to("d", Some("k:d"), "opus", apply)), Transition::NewWithHandoff);
        assert_eq!(p.decide(&here, true, &to("d", None, "x", None)), Transition::NewWithHandoff);
        let fresh = binding("d", None, "x");
        assert_eq!(p.decide(&fresh, false, &to("d", None, "x", None)), Transition::NewWithHandoff);
        let reject = Some(SelectionTransition::Reject);
        assert!(matches!(p.decide(&here, true, &to("c", Some("k:c"), "haiku", reject)), Transition::Reject(_)));
    }
}
