//! The turn/step machine.

use std::sync::Arc;
use std::thread;

use am_backend_proto::{
    CallError, Cancel, Effort, Event, Message, ModelCall, ModelRequest, Reply, Stop, ToolCall, Usage,
};
use serde::{Deserialize, Serialize};

use crate::compact::{self, Compaction};
use crate::conversation::Conversation;
use crate::dispatch::Dispatch;
use crate::event::{CompactReason, LoopEvent};
use crate::inbox::Inbox;
use crate::ports::{Approvals, NoApprovals, NoContext, PromptSource, ToolHost, ToolInfo, ToolOutput, TurnContext};
use crate::runner::{CompactOutcome, Native, TurnRunner};
use crate::{ABORTED_BEFORE_DISPATCH, OUTCOME_UNKNOWN};

/// How an agent calls its model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopConfig {
    /// The model name sent with every request.
    pub model: String,
    /// The most model calls in one turn.
    pub max_steps: u32,
    /// The most output tokens per call (`None`: the provider's default).
    pub max_tokens: Option<u32>,
    /// Thinking effort (`None`: the provider's default).
    pub thinking: Option<Effort>,
    /// The most read-only tool calls run at once.
    pub parallel: usize,
    /// The prompt-cache key sent with every request (`None`: none), one per conversation.
    pub cache_key: Option<String>,
    /// When the conversation is compacted on its own (`None`: only when asked).
    pub compact: Option<Compaction>,
}

impl LoopConfig {
    /// Calls to `model`, at most 50 steps a turn, up to 4 read-only calls at once.
    #[must_use]
    pub fn new(model: impl Into<String>) -> LoopConfig {
        LoopConfig {
            model: model.into(),
            max_steps: 50,
            max_tokens: None,
            thinking: None,
            parallel: 4,
            cache_key: None,
            compact: None,
        }
    }
}

/// Why a turn ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum EndReason {
    /// The model answered without a tool call.
    Done,
    /// The model's answer hit the output token limit.
    Truncated,
    /// The provider stopped the answer for its own reason (a content filter, say).
    Stopped {
        /// The provider's reason.
        why: String,
    },
    /// The step cap was reached with tool calls still coming.
    MaxSteps,
    /// The turn was cancelled.
    Cancelled,
    /// A model call failed (after the driver's retries).
    Failed {
        /// Why.
        error: CallError,
    },
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnEnd {
    /// Why.
    pub reason: EndReason,
    /// Model calls made.
    pub steps: u32,
    /// Their token counts, summed.
    pub usage: Usage,
}

/// An agent: a conversation and the ports it runs turns with.
pub struct Agent {
    model: Arc<dyn ModelCall>,
    dispatch: Dispatch,
    prompt: Arc<dyn PromptSource>,
    context: Arc<dyn TurnContext>,
    config: LoopConfig,
    conversation: Conversation,
    inbox: Inbox,
    turns: u32,
    /// The tokens the last model call held (its input and output), until the conversation changes shape.
    held: Option<u64>,
}

impl std::fmt::Debug for Agent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Agent")
            .field("config", &self.config)
            .field("messages", &self.conversation.messages.len())
            .field("turns", &self.turns)
            .finish_non_exhaustive()
    }
}

impl Agent {
    /// An agent with an empty conversation, no turn context ([`NoContext`]) and no one to approve risky calls
    /// ([`NoApprovals`]).
    #[must_use]
    pub fn new(
        model: Arc<dyn ModelCall>,
        tools: Arc<dyn ToolHost>,
        prompt: Arc<dyn PromptSource>,
        config: LoopConfig,
    ) -> Agent {
        Agent {
            model,
            dispatch: Dispatch::new(tools, Arc::new(NoApprovals)),
            prompt,
            context: Arc::new(NoContext),
            config,
            conversation: Conversation::default(),
            inbox: Inbox::default(),
            turns: 0,
            held: None,
        }
    }

    /// The same asking `approvals` about risky calls.
    #[must_use]
    pub fn with_approvals(mut self, approvals: Arc<dyn Approvals>) -> Agent {
        self.dispatch = self.dispatch.with_approvals(approvals);
        self
    }

