//! Several model backends at once. A [`Registry`] holds the drivers a harness links; a [`Config`] (a section the
//! harness embeds in its own file) names the instances and routes each alias to an instance and a model; the
//! [`Router`] plans a request (route, health, policy check, fallback) and runs it, each instance bounded by its
//! `max_concurrent`.

mod config;
mod error;
mod filter;
mod handle;
mod load;
mod registry;
mod router;
mod slot;

pub use config::{BackendConfig, Config, Route, Target};
pub use error::{LoadError, Refusal, RouteError, RunError};
pub use filter::{Enforces, Healthy, TargetFilter};
pub use handle::Handle;
pub use registry::Registry;
pub use router::{InstanceStatus, Plan, Router};
