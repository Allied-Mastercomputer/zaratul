//! The checks a target passes before a request may go to it, as a chain: each filter may refuse with its reason.
//! A harness adds its own with [`crate::Router::with_filter`]; the router's own code does not change.

use am_backend_proto::{Instance, Request};

use crate::slot::Slot;
use crate::Refusal;

/// One check on a target for a request.
pub trait TargetFilter: Send + Sync {
    /// Why `instance` (whose current health is `health`) cannot take `request`, or `None` when it can.
    fn refuse(&self, instance: &dyn Instance, health: &am_backend_proto::Health, request: &Request) -> Option<Refusal>;
}

/// Refuses an instance that cannot run now.
#[derive(Debug, Clone, Copy, Default)]
pub struct Healthy;

impl TargetFilter for Healthy {
    fn refuse(&self, _: &dyn Instance, health: &am_backend_proto::Health, _: &Request) -> Option<Refusal> {
        (!health.usable()).then(|| Refusal::Unhealthy(health.detail.clone().unwrap_or_else(|| "not usable".into())))
    }
}

/// Refuses an instance that cannot enforce the request's policy.
#[derive(Debug, Clone, Copy, Default)]
pub struct Enforces;

impl TargetFilter for Enforces {
    fn refuse(&self, instance: &dyn Instance, _: &am_backend_proto::Health, request: &Request) -> Option<Refusal> {
        let unmet = instance.capabilities().unmet(&request.policy);
        (!unmet.is_empty()).then_some(Refusal::Unmet(unmet))
    }
}

/// The first refusal of `filters` for `slot`, reading its health once.
pub(crate) fn first_refusal(filters: &[Box<dyn TargetFilter>], slot: &Slot, request: &Request) -> Option<Refusal> {
    let health = slot.health();
    filters.iter().find_map(|f| f.refuse(slot.instance.as_ref(), &health, request))
}
