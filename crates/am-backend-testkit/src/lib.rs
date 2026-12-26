//! Testing aids for model backends: [`FakeDriver`] and [`FakeInstance`] play a script of events and endings and
//! record the runs they were given; [`conformance`] holds the cases every driver must pass, run against a
//! [`Fixture`] the driver's tests provide. [`FakeModel`] plays scripted model calls, and [`check_model`] holds the
//! cases every [`am_backend_proto::ModelCall`] passes; [`check_runner`] holds those of every way of running a
//! session's turns. [`ModelServer`] is a scripted model server for tests of a whole chat path over HTTP.

pub mod conformance;
mod described;
mod fake;
mod model;
mod runner;
mod server;

pub use conformance::{Behaviour, Failure, Fixture};
pub use described::assert_settings_described;
pub use fake::{FakeDriver, FakeFixture, FakeInstance, SeenRun, Step};
pub use model::{
    assert_model_conforms, check_model, FakeModel, FakeModelFixture, ModelBehaviour, ModelFailure, ModelFixture,
    Scripted,
};
pub use runner::{assert_runner_conforms, check_runner, Always, Library, RunnerCase, RunnerFixture};
pub use server::{Answer, ModelServer};
