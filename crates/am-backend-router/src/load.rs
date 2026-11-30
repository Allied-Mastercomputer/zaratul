//! Making the instances of a configuration and checking its routes.

use std::collections::BTreeMap;

use am_backend_proto::{Alias, Env, InstanceId};

use crate::config::{Config, Route};
use crate::slot::Slot;
use crate::{LoadError, Registry};

/// A configuration made real: the instances, their pinned alias models, the routes.
pub(crate) struct Loaded {
    pub(crate) slots: BTreeMap<InstanceId, Slot>,
    pub(crate) pinned: BTreeMap<InstanceId, BTreeMap<Alias, String>>,
    pub(crate) routes: BTreeMap<Alias, Route>,
}

/// Make every configured instance with its driver and check the routes.
pub(crate) fn load(registry: &Registry, config: Config, env: &Env) -> Result<Loaded, LoadError> {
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
                let at = if i == 0 { format!("models.{alias}") } else { format!("models.{alias}.fallback.{}", i - 1) };
                return Err(LoadError::EmptyModel { at });
            }
        }
    }
    Ok(Loaded { slots, pinned, routes: config.models })
}
