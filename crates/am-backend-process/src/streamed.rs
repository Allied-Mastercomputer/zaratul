//! A run that is one program: start it, turn its stdout into events, end with a report.

use std::time::Duration;

use am_backend_proto::{Cancel, DriverError, Event, Exit, Report, UsageTally};

use crate::{Cmd, ProcessRunner};

/// Turns one program's stdout lines into events and, once it ended, a report.
pub trait StreamParser {
    /// The events of one stdout line (none, one or several).
    fn line(&mut self, raw: &str, out: &mut dyn FnMut(Event));

    /// The report once the program ended with `exit`; `usage` holds the usage events seen. [`run_streamed`] fills
    /// `stderr`, and `usage` when the parser leaves it at zero.
    fn finish(&mut self, exit: Exit, usage: &UsageTally) -> Report;
}

/// Run `cmd`, handing its events to `on_event`; the report as `parser` makes it.
///
/// # Errors
/// The program could not be started or its pipes failed.
pub fn run_streamed(
    runner: &dyn ProcessRunner,
    cmd: &Cmd,
    timeout: Option<Duration>,
    cancel: &Cancel,
    parser: &mut dyn StreamParser,
    on_event: &mut dyn FnMut(Event),
) -> Result<Report, DriverError> {
    let mut tally = UsageTally::default();
    let program = cmd.program.to_string_lossy().into_owned();
    let done = runner
        .stream(cmd, timeout, cancel, &mut |line| {
            parser.line(line, &mut |e| {
                tally.observe(&e);
                on_event(e);
            });
        })
        .map_err(|source| DriverError::Spawn { program, source })?;
    let mut report = parser.finish(done.exit, &tally);
    if report.usage.total() == 0 {
        report.usage = tally.total();
    }
    report.stderr = done.stderr;
    Ok(report)
}
