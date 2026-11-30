//! Why configuration was refused, why a request has no route, why a run failed.

use am_backend_proto::{Alias, DriverError, InstanceId, Need};

/// Configuration the router refuses.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    /// An instance names a driver the harness does not link.
    #[error("backends.{instance}: unknown driver {driver:?} (known: {known})")]
    UnknownDriver {
        /// The instance.
        instance: InstanceId,
        /// The driver it names.
        driver: String,
        /// The kinds the registry holds.
        known: String,
    },
    /// A route names an instance not configured.
    #[error("models.{alias}: no backend \"{instance}\" under [backends]")]
    UnknownInstance {
        /// The alias.
        alias: Alias,
        /// The instance it names.
        instance: InstanceId,
    },
    /// A route or alias map names an empty model.
    #[error("{at}: the model is empty")]
    EmptyModel {
        /// Where, as a config path.
        at: String,
    },
    /// `max_concurrent = 0`.
    #[error("backends.{0}.max_concurrent: must be at least 1")]
    ZeroConcurrency(InstanceId),
    /// The driver refused the instance's settings.
    #[error("backends.{instance}: {source}")]
    Driver {
        /// The instance.
        instance: InstanceId,
        /// The driver's reason.
        source: DriverError,
    },
}

/// Why one target could not take a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// It cannot run now (not installed, no credentials).
    Unhealthy(String),
    /// It cannot enforce these rules of the policy.
    Unmet(Vec<Need>),
}

/// A request with no target to run on.
#[derive(Debug, thiserror::Error)]
pub enum RouteError {
    /// No route for the alias.
    #[error("no route for alias {alias} (known: {known})")]
    UnknownAlias {
        /// The alias.
        alias: Alias,
        /// The aliases configured.
        known: String,
    },
    /// An instance not configured under `[backends]`.
    #[error("no backend {instance} under [backends] (known: {known})")]
    UnknownInstance {
        /// The instance.
        instance: InstanceId,
        /// The instances configured.
        known: String,
    },
    /// The pinned instance has no model for the alias.
    #[error("backends.{instance}.aliases has no model for alias {alias}")]
    UnpinnedAlias {
        /// The pinned instance.
        instance: InstanceId,
        /// The alias.
        alias: Alias,
    },
    /// Every target refused.
    #[error("alias {alias}: no backend can take the request ({})", describe(.refusals))]
    Refused {
        /// The alias.
        alias: Alias,
        /// Each target tried and why it refused.
        refusals: Vec<(InstanceId, Refusal)>,
    },
}

fn describe(refusals: &[(InstanceId, Refusal)]) -> String {
    refusals
        .iter()
        .map(|(id, r)| match r {
            Refusal::Unhealthy(why) => format!("{id}: {why}"),
            Refusal::Unmet(needs) => {
                format!("{id}: {}", needs.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// A run that could not go to its end.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The driver could not start it or its pipes failed.
    #[error("{instance}: {source}")]
    Driver {
        /// The instance.
        instance: InstanceId,
        /// The driver's error.
        source: DriverError,
    },
    /// The run's thread panicked.
    #[error("{0}: the run's thread panicked")]
    Panicked(InstanceId),
}
