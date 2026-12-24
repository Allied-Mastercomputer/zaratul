//! The two ports a backend implements: a [`Driver`] knows one kind of program or provider and makes [`Instance`]s
//! from configuration; an instance runs requests.

use std::io;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{Cancel, Capabilities, Conversational, DriverInfo, Env, Event, Health, InstanceId, Report, Run};

/// An instance's own settings: its configuration section without the router's keys (`driver`, `max_concurrent`).
pub type Settings = Map<String, Value>;

/// A model an instance offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// The id a route names.
    pub id: String,
    /// A name for people, when the program gives one.
    pub label: Option<String>,
}

/// Why a driver could not make an instance or start a run.
#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    /// The program is not installed; the message says how to point at it.
    #[error("{0}")]
    NotInstalled(String),
    /// A setting of the instance is wrong.
    #[error("instance {instance}: {message}")]
    Settings {
        /// The instance.
        instance: String,
        /// What is wrong, naming the key.
        message: String,
    },
    /// The request cannot be rendered for this program (the message names what).
    #[error("{0}")]
    Unsupported(String),
    /// The program could not be started.
    #[error("cannot run {program}: {source}")]
    Spawn {
        /// The program.
        program: String,
        /// The error.
        source: io::Error,
    },
    /// A helper file or folder of the run could not be written, or the program's pipes failed.
    #[error("{context}: {source}")]
    Io {
        /// What was being done.
        context: String,
        /// The error.
        source: io::Error,
    },
    /// The program broke its own protocol.
    #[error("{0}")]
    Protocol(String),
}

/// One kind of program or provider.
pub trait Driver: Send + Sync {
    /// What it is and the settings its instances take.
    fn info(&self) -> DriverInfo;

    /// The kind configuration names (`driver = "dsh"`).
    fn kind(&self) -> &'static str {
        self.info().kind
    }

    /// An instance of this kind with its `settings`.
    ///
    /// # Errors
    /// A setting is unknown or wrong. A missing program is not an error here: the instance reports it in
    /// [`Instance::health`].
    fn create(&self, id: InstanceId, settings: &Settings, env: &Env) -> Result<Arc<dyn Instance>, DriverError>;
}

/// One configured backend that runs requests. Many runs may go at once on one instance.
pub trait Instance: Send + Sync {
    /// Its id.
    fn id(&self) -> &InstanceId;

    /// The driver kind that made it.
    fn kind(&self) -> &'static str;

    /// What it can enforce and report.
    fn capabilities(&self) -> Capabilities;

    /// Whether it can run, read without running a model.
    fn health(&self) -> Health;

    /// The models it offers (empty when it cannot list them).
    ///
    /// # Errors
    /// The program failed to list them.
    fn models(&self) -> Result<Vec<ModelInfo>, DriverError> {
        Ok(Vec::new())
    }

    /// How it carries a conversation across runs; `None` when every run starts afresh.
    fn conversational(&self) -> Option<&dyn Conversational> {
        None
    }

    /// Run `run` to its end, handing each event to `on_event` as it comes. The run stops with
    /// [`crate::Exit::Cancelled`] once `cancel` is set and with [`crate::Exit::TimedOut`] past the request's timeout.
    ///
    /// # Errors
    /// The run could not start or its pipes failed. A program that ran and failed is a [`Report`].
    fn run(&self, run: &Run<'_>, cancel: &Cancel, on_event: &mut dyn FnMut(Event)) -> Result<Report, DriverError>;
}