    /// The same adding `context` to each turn's message.
    #[must_use]
    pub fn with_context(mut self, context: Arc<dyn TurnContext>) -> Agent {
        self.context = context;
        self
    }

    /// A handle to push input to while a turn runs.
    #[must_use]
    pub fn inbox(&self) -> Inbox {
        self.inbox.clone()
    }

    /// The conversation so far.
    #[must_use]
    pub fn conversation(&self) -> &Conversation {
        &self.conversation
    }

    /// Continue from `conversation` (a snapshot), with its tool calls paired.
    pub fn restore(&mut self, conversation: Conversation) {
        self.conversation = conversation.paired();
        self.held = None;
    }

    /// Compact the conversation now, at the person's word: all but its newest messages become one summary.
    pub fn compact(&mut self, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> CompactOutcome {
        match self.compact_for(CompactReason::Manual, true, cancel, sink) {
            Ok(_) => CompactOutcome::Compacted,
            Err(outcome) => outcome,
        }
    }

    /// Run one turn on `input` until the model answers without a tool call, the step cap, a cancel or a failed call.
    pub fn run_turn(&mut self, input: &str, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> TurnEnd {
        self.turn(Some(input), cancel, sink)
    }

    /// Run a turn again from the conversation as it stands (after one that failed or was stopped): straight on when it
    /// ends with the person's message or a tool result, else opened with [`crate::RESUME`].
    pub fn resume(&mut self, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> TurnEnd {
        let goes_on =
            matches!(self.conversation.messages.last(), Some(Message::User { .. } | Message::ToolResult { .. }));
        self.turn((!goes_on).then_some(crate::RESUME), cancel, sink)
    }

    /// One turn, opened with `input` when there is one.
    fn turn(&mut self, input: Option<&str>, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> TurnEnd {
        self.turns += 1;
        let turn = self.turns;
        sink(LoopEvent::TurnStarted { turn });
        if let Some(input) = input {
            let text = match self.context.context() {
                Some(context) => format!("{context}\n\n{input}"),
                None => input.to_string(),
            };
            self.append(Message::user(text), sink);
        }
        let mut usage = Usage::default();
        let mut steps = 0;
        // a call the context could not hold is compacted for and sent again, once a turn
        let mut recovered = false;
        let reason = loop {
            if steps >= self.config.max_steps {
                break EndReason::MaxSteps;
            }
            let claimed = self.inbox.take();
            if !claimed.is_empty() {
                sink(LoopEvent::InboxClaimed { count: claimed.len() });
                self.append(Message::user(claimed.join("\n\n")), sink);
            }
            if cancel.is_cancelled() {
                break EndReason::Cancelled;
            }
            if let Some(policy) = self.config.compact {
                let held = self.held.unwrap_or_else(|| compact::estimate(&self.conversation.messages));
                if held > policy.limit() {
                    if let Ok(spent) = self.compact_for(CompactReason::Auto, false, cancel, sink) {
                        usage = usage.plus(spent);
                    }
                }
            }
            steps += 1;
            if let Some(reason) = self.step(steps, cancel, sink, &mut usage) {
                let full = matches!(&reason, EndReason::Failed { error: CallError::ContextFull { .. } });
                if full && !recovered {
                    recovered = true;
                    if let Ok(spent) = self.compact_for(CompactReason::Auto, true, cancel, sink) {
                        usage = usage.plus(spent);
                        continue;
                    }
                }
                break reason;
            }
        };
        let end = TurnEnd { reason, steps, usage };
        sink(LoopEvent::TurnEnded { turn, end: end.clone() });
        end
    }

    fn append(&mut self, message: Message, sink: &mut dyn FnMut(LoopEvent)) {
        sink(LoopEvent::Appended { message: message.clone() });
        self.conversation.messages.push(message);
    }

    fn answer(&mut self, call: &ToolCall, output: ToolOutput, sink: &mut dyn FnMut(LoopEvent)) {
        sink(LoopEvent::ToolEnded { id: call.id.clone(), name: call.name.clone(), error: output.error });
        self.append(Message::ToolResult { id: call.id.clone(), error: output.error, text: output.text }, sink);
    }

    /// One model call and its tool calls; `Some` when the turn ends here.
    fn step(
        &mut self,
        step: u32,
        cancel: &Cancel,
        sink: &mut dyn FnMut(LoopEvent),
        usage: &mut Usage,
    ) -> Option<EndReason> {
        let tools = self.dispatch.tools();
        let request = ModelRequest {
            model: self.config.model.clone(),
            system: self.prompt.sections(),
            messages: self.conversation.messages.clone(),
            tools: tools.iter().map(|t| t.spec.clone()).collect(),
            max_tokens: self.config.max_tokens,
            thinking: self.config.thinking,
            cache_key: self.config.cache_key.clone(),
        };
        sink(LoopEvent::StepStarted { step });
        let mut partial = Reply::default();
        let result = self.model.call(&request, cancel, &mut |event| {
            match &event {
                Event::Text { text } => partial.text.push_str(text),
                Event::ToolCall { id, name, input } => partial.calls.push(ToolCall {
                    id: id.clone().unwrap_or_default(),
                    name: name.clone(),
                    input: input.clone(),
                }),
                _ => {}
            }
            sink(LoopEvent::Model { event });
        });
        match result {
            Ok(end) => {
                *usage = usage.plus(end.usage);
                let u = end.usage;
                self.held = Some(u.input + u.cache_read + u.cache_write + u.output);
                sink(LoopEvent::StepEnded {
                    step,
                    stop: end.stop.clone(),
                    usage: end.usage,
                    model: end.model,
                    provider: end.provider,
                });
                let calls = end.reply.calls.clone();
                self.append(Message::Assistant { reply: end.reply }, sink);
                if calls.is_empty() {
                    return Some(match end.stop {
                        Stop::MaxTokens => EndReason::Truncated,
                        Stop::Other(why) => EndReason::Stopped { why },
                        Stop::EndTurn | Stop::ToolUse => EndReason::Done,
                    });
                }
                self.run_calls(&calls, &tools, cancel, sink);
                cancel.is_cancelled().then_some(EndReason::Cancelled)
            }
            Err(error) => {
                // keep what was delivered; calls in it were never dispatched
                if !partial.text.is_empty() || !partial.calls.is_empty() {
                    let calls = partial.calls.clone();
                    self.append(Message::Assistant { reply: partial }, sink);
                    for call in &calls {
                        self.answer(call, ToolOutput::failed(ABORTED_BEFORE_DISPATCH), sink);
                    }
                }
                sink(LoopEvent::StepFailed { step, error: error.clone() });
                Some(if error == CallError::Cancelled { EndReason::Cancelled } else { EndReason::Failed { error } })
            }
        }
    }

    /// Replace all but the newest messages with one summary the model writes; the tokens it spent, or why nothing
    /// changed. A summary asked for is told as [`LoopEvent::Compacting`], then [`LoopEvent::Compacted`] or
    /// [`LoopEvent::CompactFailed`]; a cancelled one ends with neither.
    fn compact_for(
        &mut self,
        reason: CompactReason,
        force: bool,
        cancel: &Cancel,
        sink: &mut dyn FnMut(LoopEvent),
    ) -> Result<Usage, CompactOutcome> {
        let keep = self.config.compact.map_or(compact::KEEP, |c| c.keep);
        let messages = &self.conversation.messages;
        let mut start = compact::tail_start(messages, keep);
        if start == 0 && force {
            // everything would be kept: asked for, the whole conversation is summarized; for a call the context could
            // not hold, all but the person's newest message
            start = match reason {
                CompactReason::Manual => messages.len(),
                CompactReason::Auto => messages.iter().rposition(|m| matches!(m, Message::User { .. })).unwrap_or(0),
            };
        }
        let head = &messages[..start];
        if head.is_empty() || (head.len() == 1 && compact::is_summary(&head[0])) {
            return Err(CompactOutcome::Nothing);
        }
        let mut asked = head.to_vec();
        asked.push(Message::user(compact::COMPACT_PROMPT));
        let request = ModelRequest {
            model: self.config.model.clone(),
            system: self.prompt.sections(),
            messages: asked,
            tools: self.dispatch.tools().iter().map(|t| t.spec.clone()).collect(),
            max_tokens: self.config.max_tokens,
            thinking: self.config.thinking,
            cache_key: self.config.cache_key.clone(),
        };
        sink(LoopEvent::Compacting { reason });
        let end = match self.model.call(&request, cancel, &mut |_| {}) {
            Ok(end) if !end.reply.text.trim().is_empty() => end,
            Ok(_) => {
                let error = "the summary came back empty; the conversation stays as it was".to_string();
                sink(LoopEvent::CompactFailed { reason, error });
                return Err(CompactOutcome::Failed);
            }
            Err(CallError::Cancelled) => return Err(CompactOutcome::Cancelled),
            Err(error) => {
                let error = format!("the summary failed ({error}); the conversation stays as it was");
                sink(LoopEvent::CompactFailed { reason, error });
                return Err(CompactOutcome::Failed);
            }
        };
        let before = self.held.unwrap_or_else(|| compact::estimate(messages));
        let summary = end.reply.text.trim().to_string();
        let mut next = vec![compact::compacted_message(&summary)];
        next.extend_from_slice(&messages[start..]);
        let kept = next.len() - 1;
        self.conversation.messages = next;
        self.held = None;
        sink(LoopEvent::Compacted {
            reason,
            before: Some(before),
            summary: Some(summary),
            kept: Some(kept),
            usage: end.usage,
        });
        Ok(end.usage)
    }

    /// The tool calls of one reply, in model order: a run of read-only calls goes at once (up to `parallel`), any
    /// other call alone. Once cancelled, the calls not yet dispatched are answered as aborted.
    fn run_calls(&mut self, calls: &[ToolCall], tools: &[ToolInfo], cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) {
        let read_only = |name: &str| tools.iter().any(|t| t.spec.name == name && t.read_only);
        let mut start = 0;
        while start < calls.len() {
            if cancel.is_cancelled() {
                for call in &calls[start..] {
                    self.answer(call, ToolOutput::failed(ABORTED_BEFORE_DISPATCH), sink);
                }
                return;
            }
            let mut end = start + 1;
            if read_only(&calls[start].name) {
                while end < calls.len() && end - start < self.config.parallel.max(1) && read_only(&calls[end].name) {
                    end += 1;
                }
            }
            let batch = &calls[start..end];
            let mut outputs: Vec<Option<ToolOutput>> = batch.iter().map(|_| None).collect();
            let mut admitted = Vec::new();
            for (k, call) in batch.iter().enumerate() {
                match self.dispatch.admit(call, tools, cancel, sink) {
                    Ok(()) => admitted.push(k),
                    Err(refused) => outputs[k] = Some(refused),
                }
            }
            for &k in &admitted {
                sink(LoopEvent::ToolStarted { id: batch[k].id.clone(), name: batch[k].name.clone() });
            }
            let dispatch = &self.dispatch;
            thread::scope(|scope| {
                let running: Vec<_> =
                    admitted.iter().map(|&k| (k, scope.spawn(move || dispatch.run(&batch[k], cancel)))).collect();
                for (k, handle) in running {
                    outputs[k] = Some(handle.join().unwrap_or_else(|_| ToolOutput::failed(OUTCOME_UNKNOWN)));
                }
            });
            for (call, output) in batch.iter().zip(outputs) {
                self.answer(call, output.unwrap_or_else(|| ToolOutput::failed(OUTCOME_UNKNOWN)), sink);
            }
            start = end;
        }
    }
}

/// The loop keeps nothing outside its conversation, so it has no session of a program to go back to.
impl TurnRunner for Agent {
    fn run_turn(&mut self, input: &str, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> TurnEnd {
        Agent::run_turn(self, input, cancel, sink)
    }

    fn resume(&mut self, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> TurnEnd {
        Agent::resume(self, cancel, sink)
    }

    fn compact(&mut self, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> CompactOutcome {
        Agent::compact(self, cancel, sink)
    }

    fn inbox(&self) -> Inbox {
        Agent::inbox(self)
    }

    fn conversation(&self) -> &Conversation {
        Agent::conversation(self)
    }

    fn restore(&mut self, conversation: Conversation, _: Option<Native>) {
        Agent::restore(self, conversation);
    }
}
