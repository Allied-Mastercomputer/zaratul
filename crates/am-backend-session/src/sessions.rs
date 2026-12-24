//! The facade a harness talks to: open, turn, switch, delegate, close.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use am_backend_proto::{Alias, Cancel, Event, Policy, Report, Request, ResumeToken};
use am_backend_router::{Plan, Router, Target};

use crate::delegate::narrower;
use crate::{
    Binding, BytesOverFour, DefaultTransitions, Delegated, DelegationPolicy, Destination, HandoffBuilder, SessionError,
    SessionId, TokenEstimator, TranscriptSource, Transition, TransitionPolicy,
};

/// Where sessions keep their runs' folders, and how many tokens a handoff may spend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionConfig {
    /// Each turn's scratch folder is `<scratch>/<session>/turn-<n>`.
    pub scratch: PathBuf,
    /// The most tokens a handoff and the prompt together spend.
    pub handoff_tokens: usize,
}

impl SessionConfig {
    /// Folders under `scratch`, handoffs within 16 000 tokens.
    #[must_use]
    pub fn new(scratch: impl Into<PathBuf>) -> SessionConfig {
        SessionConfig { scratch: scratch.into(), handoff_tokens: 16_000 }
    }
}

/// What the next turn must carry besides its prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Nothing,
    /// A model-change notice.
    Notice(String),
    /// A handoff of the history (a new conversation).
    Handoff,
}

/// One open session.
#[derive(Debug)]
struct Session {
    binding: Binding,
    resume: Option<ResumeToken>,
    busy: bool,
    pending: Pending,
    turns: u32,
    delegations: u32,
}

/// A running turn; the session is free again when it drops.
struct TurnLease {
    session: Arc<Mutex<Session>>,
}

impl Drop for TurnLease {
    fn drop(&mut self) {
        lock(&self.session).busy = false;
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Sessions over one router.
pub struct Sessions {
    router: Arc<Router>,
    config: SessionConfig,
    transitions: Box<dyn TransitionPolicy>,
    delegation: DelegationPolicy,
    estimator: Box<dyn TokenEstimator>,
    open: Mutex<BTreeMap<SessionId, Arc<Mutex<Session>>>>,
    next: AtomicU64,
}

impl std::fmt::Debug for Sessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sessions").field("open", &self.ids()).field("config", &self.config).finish_non_exhaustive()
    }
}

impl Sessions {
    /// Sessions over `router` with the default transition policy, no delegation and four bytes a token.
    #[must_use]
    pub fn new(router: Arc<Router>, config: SessionConfig) -> Sessions {
        Sessions {
            router,
            config,
            transitions: Box::new(DefaultTransitions),
            delegation: DelegationPolicy::default(),
            estimator: Box::new(BytesOverFour),
            open: Mutex::new(BTreeMap::new()),
            next: AtomicU64::new(1),
        }
    }

    /// The same deciding switches with `policy`.
    #[must_use]
    pub fn with_transitions(mut self, policy: impl TransitionPolicy + 'static) -> Sessions {
        self.transitions = Box::new(policy);
        self
    }

    /// The same allowing the delegations of `policy`.
    #[must_use]
    pub fn with_delegation(mut self, policy: DelegationPolicy) -> Sessions {
        self.delegation = policy;
        self
    }

    /// The same counting tokens with `estimator`.
    #[must_use]
    pub fn with_estimator(mut self, estimator: impl TokenEstimator + 'static) -> Sessions {
        self.estimator = Box::new(estimator);
        self
    }

    /// The open sessions.
    #[must_use]
    pub fn ids(&self) -> Vec<SessionId> {
        lock(&self.open).keys().cloned().collect()
    }

    fn get(&self, id: &SessionId) -> Result<Arc<Mutex<Session>>, SessionError> {
        lock(&self.open).get(id).cloned().ok_or_else(|| SessionError::Unknown(id.clone()))
    }

    /// A request used only to plan where `alias` would go.
    fn probe(&self, alias: Alias, cwd: PathBuf, policy: Policy) -> Request {
        let mut r = Request::new(String::new(), alias, cwd, self.config.scratch.clone());
        r.policy = policy;
        r
    }

