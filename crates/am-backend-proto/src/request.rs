//! What a harness asks a backend to run.

use std::path::PathBuf;
use std::time::Duration;

use crate::{Alias, Effort, InstanceId, Policy, ResumeToken};

/// One unit of work, as the harness asks for it: which instance runs it is the router's choice.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    /// The prompt the model gets.
    pub prompt: String,
    /// The model choice; configuration routes it.
    pub alias: Alias,
    /// What the run may do.
    pub policy: Policy,
    /// The folder the run starts in.
    pub cwd: PathBuf,
    /// Folders the run works in besides `cwd`.
    pub dirs: Vec<PathBuf>,
    /// The run's own folder for helper files, chosen by the harness and created by the driver.
    pub scratch: PathBuf,
    /// Stop the run after this long.
    pub timeout: Option<Duration>,
    /// Continue an earlier run of the same instance.
    pub resume: Option<ResumeToken>,
    /// The harness will continue this run later (a turn of a multi-turn session): the backend keeps what a resume
    /// needs. A run that is neither resumed nor resumable leaves nothing behind for a resume.
    pub resumable: bool,
    /// The harness's id for the run (`021.write.1`), carried into logs.
    pub label: String,
}

impl Request {
    /// A request with no rules, no extra folders, no timeout, no resume and nothing kept for one.
    #[must_use]
    pub fn new(prompt: impl Into<String>, alias: Alias, cwd: PathBuf, scratch: PathBuf) -> Request {
        Request {
            prompt: prompt.into(),
            alias,
            policy: Policy::default(),
            cwd,
            dirs: Vec::new(),
            scratch,
            timeout: None,
            resume: None,
            resumable: false,
            label: String::new(),
        }
    }
}

/// A request routed to an instance: what the instance runs.
#[derive(Debug, Clone, Copy)]
pub struct Run<'a> {
    /// The request.
    pub request: &'a Request,
    /// The instance that runs it.
    pub instance: &'a InstanceId,
    /// The instance's model for the request's alias.
    pub model: &'a str,
    /// The thinking effort of the route (`None`: the model's default). A driver whose [`crate::DriverInfo::effort`] is
    /// false ignores it.
    pub effort: Option<Effort>,
}
