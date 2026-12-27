//! One turn with one process. This thread alone writes the history and tells events: it takes the program's lines, the
//! calls its tool server received, what the running tools report, the person's messages and the cancel, one at a time.
//! Each tool call runs on a thread of its own, so an approval that waits holds up nothing else.
//!
//! The program may call a tool while the model still writes the message that asks for it. The call then waits until
//! the message is complete and in the history, so a history never holds a result before its call.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use am_agent_loop::{
    CompactReason, Conversation, Dispatch, EndReason, Inbox, LoopEvent, ToolOutput, TurnEnd, ABORTED_BEFORE_DISPATCH,
    OUTCOME_UNKNOWN,
};
use am_backend_process::{Duplex, Received};
use am_backend_proto::{CallError, Cancel, Event, Message, Reply, Stop, ToolCall, Usage};
use am_driver_claude_code::lines::{read, Block, Ended, Limit, Line};
use serde_json::json;
use uuid::Uuid;

use crate::desk::Request;
use crate::server::SERVER;

/// How long one look at the program's output waits, and so how soon anything else is noticed.
const TICK: Duration = Duration::from_millis(20);

/// How long the program has to end a turn it was asked to stop, and to exit once its input is closed.
const GRACE: Duration = Duration::from_secs(10);

/// How a run of the program went.
pub(crate) struct TurnResult {
    pub(crate) end: TurnEnd,
    /// The program's session, once it has read this turn's message.
    pub(crate) session: Option<String>,
    /// The session to resume does not exist; nothing was done.
    pub(crate) session_lost: bool,
}

/// What a tool's thread reports.
enum Work {
    Event(LoopEvent),
    Done(String, ToolOutput),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Asked for by the model; the program has not called yet.
    Asked,
    Running,
    Settled,
}

/// A call of the message being written, or of one whose results are still due.
struct Open {
    call: ToolCall,
    read_only: bool,
    stage: Stage,
    reply: Option<Sender<ToolOutput>>,
}

pub(crate) struct Turn<'a> {
    program: Box<dyn Duplex>,
    requests: Receiver<Request>,
    dispatch: Dispatch,
    conversation: &'a mut Conversation,
    inbox: &'a Inbox,
    cancel: &'a Cancel,
    /// Stops the tools when the turn ends early, also without the person's cancel.
    work: Cancel,
    sink: &'a mut dyn FnMut(LoopEvent),
    reports: (Sender<Work>, Receiver<Work>),

    /// The message being written.
    draft: Reply,
    open: Vec<Open>,
    /// Calls received for a message that is not complete yet.
    early: Vec<Request>,
    /// Messages sent during the turn that the model has not read, by id.
    unread: Vec<(String, String)>,
    /// The id of the message that opened the turn.
    first: String,
    first_read: bool,
    settled_at: Option<Instant>,

    session: Option<String>,
    model: String,
    steps: u32,
    usage: Usage,
    stop: Option<Stop>,
    limit: Option<Limit>,
    refused: Option<String>,
    ended: Option<Ended>,
    ended_at: Option<Instant>,
}

pub(crate) fn user_line(uuid: &str, text: &str) -> String {
    json!({"type": "user", "uuid": uuid, "message": {"role": "user", "content": text}}).to_string()
}

fn stop_of(word: Option<&str>) -> Stop {
    match word {
        None | Some("end_turn" | "stop_sequence") => Stop::EndTurn,
        Some("tool_use") => Stop::ToolUse,
        Some("max_tokens") => Stop::MaxTokens,
        Some(other) => Stop::Other(other.to_string()),
    }
}

/// The host's name of a tool the program names `mcp__<server>__<tool>`.
fn own_name(name: &str) -> &str {
    name.strip_prefix("mcp__").and_then(|n| n.strip_prefix(SERVER)).and_then(|n| n.strip_prefix("__")).unwrap_or(name)
}

