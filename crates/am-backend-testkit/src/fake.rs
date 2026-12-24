//! A backend that plays a script: events, pauses, a hang, an ending or a failure.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use am_backend_proto::{
    Cancel, Capabilities, Conversational, Driver, DriverError, DriverInfo, Effort, Env, Event, Exit, Health, Instance,
    InstanceId, ModelInfo, Policy, Report, ResumeToken, Run, SelectionTransition, Settings, UsageTally,
};

use crate::conformance::{Behaviour, Fixture};

/// How often a waiting fake checks its cancel flag and deadline.
const TICK: Duration = Duration::from_millis(5);

/// One step of a fake run.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Report this event.
    Emit(Event),
    /// Wait this long.
    Sleep(Duration),
    /// Wait until cancelled or timed out.
    Hang,
    /// End the run so.
    Exit(Exit),
    /// Fail to run with this message ([`DriverError::Protocol`]).
    Fail(String),
}

/// A run a fake instance was given.
#[derive(Debug, Clone, PartialEq)]
pub struct SeenRun {
    /// The request's label.
    pub label: String,
    /// The request's prompt.
    pub prompt: String,
    /// The request's alias.
    pub alias: String,
    /// The model it was routed to.
    pub model: String,
    /// The effort it was routed with.
    pub effort: Option<Effort>,
    /// The resume token it was given.
    pub resume: Option<String>,
    /// The request's policy.
    pub policy: Policy,
}

/// An instance that plays its script for every run and records each run it was given. Clones share the record.
#[derive(Debug, Clone)]
pub struct FakeInstance {
    id: InstanceId,
    capabilities: Capabilities,
    health: Health,
    models: Vec<ModelInfo>,
    script: Vec<Step>,
    conversation: Option<SelectionTransition>,
    seen: Arc<Mutex<Vec<SeenRun>>>,
}

impl FakeInstance {
    /// A healthy instance with every capability whose runs say `ok` and succeed.
    #[must_use]
    pub fn new(id: InstanceId) -> FakeInstance {
        FakeInstance {
            id,
            capabilities: Capabilities::all(),
            health: Health::installed(Some("fake".into())),
            models: Vec::new(),
            script: vec![Step::Emit(Event::Text { text: "ok".into() }), Step::Exit(Exit::Code(0))],
            conversation: None,
            seen: Arc::default(),
        }
    }

    /// The same with these capabilities.
    #[must_use]
    pub fn capabilities(mut self, capabilities: Capabilities) -> FakeInstance {
        self.capabilities = capabilities;
        self
    }

    /// The same with this health.
    #[must_use]
    pub fn health(mut self, health: Health) -> FakeInstance {
        self.health = health;
        self
    }

    /// The same offering these models.
    #[must_use]
    pub fn models(mut self, models: Vec<ModelInfo>) -> FakeInstance {
        self.models = models;
        self
    }

    /// The same playing `script`.
    #[must_use]
    pub fn script(mut self, script: Vec<Step>) -> FakeInstance {
        self.script = script;
        self
    }

    /// The same carrying conversations: each run reports the resume token `<id>-<n>`, and a model change takes
    /// `transition`.
    #[must_use]
    pub fn conversational(mut self, transition: SelectionTransition) -> FakeInstance {
        self.conversation = Some(transition);
        self
    }

    /// The runs given so far, in order.
    #[must_use]
    pub fn runs(&self) -> Vec<SeenRun> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn report(&self, run: &Run<'_>, exit: Exit, tally: &UsageTally) -> Report {
        let n = self.seen.lock().unwrap_or_else(PoisonError::into_inner).len();
        Report {
            turns: Some(tally.calls().max(1)),
            usage: tally.total(),
            model: Some(run.model.to_string()),
            resume: self.conversation.map(|_| ResumeToken(format!("{}-{n}", self.id))),
            ..Report::new(exit)
        }
    }
}

impl Instance for FakeInstance {
    fn id(&self) -> &InstanceId {
        &self.id
    }

    fn kind(&self) -> &'static str {
        "fake"
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    fn health(&self) -> Health {
        self.health.clone()
    }

    fn models(&self) -> Result<Vec<ModelInfo>, DriverError> {
        Ok(self.models.clone())
    }

