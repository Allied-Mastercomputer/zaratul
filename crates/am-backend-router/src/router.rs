//! The router: requests planned onto configured instances (route, filters, fallback) and run on them.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::mpsc;
use std::thread;

use am_backend_proto::{
    Alias, Cancel, Capabilities, Effort, Env, Event, Exit, Health, Instance, InstanceId, Report, Request, Run,
};

use crate::config::{Config, Route, Target};
use crate::filter::{first_refusal, Enforces, Healthy, TargetFilter};
use crate::load::load;
use crate::slot::{Gate, Place, Slot};
use crate::{Handle, LoadError, Refusal, Registry, RouteError, RunError};

/// How many events a started run may hold before it waits for the harness to read them.
const EVENT_BUFFER: usize = 256;

/// A request with its instance and model chosen; nothing started yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// The request.
    pub request: Request,
    /// The instance that runs it.
    pub instance: InstanceId,
    /// The instance's model for the request's alias.
    pub model: String,
    /// The route's thinking effort.
    pub effort: Option<Effort>,
    /// Targets passed over before this one, and why.
    pub passed_over: Vec<(InstanceId, Refusal)>,
}

/// One instance as a status screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceStatus {
    /// Its id.
    pub id: InstanceId,
    /// Its driver kind.
    pub kind: &'static str,
    /// Whether it can run.
    pub health: Health,
    /// What it can enforce.
    pub capabilities: Capabilities,
    /// The aliases whose first target it is.
    pub aliases: Vec<Alias>,
    /// Runs going now.
    pub running: usize,
    /// Its `max_concurrent`.
    pub limit: Option<usize>,
}

/// Instances from configuration, each alias routed to them.
pub struct Router {
    slots: BTreeMap<InstanceId, Slot>,
    routes: BTreeMap<Alias, Route>,
    pinned: BTreeMap<InstanceId, BTreeMap<Alias, String>>,
    pin: Option<InstanceId>,
    filters: Vec<Box<dyn TargetFilter>>,
}

impl fmt::Debug for Router {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Router")
            .field("instances", &self.slots.keys().collect::<Vec<_>>())
            .field("routes", &self.routes)
            .field("pin", &self.pin)
            .finish_non_exhaustive()
    }
}

/// Run `plan` on `instance` once a place is held.
fn execute(
    instance: &dyn Instance,
    plan: &Plan,
    cancel: &Cancel,
    on_event: &mut dyn FnMut(Event),
) -> Result<Report, RunError> {
    let run = Run { request: &plan.request, instance: &plan.instance, model: &plan.model, effort: plan.effort };
    instance.run(&run, cancel, on_event).map_err(|source| RunError::Driver { instance: plan.instance.clone(), source })
}

/// Take a place on `gate` (or use `place`) and run; cancelled while waiting ends cancelled.
fn execute_in_place(
    instance: &dyn Instance,
    gate: &Gate,
    place: Option<Place>,
    plan: &Plan,
    cancel: &Cancel,
    on_event: &mut dyn FnMut(Event),
) -> Result<Report, RunError> {
    let Some(_place) = place.or_else(|| gate.take(cancel)) else {
        return Ok(Report::new(Exit::Cancelled));
    };
    execute(instance, plan, cancel, on_event)
}

impl Router {
    /// Make every configured instance with its driver and check the routes; targets must be healthy and able to
    /// enforce the request's policy.
    ///
    /// # Errors
    /// An unknown driver or instance, an empty model, `max_concurrent = 0`, or settings a driver refuses.
    pub fn new(registry: &Registry, config: Config, env: &Env) -> Result<Router, LoadError> {
        let loaded = load(registry, config, env)?;
        Ok(Router {
            slots: loaded.slots,
            routes: loaded.routes,
            pinned: loaded.pinned,
            pin: None,
            filters: vec![Box::new(Healthy), Box::new(Enforces)],
        })
    }

    /// The same also refusing targets `filter` refuses (checked after the router's own filters).
    #[must_use]
    pub fn with_filter(mut self, filter: impl TargetFilter + 'static) -> Router {
        self.filters.push(Box::new(filter));
        self
    }

    /// Send every alias to `instance`, with the models of its `aliases` table and no fallback (a harness's
    /// `--backend` flag); `None` routes by configuration again.
    ///
    /// # Errors
    /// The instance is not configured.
    pub fn pin(&mut self, instance: Option<InstanceId>) -> Result<(), RouteError> {
        if let Some(id) = &instance {
            if !self.slots.contains_key(id) {
                let known = self.slots.keys().map(InstanceId::as_str).collect::<Vec<_>>().join(", ");
                return Err(RouteError::UnknownInstance { instance: id.clone(), known });
            }
        }
        self.pin = instance;
        Ok(())
    }

    /// The instances, in id order.
    pub fn instances(&self) -> impl Iterator<Item = &InstanceId> {
        self.slots.keys()
    }

