//! A run started on its own thread.

use std::sync::mpsc::Receiver;
use std::thread::JoinHandle;

use am_backend_proto::{Cancel, Event, InstanceId, Report};

use crate::RunError;

/// A started run: its events as they come, a way to stop it, and its end.
#[derive(Debug)]
pub struct Handle {
    pub(crate) instance: InstanceId,
    pub(crate) events: Receiver<Event>,
    pub(crate) cancel: Cancel,
    pub(crate) thread: JoinHandle<Result<Report, RunError>>,
}

impl Handle {
    /// The instance running it.
    #[must_use]
    pub fn instance(&self) -> &InstanceId {
        &self.instance
    }

    /// The events; the iteration ends when the run does.
    pub fn events(&self) -> impl Iterator<Item = Event> + '_ {
        self.events.iter()
    }

    /// Ask the run to stop; it ends with [`am_backend_proto::Exit::Cancelled`].
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// A flag that stops the run, for another thread.
    #[must_use]
    pub fn canceller(&self) -> Cancel {
        self.cancel.clone()
    }

    /// Wait for the end; events not read are dropped.
    ///
    /// # Errors
    /// The driver failed or the run's thread panicked.
    pub fn wait(self) -> Result<Report, RunError> {
        let Handle { instance, events, thread, .. } = self;
        drop(events);
        thread.join().unwrap_or(Err(RunError::Panicked(instance)))
    }
}
