//! The layers merged: runners key by key (their models alias by alias), profiles alias by alias, the routing keys one
//! by one. Every value keeps the layer that set it.

use std::collections::BTreeMap;

use am_backend_proto::{Alias, InstanceId, Settings};
use serde::Serialize;
use serde_json::Value;

use crate::section::{Dispatch, RouteRow, Section};
use crate::Problem;

/// The kind of a runner that stands for the session that called the harness.
pub(crate) const HOST: &str = "host";
/// The kind of a direct API runner.
pub(crate) const API: &str = "api";
/// The layer name of the built-in model tables.
pub(crate) const BUILT_IN: &str = "built-in";
/// The kind (and host) whose model table is built in.
const CLAUDE_CODE: &str = "claude-code";
/// The built-in model table of the `claude-code` kind and of a `claude-code` host, under any configured `models`.
const CLAUDE_CODE_MODELS: [(&str, &str); 3] = [("strong", "opus"), ("main", "sonnet"), ("cheap", "haiku")];
/// Keys a runner may not hold: a key is read from the variable `key_env` names, never written in a file.
pub(crate) const SECRET_KEYS: [&str; 6] = ["key", "api_key", "apikey", "token", "secret", "password"];

/// A value and the layer that set it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Sourced<T> {
    /// The value.
    pub value: T,
    /// The layer's name (`defaults`, `user`, `project`), or `built-in`.
    pub layer: String,
}

impl<T> Sourced<T> {
    fn new(value: T, layer: &str) -> Sourced<T> {
        Sourced { value, layer: layer.to_string() }
    }
}

/// One runner, merged over every layer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Runner {
    /// The kind.
    pub kind: Option<Sourced<String>>,
    /// Every model id it can run, when a layer lists them.
    pub offers: Option<Sourced<Vec<String>>>,
    /// The configured model of each alias.
    pub models: BTreeMap<Alias, Sourced<String>>,
    /// The most runs at once.
    pub max_concurrent: Option<Sourced<usize>>,
    /// The calling harness a `host` runner stands for.
    pub host: Option<Sourced<String>>,
    /// How a `host` runner runs a step.
    pub dispatch: Option<Sourced<Dispatch>>,
    /// The driver's settings.
    pub settings: BTreeMap<String, Sourced<Value>>,
}

impl Runner {
    /// The kind, when a layer set it.
    #[must_use]
    pub fn kind(&self) -> Option<&str> {
        self.kind.as_ref().map(|k| k.value.as_str())
    }

    /// Whether it stands for the calling session.
    #[must_use]
    pub fn is_host(&self) -> bool {
        self.kind() == Some(HOST)
    }

    /// The calling harness it stands for.
    #[must_use]
    pub fn host(&self) -> Option<&str> {
        self.host.as_ref().map(|h| h.value.as_str())
    }

    /// How it runs a handed-out step.
    #[must_use]
    pub fn dispatch(&self) -> Dispatch {
        self.dispatch.as_ref().map_or_else(Dispatch::default, |d| d.value)
    }

    /// The model of each alias: a known kind's built-in table under the configured models.
    #[must_use]
    pub fn models(&self) -> BTreeMap<Alias, Sourced<String>> {
        let built_in = self.kind() == Some(CLAUDE_CODE) || (self.is_host() && self.host() == Some(CLAUDE_CODE));
        let mut models: BTreeMap<Alias, Sourced<String>> = if built_in {
            CLAUDE_CODE_MODELS
                .iter()
                .filter_map(|(alias, model)| {
                    Some((Alias::new(*alias).ok()?, Sourced::new((*model).to_string(), BUILT_IN)))
                })
                .collect()
        } else {
            BTreeMap::new()
        };
        models.extend(self.models.clone());
        models
    }

