//! The drivers a harness links, by kind.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use am_backend_proto::{Driver, DriverInfo};

/// Drivers by kind; a driver registered again under the same kind replaces the earlier one.
#[derive(Clone, Default)]
pub struct Registry {
    drivers: BTreeMap<&'static str, Arc<dyn Driver>>,
}

impl fmt::Debug for Registry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.drivers.keys()).finish()
    }
}

impl Registry {
    /// No driver.
    #[must_use]
    pub fn new() -> Registry {
        Registry::default()
    }

    /// The same with `driver` under its kind.
    #[must_use]
    pub fn with(mut self, driver: impl Driver + 'static) -> Registry {
        self.drivers.insert(driver.kind(), Arc::new(driver));
        self
    }

    /// The driver of `kind`.
    #[must_use]
    pub fn get(&self, kind: &str) -> Option<&Arc<dyn Driver>> {
        self.drivers.get(kind)
    }

    /// What each driver is, in the order of the kinds.
    #[must_use]
    pub fn infos(&self) -> Vec<DriverInfo> {
        self.drivers.values().map(|d| d.info()).collect()
    }

    /// The kinds, in order.
    #[must_use]
    pub fn kinds(&self) -> Vec<&'static str> {
        self.drivers.keys().copied().collect()
    }
}
