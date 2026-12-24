//! The cases every driver passes. A driver's tests implement [`Fixture`] (an instance made to behave as asked, for
//! example over a fake program) and call [`check`] or [`assert_conforms`].

use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use am_backend_proto::{Alias, Cancel, Event, Exit, Instance, Report, Request, Run};

/// How long a case waits for a run that should stop before calling it stuck.
const PATIENCE: Duration = Duration::from_secs(10);

/// How an instance must behave for one case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Behaviour {
    /// Say `text` and succeed.
    Succeed {
        /// The text the run says.
        text: String,
    },
    /// End with this exit code and no other output.
    ExitWith(i32),
    /// Never end on its own.
    Hang,
}

/// What a driver's tests provide: instances that behave as asked.
pub trait Fixture {
    /// An instance whose runs behave as `behaviour` says.
    fn instance(&self, behaviour: &Behaviour) -> Arc<dyn Instance>;

    /// The model routed to (`fake` unless the driver needs a real name).
    fn model(&self) -> String {
        "fake".to_string()
    }

    /// The request the cases start from.
    fn request(&self) -> Request {
        let dir = std::env::temp_dir();
        let alias = Alias::new("conformance").unwrap_or_else(|e| unreachable!("{e}"));
        Request::new("conformance", alias, dir.clone(), dir.join("am-backend-conformance"))
    }
}

/// A case that failed and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The case.
    pub case: &'static str,
    /// What went wrong.
    pub detail: String,
}

type Outcome = (Vec<Event>, Report);

/// Why a case got no outcome: the run failed to start or never ended.
#[derive(Debug)]
struct NoOutcome(String);

fn run_with(
    fixture: &dyn Fixture,
    behaviour: &Behaviour,
    request: Request,
    cancel: Cancel,
) -> Result<Outcome, NoOutcome> {
    let instance = fixture.instance(behaviour);
    let model = fixture.model();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let id = instance.id().clone();
        let run = Run { request: &request, instance: &id, model: &model, effort: None };
        let mut events = Vec::new();
        let result = instance.run(&run, &cancel, &mut |e| events.push(e)).map(|report| (events, report));
        let _ = tx.send(result.map_err(|e| NoOutcome(e.to_string())));
    });
    rx.recv_timeout(PATIENCE).map_err(|_| NoOutcome(format!("the run did not end within {PATIENCE:?}")))?
}

fn expect(
    case: &'static str,
    outcome: Result<Outcome, NoOutcome>,
    test: impl FnOnce(&Outcome) -> Option<String>,
) -> Option<Failure> {
    match outcome {
        Err(NoOutcome(detail)) => Some(Failure { case, detail }),
        Ok(o) => test(&o).map(|detail| Failure { case, detail }),
    }
}

/// Every case, run against `fixture`; the failures, none when the driver conforms.
#[must_use]
pub fn check(fixture: &dyn Fixture) -> Vec<Failure> {
    let base = fixture.request();
    let mut out = Vec::new();

    let say = Behaviour::Succeed { text: "conformance says hi".into() };
    out.extend(expect("succeeds", run_with(fixture, &say, base.clone(), Cancel::new()), |(events, report)| {
        let said = events.iter().any(|e| matches!(e, Event::Text { text } if text.contains("conformance says hi")));
        if !report.exit.success() {
            Some(format!("exit {:?}, wanted code 0", report.exit))
        } else if !said {
            Some(format!("no text event with the text; events: {events:?}"))
        } else {
            None
        }
    }));

    out.extend(expect(
        "exit code",
        run_with(fixture, &Behaviour::ExitWith(3), base.clone(), Cancel::new()),
        |(_, r)| (r.exit != Exit::Code(3)).then(|| format!("exit {:?}, wanted code 3", r.exit)),
    ));

    let mut timed = base.clone();
    timed.timeout = Some(Duration::from_millis(200));
    out.extend(expect("timeout", run_with(fixture, &Behaviour::Hang, timed, Cancel::new()), |(_, r)| {
        (r.exit != Exit::TimedOut).then(|| format!("exit {:?}, wanted timed out", r.exit))
    }));

    let cancel = Cancel::new();
    let later = cancel.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        later.cancel();
    });
    out.extend(expect("cancel", run_with(fixture, &Behaviour::Hang, base.clone(), cancel), |(_, r)| {
        (r.exit != Exit::Cancelled).then(|| format!("exit {:?}, wanted cancelled", r.exit))
    }));

    let early = Cancel::new();
    early.cancel();
    out.extend(expect("cancelled before start", run_with(fixture, &Behaviour::Hang, base, early), |(_, r)| {
        (r.exit != Exit::Cancelled).then(|| format!("exit {:?}, wanted cancelled", r.exit))
    }));

    out
}

/// Panic with every failed case when `fixture`'s driver does not conform; for a driver's tests.
#[allow(clippy::panic, reason = "a test helper: the panic is the test's report")]
pub fn assert_conforms(fixture: &dyn Fixture) {
    let failures = check(fixture);
    if !failures.is_empty() {
        let lines: Vec<String> = failures.iter().map(|f| format!("{}: {}", f.case, f.detail)).collect();
        panic!("the driver does not conform:\n{}", lines.join("\n"));
    }
}
