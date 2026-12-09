//! A model client that plays scripted calls, and the cases every [`ModelCall`] passes.

use std::collections::VecDeque;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use am_backend_proto::{
    CallEnd, CallError, Cancel, Event, Message, ModelCall, ModelRequest, Reply, Stop, ToolCall, ToolSpec, Usage,
};
use serde_json::{json, Value};

/// How often a waiting fake checks its cancel flag.
const TICK: Duration = Duration::from_millis(5);

/// How long a case waits for a call that should stop before calling it stuck.
const PATIENCE: Duration = Duration::from_secs(10);

/// One scripted model call.
#[derive(Debug, Clone, PartialEq)]
pub enum Scripted {
    /// Stream these events, then end so.
    Answer {
        /// The events, in order.
        events: Vec<Event>,
        /// How the call ends.
        end: CallEnd,
    },
    /// Fail with this error.
    Fail(CallError),
    /// Wait until cancelled.
    Hang,
}

impl Scripted {
    /// A call that says `text` in one chunk and ends its turn.
    #[must_use]
    pub fn say(text: &str) -> Scripted {
        let reply = Reply { text: text.to_string(), calls: Vec::new() };
        Scripted::Answer { events: vec![Event::Text { text: text.to_string() }], end: end(reply, Stop::EndTurn) }
    }

    /// A call that asks for one tool call.
    #[must_use]
    pub fn call_tool(id: &str, name: &str, input: Value) -> Scripted {
        let call = ToolCall { id: id.to_string(), name: name.to_string(), input };
        let event = Event::ToolCall { id: Some(call.id.clone()), name: call.name.clone(), input: call.input.clone() };
        let reply = Reply { text: String::new(), calls: vec![call] };
        Scripted::Answer { events: vec![event], end: end(reply, Stop::ToolUse) }
    }
}

fn end(reply: Reply, stop: Stop) -> CallEnd {
    CallEnd {
        reply,
        stop,
        usage: Usage { input: 10, output: 2, ..Usage::default() },
        model: "fake".to_string(),
        provider: None,
    }
}

/// A model that plays one scripted call per call, in order, and records each request. Past the script it says
/// `ok`. Clones share the script and the record.
#[derive(Debug, Clone, Default)]
pub struct FakeModel {
    script: Arc<Mutex<VecDeque<Scripted>>>,
    seen: Arc<Mutex<Vec<ModelRequest>>>,
    delay: Duration,
}

impl FakeModel {
    /// A model playing `script`.
    #[must_use]
    pub fn new(script: Vec<Scripted>) -> FakeModel {
        FakeModel { script: Arc::new(Mutex::new(script.into())), ..FakeModel::default() }
    }

    /// The same, waiting `delay` before each event.
    #[must_use]
    pub fn delay(mut self, delay: Duration) -> FakeModel {
        self.delay = delay;
        self
    }

    /// The requests given so far, in order.
    #[must_use]
    pub fn requests(&self) -> Vec<ModelRequest> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn wait(how_long: Option<Duration>, cancel: &Cancel) -> Result<(), CallError> {
        let mut left = how_long;
        loop {
            if cancel.is_cancelled() {
                return Err(CallError::Cancelled);
            }
            match left {
                Some(d) if d.is_zero() => return Ok(()),
                Some(d) => {
                    let step = d.min(TICK);
                    thread::sleep(step);
                    left = Some(d.saturating_sub(step));
                }
                None => thread::sleep(TICK),
            }
        }
    }
}

impl ModelCall for FakeModel {
    fn call(&self, request: &ModelRequest, cancel: &Cancel, sink: &mut dyn FnMut(Event)) -> Result<CallEnd, CallError> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner).push(request.clone());
        let next = self.script.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
        match next.unwrap_or_else(|| Scripted::say("ok")) {
            Scripted::Answer { events, end } => {
                FakeModel::wait(Some(Duration::ZERO), cancel)?;
                for event in events {
                    FakeModel::wait(Some(self.delay), cancel)?;
                    sink(event);
                }
                Ok(end)
            }
            Scripted::Fail(error) => Err(error),
            Scripted::Hang => FakeModel::wait(None, cancel).map(|()| unreachable!("a hang ends only by cancel")),
        }
    }
}

/// How a client must behave for one case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelBehaviour {
    /// Say `text` and end the turn.
    Say(String),
    /// Ask for one call of `tool` with some input.
    CallTool(String),
    /// Fail with this HTTP status.
    Status(u16),
    /// Never answer.
    Hang,
}

/// What a client's tests provide: clients that behave as asked (over a fake server, say).
pub trait ModelFixture {
    /// A client whose calls behave as `behaviour` says.
    fn client(&self, behaviour: &ModelBehaviour) -> Arc<dyn ModelCall>;

    /// The request the cases start from; the cases add the user message and tools.
    fn request(&self) -> ModelRequest {
        ModelRequest::new("fake")
    }
}

/// A case that failed and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFailure {
    /// The case.
    pub case: &'static str,
    /// What went wrong.
    pub detail: String,
}

type Outcome = (Vec<Event>, Result<CallEnd, CallError>);

/// A call that never ended.
#[derive(Debug)]
struct Stuck(String);

