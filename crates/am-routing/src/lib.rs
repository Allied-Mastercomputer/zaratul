//! The routing section every host harness embeds: **runners** (where a model step runs: another harness's CLI, a
//! direct API key, or the session that called the harness), the **models each runner offers** and uses per alias, and
//! **profiles** (each alias's runner, model and fallbacks). The harness reads its files and environment, pushes each
//! layer onto [`Layers`], fills a [`Choice`] from its flags and MCP caller, and passes its step table to [`resolve`]:
//! one profile is picked, checked whole, and comes back as a [`Resolved`] route table (with an
//! [`am_backend_router::Config`] for the router) or as [`Refused`] with every problem. Both carry an [`Explain`]
//! view: where each alias runs, on which model, and why.

mod error;
mod explain;
mod layers;
mod legacy;
mod resolve;
mod resolved;
mod section;
mod select;

pub use error::{Problem, Refused};
pub use explain::{Explain, Row};
pub use layers::{Layers, Runner, Sourced};
pub use legacy::from_router_config;
pub use resolve::{resolve, Consumer, Step};
pub use resolved::{AliasRoute, Place, Resolution, Resolved};
pub use section::{Dispatch, RouteRow, RouteTable, RoutingRow, RunnerRow, Section, TargetRow, TargetTable};
pub use select::{Choice, Rule};
