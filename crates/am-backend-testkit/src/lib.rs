//! Testing aids for model backends: [`FakeDriver`] and [`FakeInstance`] play a script of events and endings and
//! record the runs they were given; [`conformance`] holds the cases every driver must pass, run against a
//! [`Fixture`] the driver's tests provide. [`FakeModel`] plays scripted model calls, and [`check_model`] holds the
//! cases every [`am_backend_proto::ModelCall`] passes.

pub mod conformance;
mod fake;
mod model;

pub use conformance::{Behaviour, Failure, Fixture};
pub use fake::{FakeDriver, FakeFixture, FakeInstance, SeenRun, Step};
pub use model::{
    assert_model_conforms, check_model, FakeModel, FakeModelFixture, ModelBehaviour, ModelFailure, ModelFixture,
    Scripted,
};
