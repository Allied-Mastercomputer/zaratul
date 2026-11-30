//! The router: instances made from configuration, requests planned onto them and run.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::mpsc;
use std::thread;

use am_backend_proto::{Alias, Cancel, Capabilities, Env, Event, Exit, Health, InstanceId, Report, Request, Run};

use crate::config::{Config, Route};
use crate::slot::{Place, Slot};
use crate::{Handle, LoadError, Refusal, Registry, RouteError, RunError};

/// A request with its instance and model chosen; nothing started yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    /// The request.
    pub request: Request,
    /// The instance that runs it.
    pub instance: InstanceId,
    /// The instance's model for the request's alias.
    pub model: String,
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

impl Router {
    /// Make every configured instance with its driver and check the routes.
    ///
    /// # Errors
    /// An unknown driver or instance, an empty model, `max_concurrent = 0`, or settings a driver refuses.
    pub fn new(registry: &Registry, config: Config, env: &Env) -> Result<Router, LoadError> {
        let mut slots = BTreeMap::new();
        let mut pinned = BTreeMap::new();
        for (id, backend) in config.backends {
            let Some(driver) = registry.get(&backend.driver) else {
                return Err(LoadError::UnknownDriver {
                    instance: id,
                    driver: backend.driver,
                    known: registry.kinds().join(", "),
                });
            };
            if backend.max_concurrent == Some(0) {
                return Err(LoadError::ZeroConcurrency(id));
            }
            if let Some((alias, _)) = backend.aliases.iter().find(|(_, m)| m.is_empty()) {
                return Err(LoadError::EmptyModel { at: format!("backends.{id}.aliases.{alias}") });
            }
            let instance = driver
                .create(id.clone(), &backend.settings, env)
                .map_err(|source| LoadError::Driver { instance: id.clone(), source })?;
            pinned.insert(id.clone(), backend.aliases);
            slots.insert(id, Slot::new(instance, backend.max_concurrent));
        }
        for (alias, route) in &config.models {
            for (i, target) in route.targets().enumerate() {
                if !slots.contains_key(&target.backend) {
                    return Err(LoadError::UnknownInstance { alias: alias.clone(), instance: target.backend.clone() });
                }
                if target.model.is_empty() {
                    let at =
                        if i == 0 { format!("models.{alias}") } else { format!("models.{alias}.fallback.{}", i - 1) };
                    return Err(LoadError::EmptyModel { at });
                }
            }
        }
        Ok(Router { slots, routes: config.models, pinned, pin: None })
    }

    /// Send every alias to `instance`, with the models of its `aliases` table and no fallback (a harness's
    /// `--backend` flag); `None` routes by configuration again.
    ///
    /// # Errors
    /// The instance is not configured.
    pub fn pin(&mut self, instance: Option<InstanceId>) -> Result<(), RouteError> {
        if let Some(id) = &instance {
            if !self.slots.contains_key(id) {
                let alias = Alias::new("pin").unwrap_or_else(|e| unreachable!("{e}"));
                return Err(RouteError::Refused {
                    alias,
                    refusals: vec![(id.clone(), Refusal::Unhealthy("not configured under [backends]".into()))],
                });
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

    /// Choose the instance and model for `request`: the first target of its alias that is healthy and can enforce
    /// its policy.
    ///
    /// # Errors
    /// The alias has no route, or every target refused (each named with its reason).
    pub fn plan(&self, request: Request) -> Result<Plan, RouteError> {
        let alias = request.alias.clone();
        let targets: Vec<(InstanceId, String)> = if let Some(pin) = &self.pin {
            let model = self.pinned.get(pin).and_then(|m| m.get(&alias)).cloned();
            let Some(model) = model else {
                return Err(RouteError::UnpinnedAlias { instance: pin.clone(), alias });
            };
            vec![(pin.clone(), model)]
        } else {
            let Some(route) = self.routes.get(&alias) else {
                let known = self.routes.keys().map(Alias::as_str).collect::<Vec<_>>().join(", ");
                return Err(RouteError::UnknownAlias { alias, known });
            };
            route.targets().map(|t| (t.backend.clone(), t.model.clone())).collect()
        };
        let mut refusals = Vec::new();
        for (id, model) in targets {
            let Some(slot) = self.slots.get(&id) else { continue };
            let health = slot.health();
            if !health.usable() {
                let why = health.detail.unwrap_or_else(|| "not usable".to_string());
                refusals.push((id, Refusal::Unhealthy(why)));
                continue;
            }
            let unmet = slot.instance.capabilities().unmet(&request.policy);
            if !unmet.is_empty() {
                refusals.push((id, Refusal::Unmet(unmet)));
                continue;
            }
            return Ok(Plan { request, instance: id, model, passed_over: refusals });
        }
        Err(RouteError::Refused { alias, refusals })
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
        let Some(_place) = slot.gate.take(cancel) else {
            return Ok(Report::new(Exit::Cancelled));
        };
        let run = Run { request: &plan.request, instance: &plan.instance, model: &plan.model };
        slot.instance
            .run(&run, cancel, on_event)
            .map_err(|source| RunError::Driver { instance: plan.instance.clone(), source })
    }

    /// Start `plan` on its own thread; it waits there for a free place on its instance.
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
        let (tx, rx) = mpsc::channel();
        let id = plan.instance.clone();
        let thread_cancel = cancel.clone();
        let thread = thread::spawn(move || {
            let place = place.or_else(|| gate.take(&thread_cancel));
            let Some(_place) = place else {
                return Ok(Report::new(Exit::Cancelled));
            };
            let run = Run { request: &plan.request, instance: &plan.instance, model: &plan.model };
            instance
                .run(&run, &thread_cancel, &mut |e| {
                    let _ = tx.send(e);
                })
                .map_err(|source| RunError::Driver { instance: plan.instance.clone(), source })
        });
        Handle { instance: id, events: rx, cancel, thread }
    }
}