    fn conversational(&self) -> Option<&dyn Conversational> {
        self.conversation.is_some().then_some(self as &dyn Conversational)
    }

    fn run(&self, run: &Run<'_>, cancel: &Cancel, on_event: &mut dyn FnMut(Event)) -> Result<Report, DriverError> {
        let request = run.request;
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).push(SeenRun {
            label: request.label.clone(),
            prompt: request.prompt.clone(),
            alias: request.alias.to_string(),
            model: run.model.to_string(),
            effort: run.effort,
            resume: request.resume.as_ref().map(|t| t.0.clone()),
            policy: request.policy.clone(),
        });
        let deadline = request.timeout.map(|t| Instant::now() + t);
        let stop = || {
            if cancel.is_cancelled() {
                Some(Exit::Cancelled)
            } else if deadline.is_some_and(|d| Instant::now() >= d) {
                Some(Exit::TimedOut)
            } else {
                None
            }
        };
        let mut tally = UsageTally::default();
        for step in &self.script {
            if let Some(exit) = stop() {
                return Ok(self.report(run, exit, &tally));
            }
            match step {
                Step::Emit(event) => {
                    tally.observe(event);
                    on_event(event.clone());
                }
                Step::Sleep(d) => {
                    let end = Instant::now() + *d;
                    while Instant::now() < end {
                        if let Some(exit) = stop() {
                            return Ok(self.report(run, exit, &tally));
                        }
                        thread::sleep(TICK);
                    }
                }
                Step::Hang => loop {
                    if let Some(exit) = stop() {
                        return Ok(self.report(run, exit, &tally));
                    }
                    thread::sleep(TICK);
                },
                Step::Exit(exit) => return Ok(self.report(run, exit.clone(), &tally)),
                Step::Fail(message) => return Err(DriverError::Protocol(message.clone())),
            }
        }
        Ok(self.report(run, Exit::Code(0), &tally))
    }
}

impl Conversational for FakeInstance {
    fn continuation_key(&self) -> String {
        format!("fake:instance:{}", self.id)
    }

    fn selection_transition(&self, _from_model: &str, _to_model: &str) -> SelectionTransition {
        self.conversation.unwrap_or(SelectionTransition::CreateWithHandoff)
    }
}

/// The driver of kind `fake`: hands out the instances registered with it, or a default one for any other id.
#[derive(Debug, Default)]
pub struct FakeDriver {
    instances: BTreeMap<InstanceId, FakeInstance>,
}

impl FakeDriver {
    /// No instance registered.
    #[must_use]
    pub fn new() -> FakeDriver {
        FakeDriver::default()
    }

    /// The same handing out `instance` for its id.
    #[must_use]
    pub fn with(mut self, instance: FakeInstance) -> FakeDriver {
        self.instances.insert(instance.id.clone(), instance);
        self
    }
}

impl Driver for FakeDriver {
    fn info(&self) -> DriverInfo {
        DriverInfo { kind: "fake", title: "Fake", about: "Plays a script.", effort: true, settings: &[] }
    }

    fn create(&self, id: InstanceId, settings: &Settings, _env: &Env) -> Result<Arc<dyn Instance>, DriverError> {
        if let Some(key) = settings.keys().next() {
            return Err(DriverError::Settings { instance: id.to_string(), message: format!("unknown key {key}") });
        }
        let instance = self.instances.get(&id).cloned().unwrap_or_else(|| FakeInstance::new(id));
        Ok(Arc::new(instance))
    }
}

/// The conformance fixture of the fake driver itself.
#[derive(Debug, Default)]
pub struct FakeFixture;

impl Fixture for FakeFixture {
    fn instance(&self, behaviour: &Behaviour) -> Arc<dyn Instance> {
        let script = match behaviour {
            Behaviour::Succeed { text } => {
                vec![Step::Emit(Event::Text { text: text.clone() }), Step::Exit(Exit::Code(0))]
            }
            Behaviour::ExitWith(code) => vec![Step::Exit(Exit::Code(*code))],
            Behaviour::Hang => vec![Step::Hang],
        };
        let id = InstanceId::new("fake").unwrap_or_else(|e| unreachable!("{e}"));
        Arc::new(FakeInstance::new(id).script(script))
    }
}
