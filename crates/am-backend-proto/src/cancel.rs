//! A flag a harness sets to stop a run; the driver checks it while the run goes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Shared between the harness and a running run; clones see the same flag. A child (`Cancel::child`) is also
/// cancelled by its parent, while cancelling the child leaves the parent as it is: a driver stops one run on its own
/// without stopping the harness's other work.
#[derive(Debug, Clone, Default)]
pub struct Cancel {
    own: Arc<AtomicBool>,
    parent: Option<Arc<AtomicBool>>,
}

impl Cancel {
    /// Not cancelled.
    #[must_use]
    pub fn new() -> Cancel {
        Cancel::default()
    }

    /// A flag cancelled when this one is, or by its own `cancel`.
    #[must_use]
    pub fn child(&self) -> Cancel {
        Cancel { own: Arc::new(AtomicBool::new(self.is_cancelled())), parent: Some(Arc::clone(&self.own)) }
    }

    /// Ask the run to stop.
    pub fn cancel(&self) {
        self.own.store(true, Ordering::SeqCst);
    }

    /// Whether the run was asked to stop.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.own.load(Ordering::SeqCst) || self.parent.as_ref().is_some_and(|p| p.load(Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::Cancel;

    #[test]
    fn a_child_follows_its_parent_but_not_the_other_way() {
        let parent = Cancel::new();
        let child = parent.child();
        child.cancel();
        assert!(child.is_cancelled());
        assert!(!parent.is_cancelled(), "a child's cancel stays its own");
        let other = parent.child();
        parent.cancel();
        assert!(other.is_cancelled(), "the parent's cancel reaches its children");
    }
}