    /// Where `plan` would take a session now bound to `current`.
    fn destination(&self, plan: &Plan, current: Option<&Binding>) -> Destination {
        let instance = self.router.instance(&plan.instance);
        let conversation = instance.and_then(|i| i.conversational());
        let selection = conversation.and_then(|c| {
            current.filter(|b| b.instance == plan.instance).map(|b| c.selection_transition(&b.model, &plan.model))
        });
        Destination {
            instance: plan.instance.clone(),
            kind: instance.map_or("", |i| i.kind()),
            continuation: conversation.map(am_backend_proto::Conversational::continuation_key),
            model: plan.model.clone(),
            selection,
        }
    }

    /// Open a session on where `alias` routes now, its turns starting in `cwd` under `policy`.
    ///
    /// # Errors
    /// No target of the alias can take the policy.
    pub fn open(&self, alias: Alias, cwd: PathBuf, policy: Policy) -> Result<SessionId, SessionError> {
        let plan = self.router.plan(self.probe(alias.clone(), cwd.clone(), policy.clone()))?;
        let to = self.destination(&plan, None);
        let binding = Binding {
            alias,
            instance: to.instance,
            kind: to.kind,
            continuation: to.continuation,
            model: to.model,
            effort: plan.effort,
            cwd,
            policy,
        };
        let id = SessionId(format!("s{}", self.next.fetch_add(1, Ordering::Relaxed)));
        let session =
            Session { binding, resume: None, busy: false, pending: Pending::Nothing, turns: 0, delegations: 0 };
        lock(&self.open).insert(id.clone(), Arc::new(Mutex::new(session)));
        Ok(id)
    }

    /// The session's binding.
    ///
    /// # Errors
    /// No such session.
    pub fn binding(&self, id: &SessionId) -> Result<Binding, SessionError> {
        let session = self.get(id)?;
        let binding = lock(&session).binding.clone();
        Ok(binding)
    }

