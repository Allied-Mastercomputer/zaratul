//! The types a harness and a model backend share: what a harness asks a backend to run ([`Request`]), what a run
//! may do ([`Policy`]), what it reports while it runs ([`Event`]) and when it ends ([`Report`]), what a backend can
//! enforce ([`Capabilities`]) and whether it can run at all ([`Health`]). A program or provider is reached through a
//! [`Driver`], which makes [`Instance`]s from configuration. A model reached over an API is a [`ModelCall`]. No IO.

mod cancel;
mod capabilities;
mod conversation;
mod driver;
mod env;
mod event;
mod hand_in;
mod health;
mod info;
mod model;
mod names;
mod policy;
mod report;
mod request;
mod settings;

pub use cancel::Cancel;
pub use capabilities::{Capabilities, Need};
pub use conversation::{Conversational, SelectionTransition};
pub use driver::{Driver, DriverError, Instance, ModelInfo, Settings};
pub use env::Env;
pub use event::{Event, Usage, UsageTally};
pub use hand_in::{HandIn, HandInLedger, HandInText, Verdict, HAND_IN_JS};
pub use health::{Auth, Health};
pub use info::{DriverInfo, SettingGate, SettingInfo, SettingValue};
pub use model::{
    CallEnd, CallError, Effort, Message, ModelCall, ModelRequest, Reply, Section, Stop, ToolCall, ToolSpec,
};
pub use names::{Alias, InstanceId, NameError};
pub use policy::{Deny, Grant, Policy, Tool};
pub use report::{Exit, Report, ResumeToken};
pub use request::{Request, Run};
pub use settings::SettingsReader;
