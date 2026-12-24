//! The router's own section (instances under `backends`, alias routes under `models`) read as a layer of the routing
//! section, with one hint per old table for the harness to print.

use std::collections::{BTreeMap, BTreeSet};

use am_backend_proto::InstanceId;
use am_backend_router::Config;

use crate::section::{RouteRow, RouteTable, RunnerRow, Section, TargetRow, TargetTable};
use crate::select::DEFAULT;

/// `old` as a routing layer, and a hint per old table. A route's model that its instance's `aliases` do not hold
/// is added to that runner's `offers`, so every route that loaded before still loads.
#[must_use]
pub fn from_router_config(old: &Config) -> (Section, Vec<String>) {
    let mut section = Section::default();
    let mut hints = Vec::new();
    let mut routed: BTreeMap<&InstanceId, BTreeSet<String>> = BTreeMap::new();
    for route in old.models.values() {
        for t in route.targets() {
            routed.entry(&t.backend).or_default().insert(t.model.clone());
        }
    }
    for (id, b) in &old.backends {
        let mut offers: BTreeSet<String> = b.aliases.values().cloned().collect();
        let before = offers.len();
        offers.extend(routed.get(id).into_iter().flatten().cloned());
        let row = RunnerRow {
            kind: Some(b.driver.clone()),
            offers: (offers.len() > before).then(|| offers.into_iter().collect()),
            models: b.aliases.clone(),
            max_concurrent: b.max_concurrent,
            host: None,
            dispatch: None,
            settings: b.settings.clone(),
        };
        section.runners.insert(id.clone(), row);
        hints.push(format!("[backends.{id}] is read as [runners.{id}]: driver -> kind, aliases -> models"));
    }
    if !old.models.is_empty() {
        let default = section.profiles.entry(DEFAULT.to_string()).or_default();
        for (alias, route) in &old.models {
            let fallback = route
                .fallback
                .iter()
                .map(|t| {
                    TargetRow::Table(TargetTable {
                        runner: t.backend.clone(),
                        model: Some(t.model.clone()),
                        effort: t.effort,
                    })
                })
                .collect();
            let table = RouteTable {
                runner: route.primary.backend.clone(),
                model: Some(route.primary.model.clone()),
                effort: route.primary.effort,
                fallback,
            };
            default.insert(alias.clone(), RouteRow::Table(table));
        }
        hints.push("[models.<alias>] is read as [profiles.default.<alias>]: backend -> runner".to_string());
    }
    (section, hints)
}