    /// Every instance's state, reading health (cached for a minute).
    #[must_use]
    pub fn status(&self) -> Vec<InstanceStatus> {
        self.slots
            .iter()
            .map(|(id, slot)| InstanceStatus {
                id: id.clone(),
                kind: slot.instance.kind(),
                health: slot.health(),
                capabilities: slot.instance.capabilities(),
                aliases: self.routes.iter().filter(|(_, r)| r.primary.backend == *id).map(|(a, _)| a.clone()).collect(),
                running: slot.gate.running(),
                limit: slot.gate.limit(),
            })
            .collect()
    }

    /// Read every instance's health again on the next look.
    pub fn refresh(&self) {
        self.slots.values().for_each(Slot::refresh);
    }

    /// The targets of `alias`, in the order they are tried.
    fn targets(&self, alias: &Alias) -> Result<Vec<Target>, RouteError> {
        if let Some(pin) = &self.pin {
            let model = self.pinned.get(pin).and_then(|m| m.get(alias)).cloned();
            return model
                .map(|model| vec![Target { backend: pin.clone(), model, effort: None }])
                .ok_or_else(|| RouteError::UnpinnedAlias { instance: pin.clone(), alias: alias.clone() });
        }
        let Some(route) = self.routes.get(alias) else {
            let known = self.routes.keys().map(Alias::as_str).collect::<Vec<_>>().join(", ");
            return Err(RouteError::UnknownAlias { alias: alias.clone(), known });
        };
        Ok(route.targets().cloned().collect())
    }

    /// Choose the instance and model for `request`: the first target of its alias no filter refuses.
    ///
    /// # Errors
    /// The alias has no route, or every target refused (each named with its reason).
    pub fn plan(&self, request: Request) -> Result<Plan, RouteError> {
        let alias = request.alias.clone();
        let mut refusals = Vec::new();
        for Target { backend: id, model, effort } in self.targets(&alias)? {
            let Some(slot) = self.slots.get(&id) else { continue };
            match first_refusal(&self.filters, slot, &request) {
                Some(refusal) => refusals.push((id, refusal)),
                None => return Ok(Plan { request, instance: id, model, effort, passed_over: refusals }),
            }
        }
        Err(RouteError::Refused { alias, refusals })
    }

    /// Plan `request` on `target` only (a session bound to it), through the same filters.
    ///
    /// # Errors
    /// The instance is not configured, or a filter refused it.
    pub fn plan_on(&self, request: Request, target: &Target) -> Result<Plan, RouteError> {
        let Some(slot) = self.slots.get(&target.backend) else {
            let known = self.slots.keys().map(InstanceId::as_str).collect::<Vec<_>>().join(", ");
            return Err(RouteError::UnknownInstance { instance: target.backend.clone(), known });
        };
        match first_refusal(&self.filters, slot, &request) {
            Some(refusal) => Err(RouteError::Refused {
                alias: request.alias.clone(),
                refusals: vec![(target.backend.clone(), refusal)],
            }),
            None => Ok(Plan {
                request,
                instance: target.backend.clone(),
                model: target.model.clone(),
                effort: target.effort,
                passed_over: Vec::new(),
            }),
        }
    }

    /// The instance `id`, when configured.
    #[must_use]
    pub fn instance(&self, id: &InstanceId) -> Option<&dyn Instance> {
        self.slots.get(id).map(|s| s.instance.as_ref())
    }

    fn slot(&self, plan: &Plan) -> &Slot {
        self.slots.get(&plan.instance).unwrap_or_else(|| unreachable!("a plan names a configured instance"))
    }

    /// Run `plan` on this thread, waiting for a free place on its instance; events go to `on_event`.
    ///
    /// # Errors
    /// The driver could not start the run or its pipes failed.
    pub fn run(&self, plan: &Plan, cancel: &Cancel, on_event: &mut dyn FnMut(Event)) -> Result<Report, RunError> {
        let slot = self.slot(plan);
        execute_in_place(slot.instance.as_ref(), &slot.gate, None, plan, cancel, on_event)
    }

    /// Start `plan` on its own thread; it waits there for a free place on its instance. Its events wait for the
    /// harness once 256 are unread; [`Handle::wait`] drops the unread ones.
    #[must_use]
    pub fn start(&self, plan: Plan) -> Handle {
        self.spawn(plan, None)
    }

    /// Start `plan` only if its instance has a free place now.
    ///
    /// # Errors
    /// The instance is full; the plan is handed back.
    pub fn try_start(&self, plan: Plan) -> Result<Handle, Box<Plan>> {
        match self.slot(&plan).gate.try_take() {
            Some(place) => Ok(self.spawn(plan, Some(place))),
            None => Err(Box::new(plan)),
        }
    }

    fn spawn(&self, plan: Plan, place: Option<Place>) -> Handle {
        let slot = self.slot(&plan);
        let instance = slot.instance.clone();
        let gate = slot.gate.clone();
        let cancel = Cancel::new();
        let (tx, rx) = mpsc::sync_channel(EVENT_BUFFER);
        let id = plan.instance.clone();
        let thread_cancel = cancel.clone();
        let thread = thread::spawn(move || {
            execute_in_place(instance.as_ref(), &gate, place, &plan, &thread_cancel, &mut |e| {
                let _ = tx.send(e);
            })
        });
        Handle { instance: id, events: rx, cancel, thread }
    }
}