    /// Run one turn of `prompt`. `history` holds the items before this prompt: a turn that cannot resume the
    /// program's conversation (a new conversation after a switch, or an instance that starts every run afresh)
    /// carries a handoff of them.
    ///
    /// # Errors
    /// No such session, it is running a turn, its instance refused, or the run failed.
    pub fn turn(
        &self,
        id: &SessionId,
        prompt: &str,
        history: &dyn TranscriptSource,
        cancel: &Cancel,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<Report, SessionError> {
        let session = self.get(id)?;
        let (binding, resume, pending, turns) = {
            let mut s = lock(&session);
            if s.busy {
                return Err(SessionError::Busy(id.clone()));
            }
            s.busy = true;
            let pending = std::mem::replace(&mut s.pending, Pending::Nothing);
            (s.binding.clone(), s.resume.clone(), pending, s.turns)
        };
        let lease = TurnLease { session };
        let continues = binding.continuation.is_some() && resume.is_some() && pending != Pending::Handoff;
        let mut text = String::new();
        if turns > 0 && !continues {
            let budget = self.config.handoff_tokens.saturating_sub(self.estimator.tokens(prompt));
            if let Some(h) = HandoffBuilder::new(self.estimator.as_ref(), budget).build(&history.items()) {
                text.push_str(&h.text);
                text.push_str("\n\n");
            }
        } else if let Pending::Notice(notice) = &pending {
            text.push_str(notice);
            text.push_str("\n\n");
        }
        text.push_str(prompt);
        let n = turns + 1;
        let scratch = self.config.scratch.join(id.as_str()).join(format!("turn-{n}"));
        let mut request = Request::new(text, binding.alias.clone(), binding.cwd.clone(), scratch);
        request.policy = binding.policy.clone();
        request.label = format!("{id}.turn.{n}");
        request.resumable = binding.continuation.is_some();
        if continues {
            request.resume.clone_from(&resume);
        }
        let target = Target { backend: binding.instance.clone(), model: binding.model.clone(), effort: binding.effort };
        let outcome = self
            .router
            .plan_on(request, &target)
            .map_err(SessionError::from)
            .and_then(|plan| self.router.run(&plan, cancel, on_event).map_err(SessionError::from));
        let mut s = lock(&lease.session);
        match &outcome {
            Ok(report) => {
                if report.resume.is_some() {
                    s.resume.clone_from(&report.resume);
                }
                s.turns = n;
            }
            Err(_) => s.pending = pending,
        }
        drop(s);
        outcome
    }

    /// Move the session to where `alias` routes now, as the transition policy decides.
    ///
    /// # Errors
    /// No such session, it is running a turn, no target can take its policy, or the policy refused.
    pub fn switch(&self, id: &SessionId, alias: Alias) -> Result<Transition, SessionError> {
        let session = self.get(id)?;
        let mut s = lock(&session);
        if s.busy {
            return Err(SessionError::Busy(id.clone()));
        }
        let plan = self.router.plan(self.probe(alias.clone(), s.binding.cwd.clone(), s.binding.policy.clone()))?;
        let to = self.destination(&plan, Some(&s.binding));
        let transition = self.transitions.decide(&s.binding, s.resume.is_some(), &to);
        let notice = format!(
            "[Model changed: the turns above were answered by {}/{}; the session continues with {}/{}]",
            s.binding.instance, s.binding.model, to.instance, to.model
        );
        match &transition {
            Transition::Reuse => s.binding.alias = alias,
            Transition::SwitchModelInPlace | Transition::RestartAndResume => {
                s.binding.alias = alias;
                s.binding.model = to.model;
                if s.turns > 0 {
                    s.pending = Pending::Notice(notice);
                }
            }
            Transition::NewWithHandoff => {
                let cwd = s.binding.cwd.clone();
                let policy = s.binding.policy.clone();
                s.binding = Binding {
                    alias,
                    instance: to.instance,
                    kind: to.kind,
                    continuation: to.continuation,
                    model: to.model,
                    effort: plan.effort,
                    cwd,
                    policy,
                };
                s.resume = None;
                if s.turns > 0 {
                    s.pending = Pending::Handoff;
                }
            }
            Transition::Reject(why) => return Err(SessionError::Rejected(why.clone())),
        }
        s.binding.effort = plan.effort;
        Ok(transition)
    }

    /// Run `prompt` as a sub-task of the session's running turn on `alias`, with `policy` (the session's when
    /// `None`, never wider); the sub-task's text and report come back.
    ///
    /// # Errors
    /// No such session, it runs no turn, the delegation is not allowed or widens the policy, no target can take it,
    /// or the run failed.
    pub fn delegate(
        &self,
        id: &SessionId,
        alias: Alias,
        prompt: &str,
        policy: Option<Policy>,
        cancel: &Cancel,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<Delegated, SessionError> {
        let session = self.get(id)?;
        let (from, parent_policy, cwd, n) = {
            let mut s = lock(&session);
            if !s.busy {
                return Err(SessionError::NotInTurn(id.clone()));
            }
            s.delegations += 1;
            (s.binding.alias.clone(), s.binding.policy.clone(), s.binding.cwd.clone(), s.delegations)
        };
        if !self.delegation.allows(&from, &alias) {
            return Err(SessionError::NotAllowed { from, to: alias });
        }
        let policy = policy.unwrap_or_else(|| parent_policy.clone());
        if !narrower(&policy, &parent_policy) {
            return Err(SessionError::Widened);
        }
        let scratch = self.config.scratch.join(id.as_str()).join(format!("delegate-{n}"));
        let mut request = Request::new(prompt, alias, cwd, scratch);
        request.policy = policy;
        request.label = format!("{id}.delegate.{n}");
        let plan = self.router.plan(request)?;
        let mut text = String::new();
        let report = self.router.run(&plan, cancel, &mut |e| {
            if let Event::Text { text: t } = &e {
                text.push_str(t);
            }
            on_event(e);
        })?;
        Ok(Delegated { text, report })
    }

    /// Close the session.
    ///
    /// # Errors
    /// No such session, or it is running a turn.
    pub fn close(&self, id: &SessionId) -> Result<(), SessionError> {
        let mut open = lock(&self.open);
        let busy = open.get(id).map(|s| lock(s).busy).ok_or_else(|| SessionError::Unknown(id.clone()))?;
        if busy {
            return Err(SessionError::Busy(id.clone()));
        }
        open.remove(id);
        Ok(())
    }
}
