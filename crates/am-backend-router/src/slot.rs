//! An instance in the router: the instance, its run limit and its cached health.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use am_backend_proto::{Cancel, Health, Instance};

/// How long a health reading is reused.
const HEALTH_TTL: Duration = Duration::from_secs(60);

/// How often a run waiting for a free place checks its cancel flag.
const WAIT_TICK: Duration = Duration::from_millis(50);

/// The places in use on one instance.
#[derive(Debug, Default)]
struct Places {
    used: Mutex<usize>,
    freed: Condvar,
}

/// The run limit of one instance; clones share the count.
#[derive(Debug, Clone)]
pub(crate) struct Gate {
    places: Arc<Places>,
    limit: Option<usize>,
}

/// A place taken on an instance, given back when dropped.
#[derive(Debug)]
pub(crate) struct Place {
    places: Arc<Places>,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut used = self.places.used.lock().unwrap_or_else(PoisonError::into_inner);
        *used = used.saturating_sub(1);
        self.places.freed.notify_one();
    }
}

impl Gate {
    fn free(&self, used: usize) -> bool {
        self.limit.is_none_or(|limit| used < limit)
    }

    /// Take a place, waiting while the instance is full; `None` when `cancel` is set first.
    pub(crate) fn take(&self, cancel: &Cancel) -> Option<Place> {
        let mut used = self.places.used.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if cancel.is_cancelled() {
                return None;
            }
            if self.free(*used) {
                *used += 1;
                return Some(Place { places: self.places.clone() });
            }
            used = self.places.freed.wait_timeout(used, WAIT_TICK).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    /// Take a place only if one is free now.
    pub(crate) fn try_take(&self) -> Option<Place> {
        let mut used = self.places.used.lock().unwrap_or_else(PoisonError::into_inner);
        if self.free(*used) {
            *used += 1;
            Some(Place { places: self.places.clone() })
        } else {
            None
        }
    }

    /// Runs going now.
    pub(crate) fn running(&self) -> usize {
        *self.places.used.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The limit.
    pub(crate) fn limit(&self) -> Option<usize> {
        self.limit
    }
}

/// One instance and what the router keeps about it.
pub(crate) struct Slot {
    pub(crate) instance: Arc<dyn Instance>,
    pub(crate) gate: Gate,
    health: Mutex<Option<(Instant, Health)>>,
}

impl Slot {
    pub(crate) fn new(instance: Arc<dyn Instance>, limit: Option<usize>) -> Slot {
        Slot { instance, gate: Gate { places: Arc::default(), limit }, health: Mutex::new(None) }
    }

    /// The health, read again when older than a minute.
    pub(crate) fn health(&self) -> Health {
        let mut cached = self.health.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, h)) = cached.as_ref() {
            if at.elapsed() < HEALTH_TTL {
                return h.clone();
            }
        }
        let h = self.instance.health();
        *cached = Some((Instant::now(), h.clone()));
        h
    }

    /// Forget the cached health.
    pub(crate) fn refresh(&self) {
        *self.health.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}
