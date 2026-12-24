//! The configuration section a harness embeds: instances under `backends`, alias routes under `models`.
//!
//! ```toml
//! [backends.claude]
//! driver = "claude-code"
//! max_concurrent = 2
//! aliases = { strong = "opus", cheap = "haiku" }
//!
//! [backends.dsh-deepseek]
//! driver = "dsh"
//! profile = "headless"
//!
//! [models]
//! strong = { backend = "claude", model = "opus" }
//! cheap = { backend = "dsh-deepseek", model = "deepseek-official/deepseek-flash", fallback = [{ backend = "claude", model = "haiku" }] }
//! ```

use std::collections::BTreeMap;

use am_backend_proto::{Alias, Effort, InstanceId, Settings};
use serde::Deserialize;

/// The whole section.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The instances by id.
    #[serde(default)]
    pub backends: BTreeMap<InstanceId, BackendConfig>,
    /// The route of each alias.
    #[serde(default)]
    pub models: BTreeMap<Alias, Route>,
}

/// One instance: its driver, the router's keys, and the driver's own settings (every other key).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BackendConfig {
    /// The driver kind (`claude-code`, `dsh`, `acp`).
    pub driver: String,
    /// The most runs at once on this instance; unbounded when absent.
    #[serde(default)]
    pub max_concurrent: Option<usize>,
    /// This instance's model for each alias, used when every alias is pinned to it ([`crate::Router::pin`]).
    #[serde(default)]
    pub aliases: BTreeMap<Alias, String>,
    /// The driver's settings.
    #[serde(flatten)]
    pub settings: Settings,
}

/// An instance, its model and the thinking effort.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    /// The instance.
    pub backend: InstanceId,
    /// The instance's model id.
    pub model: String,
    /// The thinking effort; the model's default when absent.
    #[serde(default)]
    pub effort: Option<Effort>,
}

/// Where an alias goes: the first target, then each fallback in order.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Route {
    /// The instance tried first.
    #[serde(flatten)]
    pub primary: Target,
    /// Tried in order when an earlier target is down or cannot enforce the request's policy.
    #[serde(default)]
    pub fallback: Vec<Target>,
}

impl Route {
    /// The targets in the order they are tried.
    pub fn targets(&self) -> impl Iterator<Item = &Target> {
        std::iter::once(&self.primary).chain(&self.fallback)
    }
}
