//! The section as one layer writes it: runners, profiles and the routing keys. Every key is optional, so a layer may
//! set a single one and leave the rest to the layers below.

use std::collections::BTreeMap;

use am_backend_proto::{Alias, Effort, InstanceId, Settings};
use serde::{Deserialize, Serialize};

/// The section of one layer.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Section {
    /// The runners by id.
    #[serde(default)]
    pub runners: BTreeMap<InstanceId, RunnerRow>,
    /// The profiles by name, each alias's route.
    #[serde(default)]
    pub profiles: BTreeMap<String, BTreeMap<Alias, RouteRow>>,
    /// Which profile runs.
    #[serde(default)]
    pub routing: RoutingRow,
}

/// One runner as one layer writes it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct RunnerRow {
    /// A driver kind the harness registers (`claude-code`, `dsh`, `acp`, `api`), or `host`.
    #[serde(default)]
    pub kind: Option<String>,
    /// Every model id the runner can run; the values of `models` when absent.
    #[serde(default)]
    pub offers: Option<Vec<String>>,
    /// The model each alias uses on this runner unless its route names one.
    #[serde(default)]
    pub models: BTreeMap<Alias, String>,
    /// The most runs at once on this runner; unbounded when absent.
    #[serde(default)]
    pub max_concurrent: Option<usize>,
    /// The calling harness a `host` runner stands for (`claude-code`).
    #[serde(default)]
    pub host: Option<String>,
    /// How a `host` runner runs a step.
    #[serde(default)]
    pub dispatch: Option<Dispatch>,
    /// The driver's own settings (every other key), checked by the driver when the router makes the instance.
    #[serde(flatten)]
    pub settings: Settings,
}

/// How the calling session runs a step handed out to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Dispatch {
    /// In a new subagent on the alias's model, with a clean context.
    #[default]
    Subagent,
    /// The calling session writes the step itself, on its own model.
    Inline,
}

impl Dispatch {
    /// The word a configuration file uses.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Dispatch::Subagent => "subagent",
            Dispatch::Inline => "inline",
        }
    }
}

/// Where one alias goes in a profile: a runner id, or a table.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged, expecting = "a runner id, or a table { runner, model, effort, fallback }")]
pub enum RouteRow {
    /// The runner, with the model it uses for the alias.
    Runner(InstanceId),
    /// The runner, an optional model and the fallbacks.
    Table(RouteTable),
}

/// The table form of a route.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteTable {
    /// The runner tried first.
    pub runner: InstanceId,
    /// The model there; the runner's model for the alias when absent.
    #[serde(default)]
    pub model: Option<String>,
    /// The thinking effort there; the model's default when absent.
    #[serde(default)]
    pub effort: Option<Effort>,
    /// Tried in order when an earlier target is down or cannot enforce the request's policy.
    #[serde(default)]
    pub fallback: Vec<TargetRow>,
}

/// A fallback: a runner id, or a table.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged, expecting = "a runner id, or a table { runner, model, effort }")]
pub enum TargetRow {
    /// The runner, with the model it uses for the alias.
    Runner(InstanceId),
    /// The runner and a model.
    Table(TargetTable),
}

/// The table form of a fallback.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetTable {
    /// The runner.
    pub runner: InstanceId,
    /// The model there; the runner's model for the alias when absent.
    #[serde(default)]
    pub model: Option<String>,
    /// The thinking effort there; the model's default when absent.
    #[serde(default)]
    pub effort: Option<Effort>,
}

impl TargetTable {
    /// The runner with its own model and the model's default effort.
    #[must_use]
    pub fn on(runner: InstanceId) -> TargetTable {
        TargetTable { runner, model: None, effort: None }
    }
}

impl RouteRow {
    /// Every target in the order tried, each as the route names it.
    #[must_use]
    pub fn targets(&self) -> Vec<TargetTable> {
        match self {
            RouteRow::Runner(id) => vec![TargetTable::on(id.clone())],
            RouteRow::Table(t) => {
                std::iter::once(TargetTable { runner: t.runner.clone(), model: t.model.clone(), effort: t.effort })
                    .chain(t.fallback.iter().map(|f| match f {
                        TargetRow::Runner(id) => TargetTable::on(id.clone()),
                        TargetRow::Table(t) => t.clone(),
                    }))
                    .collect()
            }
        }
    }
}

/// The routing keys.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingRow {
    /// The profile a run uses when no flag, variable or caller picks one.
    #[serde(default)]
    pub profile: Option<String>,
    /// The profile each calling harness gets (`claude-code = "plugin"`).
    #[serde(default)]
    pub hosts: BTreeMap<String, String>,
}
