//! A compaction the person asks for between turns: the program's session is resumed with its own commands on, and the
//! one message it gets is the command that compacts. A turn's run keeps the commands off, so no text of the person's
//! runs one.

use std::time::{Duration, Instant};

use am_agent_loop::{CompactOutcome, CompactReason, LoopEvent};
use am_backend_process::{Duplex, Received};
use am_backend_proto::{Cancel, Usage};
use am_driver_claude_code::lines::{read, Ended, Line};
use uuid::Uuid;

use crate::turn::user_line;

/// The program's command that compacts its session.
pub(crate) const COMPACT: &str = "/compact";

const TICK: Duration = Duration::from_millis(20);

/// How long the program has to stop once asked, and to exit once its input is closed.
const GRACE: Duration = Duration::from_secs(10);

/// How a compaction run went.
pub(crate) struct Compaction {
    pub(crate) outcome: CompactOutcome,
    /// The program's session, when it named one.
    pub(crate) session: Option<String>,
    /// The session to resume does not exist.
    pub(crate) session_lost: bool,
}

/// Ask `program` to compact, and tell how it went: [`LoopEvent::Compacted`] or [`LoopEvent::CompactFailed`].
pub(crate) fn compact(mut program: Box<dyn Duplex>, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> Compaction {
    let reason = CompactReason::Manual;
    let (mut session, mut compacted, mut ended): (Option<String>, bool, Option<Ended>) = (None, false, None);
    let failed = program.send(&user_line(&Uuid::new_v4().to_string(), COMPACT)).err().map(|e| e.to_string());
    let mut stop_by = None;
    while failed.is_none() && ended.is_none() {
        if stop_by.is_none() && cancel.is_cancelled() {
            program.interrupt();
            stop_by = Some(Instant::now() + GRACE);
        }
        match program.receive(TICK) {
            Received::Line(raw) => {
                for line in read(&raw) {
                    match line {
                        Line::Session { id } => session = Some(id),
                        Line::Compacted { before, .. } => {
                            compacted = true;
                            let usage = Usage::default();
                            sink(LoopEvent::Compacted { reason, before, summary: None, kept: None, usage });
                        }
                        Line::Ended(e) => ended = Some(e),
                        _ => {}
                    }
                }
            }
            Received::Nothing => {}
            Received::Closed => break,
        }
        if stop_by.is_some_and(|by| Instant::now() >= by) {
            program.kill();
            break;
        }
    }
    let stderr = finish(program.as_mut());
    let session_lost = !compacted && ended.as_ref().is_some_and(Ended::session_lost);
    let outcome = if compacted {
        CompactOutcome::Compacted
    } else if cancel.is_cancelled() {
        CompactOutcome::Cancelled
    } else {
        let error = match (failed, ended) {
            _ if session_lost => "the program's session no longer exists; the next turn starts a new one".to_string(),
            (Some(message), _) => message,
            (None, Some(e)) if !e.text.trim().is_empty() => e.text,
            (None, Some(_)) => "the program did not compact its session".to_string(),
            (None, None) => {
                let why: String = stderr.trim().chars().take(300).collect();
                format!("the program ended without a result: {why}")
            }
        };
        sink(LoopEvent::CompactFailed { reason, error });
        CompactOutcome::Failed
    };
    Compaction { outcome, session, session_lost }
}

/// Let the program exit, or stop it; its stderr.
fn finish(program: &mut dyn Duplex) -> String {
    program.close_input();
    let by = Instant::now() + GRACE;
    while program.receive(TICK) != Received::Closed {
        if Instant::now() >= by {
            program.kill();
            break;
        }
    }
    program.finish().map_or_default(|(_, stderr)| stderr)
}
