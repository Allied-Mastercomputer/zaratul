//! Testing aids for model backends: [`FakeDriver`] and [`FakeInstance`] play a script of events and endings and
//! record the runs they were given; [`conformance`] holds the cases every driver must pass, run against a
//! [`Fixture`] the driver's tests provide.

pub mod conformance;
mod fake;

pub use conformance::{Behaviour, Failure, Fixture};
pub use fake::{FakeDriver, FakeFixture, FakeInstance, SeenRun, Step};
