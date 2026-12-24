//! A profile resolved: each alias's targets with their runner, where they run and the model, and the router's
//! configuration for the targets a driver runs.

use std::collections::BTreeMap;

use am_backend_proto::{Alias, Effort, InstanceId};
use am_backend_router::{BackendConfig, Config, Route, Target};
use serde::Serialize;

use crate::section::Dispatch;
use crate::{Explain, Rule, Runner};

/// Where a target runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "place", rename_all = "snake_case")]
pub enum Place {
    /// On a router instance, through its driver.
    Driver,
    /// Handed out to the session that called the harness.
    Host {
        /// How that session runs it.
        dispatch: Dispatch,
    },
    /// The in-app chat's model client.
    Chat,
}

/// One target of an alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Resolution {
    /// The runner.
    pub runner: InstanceId,
    /// Its kind.
    pub kind: String,
    /// Where it runs.
    pub place: Place,
    /// The model (`None` for an inline host target: the calling session's own model).
    pub model: Option<String>,
    /// Where the model came from.
    pub model_from: String,
    /// The thinking effort the route asks for (`None`: the model's default, or a runner that takes none).
    pub effort: Option<Effort>,
}

/// An alias's route: the targets in the order tried.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AliasRoute {
    /// The targets.
    pub targets: Vec<Resolution>,
    /// Where the route came from (`profiles.default.main (user)`, `--runner claude`).
    pub from: String,
}

impl AliasRoute {
    /// The first target.
    #[must_use]
    pub fn primary(&self) -> Option<&Resolution> {
        self.targets.first()
    }
}

/// A profile that passed every check.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub(crate) profile: String,
    pub(crate) rule: Rule,
    pub(crate) routes: BTreeMap<Alias, AliasRoute>,
    pub(crate) runners: BTreeMap<InstanceId, Runner>,
    pub(crate) kinds: Vec<String>,
    pub(crate) explain: Explain,
}

impl Resolved {
    /// The profile's name (`every alias on <runner>` for `--runner`).
    #[must_use]
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// The rule that picked it.
    #[must_use]
    pub fn rule(&self) -> &Rule {
        &self.rule
    }

    /// The route of `alias`, when routed.
    #[must_use]
    pub fn route(&self, alias: &Alias) -> Option<&AliasRoute> {
        self.routes.get(alias)
    }

    /// Every routed alias.
    #[must_use]
    pub fn routes(&self) -> &BTreeMap<Alias, AliasRoute> {
        &self.routes
    }

    /// A runner, merged over the layers (the chat reads its API settings here).
    #[must_use]
    pub fn runner(&self, id: &InstanceId) -> Option<&Runner> {
        self.runners.get(id)
    }

    /// Where each alias runs, on which model, and why.
    #[must_use]
    pub fn explain(&self) -> &Explain {
        &self.explain
    }

    /// The router's configuration: every runner whose kind has a driver here becomes an instance (its alias models
    /// as the instance's `aliases`, for `Router::pin`), and every alias whose targets all run on a driver
    /// becomes a route.
    #[must_use]
    pub fn router_config(&self) -> Config {
        let backends = self
            .runners
            .iter()
            .filter_map(|(id, r)| {
                let kind = r.kind().filter(|k| self.kinds.iter().any(|known| known == k))?;
                let backend = BackendConfig {
                    driver: kind.to_string(),
                    max_concurrent: r.max_concurrent.as_ref().map(|n| n.value),
                    aliases: r.models().into_iter().map(|(a, m)| (a, m.value)).collect(),
                    settings: r.settings(),
                };
                Some((id.clone(), backend))
            })
            .collect();
        let models = self
            .routes
            .iter()
            .filter_map(|(alias, route)| {
                let mut targets = route.targets.iter().map(|t| match (t.place, &t.model) {
                    (Place::Driver, Some(model)) => {
                        Some(Target { backend: t.runner.clone(), model: model.clone(), effort: t.effort })
                    }
                    _ => None,
                });
                let primary = targets.next()??;
                let fallback = targets.collect::<Option<Vec<Target>>>()?;
                Some((alias.clone(), Route { primary, fallback }))
            })
            .collect();
        Config { backends, models }
    }
}