    /// Every model id it can run: its `offers`, else the values of [`Runner::models`].
    #[must_use]
    pub fn offers(&self) -> Vec<String> {
        if let Some(offers) = &self.offers {
            return offers.value.clone();
        }
        let mut ids: Vec<String> = self.models().into_values().map(|m| m.value).collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// The driver's settings as the driver reads them.
    #[must_use]
    pub fn settings(&self) -> Settings {
        self.settings.iter().map(|(k, v)| (k.clone(), v.value.clone())).collect()
    }

    /// A text setting.
    #[must_use]
    pub fn text(&self, key: &str) -> Option<&str> {
        self.settings.get(key).and_then(|v| v.value.as_str())
    }
}

/// Every layer pushed so far, merged.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Layers {
    pub(crate) names: Vec<String>,
    pub(crate) runners: BTreeMap<InstanceId, Runner>,
    pub(crate) profiles: BTreeMap<String, BTreeMap<Alias, Sourced<RouteRow>>>,
    pub(crate) profile: Option<Sourced<String>>,
    pub(crate) hosts: BTreeMap<String, Sourced<String>>,
    pub(crate) problems: Vec<Problem>,
}

impl Layers {
    /// No layer.
    #[must_use]
    pub fn new() -> Layers {
        Layers::default()
    }

    /// The same with `section` merged on top as the layer `name`.
    #[must_use]
    pub fn with(mut self, name: &str, section: Section) -> Layers {
        self.push(name, section);
        self
    }

    /// Merge `section` on top as the layer `name` (`defaults`, `user`, `project`, `environment`).
    pub fn push(&mut self, name: &str, section: Section) {
        self.names.push(name.to_string());
        for (id, row) in section.runners {
            let runner = self.runners.entry(id.clone()).or_default();
            if let Some(kind) = row.kind {
                runner.kind = Some(Sourced::new(kind, name));
            }
            if let Some(offers) = row.offers {
                runner.offers = Some(Sourced::new(offers, name));
            }
            if let Some(n) = row.max_concurrent {
                runner.max_concurrent = Some(Sourced::new(n, name));
            }
            if let Some(host) = row.host {
                runner.host = Some(Sourced::new(host, name));
            }
            if let Some(dispatch) = row.dispatch {
                runner.dispatch = Some(Sourced::new(dispatch, name));
            }
            for (alias, model) in row.models {
                if model.is_empty() {
                    self.problems.push(Problem::EmptyModel { runner: id.clone(), alias, layer: name.to_string() });
                } else {
                    runner.models.insert(alias, Sourced::new(model, name));
                }
            }
            for (key, value) in row.settings {
                if SECRET_KEYS.contains(&key.as_str()) {
                    self.problems.push(Problem::SecretInFile { runner: id.clone(), key, layer: name.to_string() });
                } else {
                    runner.settings.insert(key, Sourced::new(value, name));
                }
            }
        }
        for (profile, routes) in section.profiles {
            let merged = self.profiles.entry(profile).or_default();
            for (alias, route) in routes {
                merged.insert(alias, Sourced::new(route, name));
            }
        }
        if let Some(profile) = section.routing.profile {
            self.profile = Some(Sourced::new(profile, name));
        }
        for (host, profile) in section.routing.hosts {
            self.hosts.insert(host, Sourced::new(profile, name));
        }
    }

    /// The layer names, lowest first.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// A runner, merged.
    #[must_use]
    pub fn runner(&self, id: &InstanceId) -> Option<&Runner> {
        self.runners.get(id)
    }

    /// Every runner, merged.
    #[must_use]
    pub fn runners(&self) -> &BTreeMap<InstanceId, Runner> {
        &self.runners
    }

    /// The routes of a profile, each with the layer that set it; `None` when no layer has the profile.
    #[must_use]
    pub fn routes(&self, profile: &str) -> Option<&BTreeMap<Alias, Sourced<RouteRow>>> {
        self.profiles.get(profile)
    }

    /// The profile of each calling harness, with the layer that set it.
    #[must_use]
    pub fn hosts(&self) -> &BTreeMap<String, Sourced<String>> {
        &self.hosts
    }

    /// The profile names.
    pub fn profiles(&self) -> impl Iterator<Item = &str> {
        self.profiles.keys().map(String::as_str)
    }
}