impl<'a> Turn<'a> {
    pub(crate) fn new(
        program: Box<dyn Duplex>,
        requests: Receiver<Request>,
        dispatch: Dispatch,
        conversation: &'a mut Conversation,
        inbox: &'a Inbox,
        cancel: &'a Cancel,
        sink: &'a mut dyn FnMut(LoopEvent),
    ) -> Turn<'a> {
        Turn {
            program,
            requests,
            dispatch,
            conversation,
            inbox,
            cancel,
            work: cancel.child(),
            sink,
            reports: mpsc::channel(),
            draft: Reply::default(),
            open: Vec::new(),
            early: Vec::new(),
            unread: Vec::new(),
            // the program drops a message whose id its session has seen, so every id is new
            first: Uuid::new_v4().to_string(),
            first_read: false,
            settled_at: None,
            session: None,
            model: String::new(),
            steps: 0,
            usage: Usage::default(),
            stop: None,
            limit: None,
            refused: None,
            ended: None,
            ended_at: None,
        }
    }

    /// Run the turn opened by `text` to its end.
    pub(crate) fn run(mut self, text: &str) -> TurnResult {
        let mut stop_by = None;
        let mut failed = self.program.send(&user_line(&self.first, text)).err().map(|e| e.to_string());
        while failed.is_none() {
            if stop_by.is_none() && self.cancel.is_cancelled() {
                self.program.interrupt();
                stop_by = Some(Instant::now() + GRACE);
            }
            match self.program.receive(TICK) {
                Received::Line(raw) => read(&raw).into_iter().for_each(|line| self.line(line)),
                Received::Nothing => {}
                Received::Closed => break,
            }
            self.tools();
            if stop_by.is_none() && self.ended.is_none() {
                self.pass_on();
            }
            if self.over(stop_by.is_some()) {
                break;
            }
            if stop_by.is_some_and(|by| Instant::now() >= by) {
                self.program.kill();
                break;
            }
            if self.settled_at.is_some_and(|at| at.elapsed() >= GRACE)
                && self.open.iter().all(|o| o.stage != Stage::Running)
            {
                failed = Some("the program took the message but gave no answer".into());
            }
        }
        self.close(failed)
    }

    /// Whether nothing more comes: the program reported the end, and no message of the person's is still to be read (one
    /// sent just as the answer ended opens another answer).
    fn over(&self, stopping: bool) -> bool {
        let Some(ended) = &self.ended else { return false };
        let waited = self.ended_at.is_some_and(|at| at.elapsed() >= GRACE);
        self.unread.is_empty() || stopping || ended.error || waited
    }

    fn append(&mut self, message: Message) {
        (self.sink)(LoopEvent::Appended { message: message.clone() });
        self.conversation.messages.push(message);
    }

    /// The message being written is complete: it joins the history, and its calls may run.
    fn complete(&mut self) {
        let reply = std::mem::take(&mut self.draft);
        if !reply.text.is_empty() || !reply.calls.is_empty() {
            self.append(Message::Assistant { reply });
        }
    }

    fn line(&mut self, line: Line) {
        match line {
            Line::Session { id } => self.session = Some(id),
            Line::MessageStarted { model } => {
                self.complete();
                self.steps += 1;
                self.model = model.unwrap_or_default();
                (self.sink)(LoopEvent::StepStarted { step: self.steps });
            }
            Line::Delta(event) | Line::Retry(event) => (self.sink)(LoopEvent::Model { event }),
            Line::Block(Block::Text(text)) => self.draft.text.push_str(&text),
            Line::Block(Block::Call { id, name, input }) => {
                let call = ToolCall { id, name: own_name(&name).to_string(), input };
                let event =
                    Event::ToolCall { id: Some(call.id.clone()), name: call.name.clone(), input: call.input.clone() };
                (self.sink)(LoopEvent::Model { event });
                let read_only = self.dispatch.tools().iter().any(|t| t.read_only && t.spec.name == call.name);
                self.draft.calls.push(call.clone());
                self.open.push(Open { call, read_only, stage: Stage::Asked, reply: None });
            }
            Line::MessageUsage { usage, stop } => {
                let why = stop_of(stop.as_deref());
                self.usage = self.usage.plus(usage);
                self.stop = Some(why.clone());
                let (step, model) = (self.steps, self.model.clone());
                (self.sink)(LoopEvent::StepEnded { step, stop: why, usage, model, provider: None });
            }
            Line::MessageEnded => self.complete(),
            Line::ToolResult { id, error, text } => {
                // the program answers itself a call it never sent us (a tool it does not know, say)
                let own = self.open.iter().any(|o| o.call.id == id && o.stage == Stage::Asked)
                    && !self.early.iter().any(|r| r.id.as_ref() == Some(&id));
                if own {
                    self.complete();
                    self.settle(&id, ToolOutput { text, error });
                }
            }
            Line::Read { uuid } => {
                if uuid == self.first {
                    self.first_read = true;
                } else if let Some(at) = self.unread.iter().position(|(id, _)| *id == uuid) {
                    let (_, text) = self.unread.remove(at);
                    self.complete();
                    self.ended = None;
                    (self.sink)(LoopEvent::InboxClaimed { count: 1 });
                    self.append(Message::user(text));
                }
            }
            Line::Settled { uuid } => {
                if uuid == self.first && self.ended.is_none() {
                    self.settled_at = Some(Instant::now());
                }
            }
            Line::Limit(limit) => self.limit = limit.reached.then_some(limit),
            Line::Compacted { manual, before } => {
                let reason = if manual { CompactReason::Manual } else { CompactReason::Auto };
                let usage = Usage::default();
                (self.sink)(LoopEvent::Compacted { reason, before, summary: None, kept: None, usage });
            }
            Line::Refused { kind } => self.refused = Some(kind),
            Line::Ended(ended) => {
                self.complete();
                self.ended = Some(ended);
                self.ended_at = Some(Instant::now());
            }
        }
    }

    /// Send the program what the person wrote meanwhile.
    fn pass_on(&mut self) {
        for text in self.inbox.take() {
            let uuid = Uuid::new_v4().to_string();
            if self.program.send(&user_line(&uuid, &text)).is_err() {
                // the turn is over; the host runs it as the next one
                self.inbox.push(text);
                return;
            }
            self.unread.push((uuid, text));
        }
    }

    /// Take the calls received and what running tools report, and start what may start.
    fn tools(&mut self) {
        self.early.extend(self.requests.try_iter());
        while let Ok(work) = self.reports.1.try_recv() {
            self.report(work);
        }
        // calls of a message still being written wait for its end
        if self.draft.calls.is_empty() {
            for request in std::mem::take(&mut self.early) {
                self.seat(request);
            }
            self.start();
        }
    }

    fn report(&mut self, work: Work) {
        match work {
            Work::Event(event) => (self.sink)(event),
            Work::Done(id, output) => self.settle(&id, output),
        }
    }

    /// Pair a request with the call the model made.
    fn seat(&mut self, request: Request) {
        let waiting = |o: &&mut Open| o.stage == Stage::Asked && o.reply.is_none();
        let found = match &request.id {
            Some(id) => self.open.iter_mut().filter(waiting).find(|o| o.call.id == *id),
            None => self
                .open
                .iter_mut()
                .filter(waiting)
                .find(|o| o.call.name == request.name && o.call.input == request.input),
        };
        match found {
            Some(open) => open.reply = Some(request.reply),
            // its line may still be on the way
            None if self.ended.is_none() => self.early.push(request),
            None => {}
        }
    }

    /// Start every call that may run now: read-only ones beside each other, any other alone, in the model's order.
    fn start(&mut self) {
        for k in 0..self.open.len() {
            if self.open[k].stage != Stage::Asked {
                continue;
            }
            if self.open[k].reply.is_none() {
                return;
            }
            let running = || self.open.iter().filter(|o| o.stage == Stage::Running);
            let free = if self.open[k].read_only { running().all(|o| o.read_only) } else { running().next().is_none() };
            if !free {
                return;
            }
            self.open[k].stage = Stage::Running;
            let (dispatch, call) = (self.dispatch.clone(), self.open[k].call.clone());
            let (cancel, reports) = (self.work.clone(), self.reports.0.clone());
            thread::spawn(move || {
                let output = dispatch.answer(&call, &cancel, &mut |e| {
                    let _ = reports.send(Work::Event(e));
                });
                let _ = reports.send(Work::Done(call.id, output));
            });
        }
    }

    /// Record a call's result, then give it to the program.
    fn settle(&mut self, id: &str, output: ToolOutput) {
        let Some(open) = self.open.iter_mut().find(|o| o.call.id == id && o.stage != Stage::Settled) else { return };
        open.stage = Stage::Settled;
        let (name, reply) = (open.call.name.clone(), open.reply.take());
        (self.sink)(LoopEvent::ToolEnded { id: id.to_string(), name, error: output.error });
        self.append(Message::ToolResult { id: id.to_string(), error: output.error, text: output.text.clone() });
        if let Some(reply) = reply {
            let _ = reply.send(output);
        }
    }

    /// End the run: every open call gets its result, the program ends, and the turn's outcome is told.
    fn close(mut self, failed: Option<String>) -> TurnResult {
        self.complete();
        self.work.cancel();
        self.early.clear();
        let by = Instant::now() + GRACE;
        while self.open.iter().any(|o| o.stage == Stage::Running) {
            match self.reports.1.recv_timeout(by.saturating_duration_since(Instant::now())) {
                Ok(work) => self.report(work),
                Err(_) => break,
            }
        }
        let left: Vec<(String, Stage)> =
            self.open.iter().filter(|o| o.stage != Stage::Settled).map(|o| (o.call.id.clone(), o.stage)).collect();
        for (id, stage) in left {
            let text = if stage == Stage::Running { OUTCOME_UNKNOWN } else { ABORTED_BEFORE_DISPATCH };
            self.settle(&id, ToolOutput::failed(text));
        }
        // written but never read: the host runs them next
        for (_, text) in std::mem::take(&mut self.unread) {
            self.inbox.push(text);
        }

        let stderr = self.finish();
        let session_lost = self.steps == 0 && self.ended.as_ref().is_some_and(Ended::session_lost);
        let reason = self.reason(failed, &stderr);
        if let (EndReason::Failed { error }, false) = (&reason, session_lost) {
            (self.sink)(LoopEvent::StepFailed { step: self.steps, error: error.clone() });
        }
        TurnResult {
            end: TurnEnd { reason, steps: self.steps, usage: self.usage },
            session: self.session.filter(|_| self.first_read),
            session_lost,
        }
    }

    /// Let the program exit, or stop it; its stderr.
    fn finish(&mut self) -> String {
        self.program.close_input();
        let by = Instant::now() + GRACE;
        while self.program.receive(TICK) != Received::Closed {
            if Instant::now() >= by {
                self.program.kill();
                break;
            }
        }
        self.program.finish().map_or_default(|(_, stderr)| stderr)
    }

    fn reason(&self, failed: Option<String>, stderr: &str) -> EndReason {
        if self.cancel.is_cancelled() {
            return EndReason::Cancelled;
        }
        let error = match (&self.ended, failed) {
            (_, Some(message)) => CallError::Protocol { message },
            (None, None) => {
                let why: String = stderr.trim().chars().take(300).collect();
                CallError::Protocol { message: format!("the program ended without a result: {why}") }
            }
            (Some(ended), None) if !ended.error => {
                return match &self.stop {
                    Some(Stop::MaxTokens) => EndReason::Truncated,
                    Some(Stop::Other(why)) => EndReason::Stopped { why: why.clone() },
                    _ => EndReason::Done,
                };
            }
            (Some(ended), None) if ended.subtype == "error_max_turns" => return EndReason::MaxSteps,
            (Some(ended), None) => self.failure(ended),
        };
        EndReason::Failed { error }
    }

    fn failure(&self, ended: &Ended) -> CallError {
        let message = ended.text.clone();
        match (self.refused.as_deref(), &self.limit) {
            (_, Some(limit)) => {
                CallError::Quota { message: limit.kind.clone().unwrap_or(message), resets_at: limit.resets_at }
            }
            (Some("rate_limit"), None) => CallError::Quota { message, resets_at: None },
            (Some("authentication_failed" | "oauth_org_not_allowed" | "account_on_hold" | "billing_error"), None) => {
                CallError::Auth { message }
            }
            _ => CallError::Protocol { message },
        }
    }
}
