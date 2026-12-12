//! Which profile a run uses: `--profile` or `--runner`, then the harness's profile variable, then the profile the
//! calling harness gets (`routing.hosts`), then `routing.profile`, then `default`.

use std::fmt;

use am_backend_proto::InstanceId;
use serde::Serialize;

use crate::Layers;

/// The profile a run uses when nothing names another.
pub(crate) const DEFAULT: &str = "default";

/// What the harness passes from its flags, its environment and its MCP caller.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    /// `--profile`.
    pub profile: Option<String>,
    /// `--runner`: every alias on one runner, with the runner's models.
    pub runner: Option<InstanceId>,
    /// The harness's profile variable (`<HARNESS>_PROFILE`).
    pub env_profile: Option<String>,
    /// The harness that called over MCP (its `clientInfo` name), when one did.
    pub caller: Option<String>,
}

/// The rule that picked the profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "rule", rename_all = "snake_case")]
pub enum Rule {
    /// `--profile`.
    Flag,
    /// `--runner`.
    Runner {
        /// The runner.
        runner: InstanceId,
    },
    /// The harness's profile variable.
    Environment,
    /// `routing.hosts.<caller>`.
    Host {
        /// The calling harness.
        host: String,
        /// The layer that set it.
        layer: String,
    },
    /// `routing.profile`.
    Routing {
        /// The layer that set it.
        layer: String,
    },
    /// Nothing named another.
    Default,
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Rule::Flag => f.write_str("--profile"),
            Rule::Runner { runner } => write!(f, "--runner {runner}: every alias on {runner}"),
            Rule::Environment => f.write_str("the profile variable"),
            Rule::Host { host, layer } => write!(f, "the caller is {host}: routing.hosts.{host} ({layer})"),
            Rule::Routing { layer } => write!(f, "routing.profile ({layer})"),
            Rule::Default => f.write_str("nothing named another"),
        }
    }
}

/// The profile name and the rule that picked it (`None` for `--runner`, which needs no named profile).
pub(crate) fn select(layers: &Layers, choice: &Choice) -> (Option<String>, Rule) {
    if let Some(runner) = &choice.runner {
        return (None, Rule::Runner { runner: runner.clone() });
    }
    if let Some(p) = &choice.profile {
        return (Some(p.clone()), Rule::Flag);
    }
    if let Some(p) = &choice.env_profile {
        return (Some(p.clone()), Rule::Environment);
    }
    if let Some((host, p)) = choice.caller.as_ref().and_then(|h| layers.hosts.get(h).map(|p| (h, p))) {
        return (Some(p.value.clone()), Rule::Host { host: host.clone(), layer: p.layer.clone() });
    }
    if let Some(p) = &layers.profile {
        return (Some(p.value.clone()), Rule::Routing { layer: p.layer.clone() });
    }
    (Some(DEFAULT.to_string()), Rule::Default)
}