fn call_with(client: Arc<dyn ModelCall>, request: ModelRequest, cancel: Cancel) -> Result<Outcome, Stuck> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut events = Vec::new();
        let result = client.call(&request, &cancel, &mut |e| events.push(e));
        let _ = tx.send((events, result));
    });
    rx.recv_timeout(PATIENCE).map_err(|_| Stuck(format!("the call did not end within {PATIENCE:?}")))
}

fn expect(
    case: &'static str,
    outcome: Result<Outcome, Stuck>,
    test: impl FnOnce(&[Event], &Result<CallEnd, CallError>) -> Option<String>,
) -> Option<ModelFailure> {
    match outcome {
        Err(Stuck(detail)) => Some(ModelFailure { case, detail }),
        Ok((events, result)) => test(&events, &result).map(|detail| ModelFailure { case, detail }),
    }
}

/// Every case, run against `fixture`; the failures, none when the client conforms.
#[must_use]
pub fn check_model(fixture: &dyn ModelFixture) -> Vec<ModelFailure> {
    let mut base = fixture.request();
    base.messages.push(Message::user("conformance"));
    let mut out = Vec::new();

    let say = ModelBehaviour::Say("conformance says hi".into());
    out.extend(expect("says", call_with(fixture.client(&say), base.clone(), Cancel::new()), |events, result| {
        let streamed: String = events
            .iter()
            .filter_map(|e| if let Event::Text { text } = e { Some(text.as_str()) } else { None })
            .collect();
        match result {
            Err(e) => Some(format!("error {e}")),
            Ok(end) if end.stop != Stop::EndTurn => Some(format!("stop {:?}, wanted end turn", end.stop)),
            Ok(end) if end.reply.text != streamed => {
                Some(format!("reply text {:?} differs from the streamed {streamed:?}", end.reply.text))
            }
            Ok(end) if !end.reply.text.contains("conformance says hi") => Some(format!("reply {:?}", end.reply.text)),
            Ok(_) => None,
        }
    }));

    let mut with_tool = base.clone();
    with_tool.tools.push(ToolSpec {
        name: "lookup".into(),
        description: "Look a word up.".into(),
        schema: json!({"type": "object", "properties": {"word": {"type": "string"}}}),
    });
    let tool = ModelBehaviour::CallTool("lookup".into());
    out.extend(expect("tool call", call_with(fixture.client(&tool), with_tool, Cancel::new()), |events, result| {
        let streamed: Vec<_> = events
            .iter()
            .filter_map(
                |e| if let Event::ToolCall { id, name, .. } = e { Some((id.clone(), name.clone())) } else { None },
            )
            .collect();
        match result {
            Err(e) => Some(format!("error {e}")),
            Ok(end) if end.stop != Stop::ToolUse => Some(format!("stop {:?}, wanted tool use", end.stop)),
            Ok(end) => {
                let ended: Vec<_> = end.reply.calls.iter().map(|c| (Some(c.id.clone()), c.name.clone())).collect();
                if ended.len() != 1 || ended[0].1 != "lookup" {
                    Some(format!("calls {:?}, wanted one call of lookup", end.reply.calls))
                } else if streamed != ended {
                    Some(format!("streamed calls {streamed:?} differ from the reply's {ended:?}"))
                } else {
                    None
                }
            }
        }
    }));

    out.extend(expect(
        "status",
        call_with(fixture.client(&ModelBehaviour::Status(429)), base.clone(), Cancel::new()),
        |_, result| match result {
            Err(CallError::Status { code: 429, .. }) => None,
            other => Some(format!("{other:?}, wanted status 429")),
        },
    ));

    let cancel = Cancel::new();
    let later = cancel.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(200));
        later.cancel();
    });
    out.extend(expect("cancel", call_with(fixture.client(&ModelBehaviour::Hang), base.clone(), cancel), |_, r| {
        (r != &Err(CallError::Cancelled)).then(|| format!("{r:?}, wanted cancelled"))
    }));

    let early = Cancel::new();
    early.cancel();
    out.extend(expect(
        "cancelled before start",
        call_with(fixture.client(&ModelBehaviour::Say("late".into())), base, early),
        |_, r| (r != &Err(CallError::Cancelled)).then(|| format!("{r:?}, wanted cancelled")),
    ));

    out
}

/// Panic with every failed case when `fixture`'s client does not conform; for a client's tests.
#[allow(clippy::panic, reason = "a test helper: the panic is the test's report")]
pub fn assert_model_conforms(fixture: &dyn ModelFixture) {
    let failures = check_model(fixture);
    if !failures.is_empty() {
        let lines: Vec<String> = failures.iter().map(|f| format!("{}: {}", f.case, f.detail)).collect();
        panic!("the model client does not conform:\n{}", lines.join("\n"));
    }
}

/// [`FakeModel`] behaving as each case asks.
#[derive(Debug, Clone, Copy, Default)]
pub struct FakeModelFixture;

impl ModelFixture for FakeModelFixture {
    fn client(&self, behaviour: &ModelBehaviour) -> Arc<dyn ModelCall> {
        let scripted = match behaviour {
            ModelBehaviour::Say(text) => Scripted::say(text),
            ModelBehaviour::CallTool(name) => Scripted::call_tool("call-1", name, json!({"word": "hi"})),
            ModelBehaviour::Status(code) => Scripted::Fail(CallError::Status { code: *code, body: String::new() }),
            ModelBehaviour::Hang => Scripted::Hang,
        };
        Arc::new(FakeModel::new(vec![scripted]))
    }
}
