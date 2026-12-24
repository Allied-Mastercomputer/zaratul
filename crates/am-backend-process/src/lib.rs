//! What every subprocess driver shares: [`Cmd`] and the [`ProcessRunner`] port ([`SystemRunner`] spawns,
//! [`FakeRunner`] answers from a script), finding the program ([`find_executable`]), the child's environment
//! ([`child_env`]), the run's scratch folder ([`fresh_folder`]), and [`run_streamed`], which starts a command
//! and turns its stdout into events and a report with the driver's [`StreamParser`].

mod duplex;
mod fake;
mod find;
mod runner;
mod streamed;

pub use duplex::{Duplex, DuplexRunner, FakeDuplexRunner, Received, Reply, Responder, INPUT_CLOSED, INTERRUPTED};
pub use fake::{FakeProgram, FakeRunner};
pub use find::{child_env, find_executable, fresh_folder, version};
pub use runner::{Cmd, Output, ProcessRunner, Streamed, SystemRunner};
pub use streamed::{run_streamed, StreamParser};
