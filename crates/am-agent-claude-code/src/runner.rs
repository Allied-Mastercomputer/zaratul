//! The runner: which session of the program a turn goes on from, and what it must be told first.

use std::io;
use std::sync::{mpsc, Arc};

use am_agent_loop::{Approvals, NoApprovals, NoContext};
use am_agent_loop::{
    CompactOutcome, CompactReason, Conversation, Dispatch, EndReason, Inbox, LoopEvent, Native, PromptSource, ToolHost,
    TurnContext, TurnEnd, TurnRunner,
};
use am_backend_process::{DuplexRunner, SystemRunner};
use am_backend_proto::{CallError, Cancel, Message, Usage};

use crate::command::{clean, prepare, Settings};
use crate::compact::{compact, Compaction};
use crate::desk::Desk;
use crate::handoff::handoff;
use crate::server::ToolServer;
use crate::turn::{Turn, TurnResult};

const NEW_SESSION: &str = "The chat goes on in a new session of the program, which was given the earlier messages.";

/// A session whose turns the program runs.
pub struct ClaudeAgent {
    settings: Settings,
    programs: Arc<dyn DuplexRunner>,
    server: Arc<dyn ToolServer>,
    dispatch: Dispatch,
    prompt: Arc<dyn PromptSource>,
    context: Arc<dyn TurnContext>,
    conversation: Conversation,
    native: Option<Native>,
    inbox: Inbox,
    turns: u32,
}

impl std::fmt::Debug for ClaudeAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeAgent")
            .field("settings", &self.settings)
            .field("messages", &self.conversation.messages.len())
            .field("native", &self.native)
            .finish_non_exhaustive()
    }
}

impl ClaudeAgent {
    /// A runner with an empty conversation, no turn context and no one to approve risky calls.
    #[must_use]
    pub fn new(
        settings: Settings,
        server: Arc<dyn ToolServer>,
        tools: Arc<dyn ToolHost>,
        prompt: Arc<dyn PromptSource>,
    ) -> ClaudeAgent {
        ClaudeAgent {
            settings,
            programs: Arc::new(SystemRunner),
            server,
            dispatch: Dispatch::new(tools, Arc::new(NoApprovals)),
            prompt,
            context: Arc::new(NoContext),
            conversation: Conversation::default(),
            native: None,
            inbox: Inbox::default(),
            turns: 0,
        }
    }

    /// The same asking `approvals` about risky calls.
    #[must_use]
    pub fn with_approvals(mut self, approvals: Arc<dyn Approvals>) -> ClaudeAgent {
        self.dispatch = self.dispatch.with_approvals(approvals);
        self
    }

    /// The same adding `context` to each turn's message.
    #[must_use]
    pub fn with_context(mut self, context: Arc<dyn TurnContext>) -> ClaudeAgent {
        self.context = context;
        self
    }

    /// The same starting programs through `programs` (tests).
    #[must_use]
    pub fn with_programs(mut self, programs: Arc<dyn DuplexRunner>) -> ClaudeAgent {
        self.programs = programs;
        self
    }

    /// The message a turn opens with: `text`, after what the program's session has not seen.
    fn opening(&self, text: &str, seen: usize) -> String {
        // the last message is this turn's own
        let earlier = self.conversation.messages.len().saturating_sub(1);
        match handoff(&self.conversation.messages[seen.min(earlier)..earlier], seen) {
            Some(missed) => format!("{missed}\n\n{text}"),
            None => text.to_string(),
        }
    }

    fn one_run(
        &mut self,
        opening: &str,
        resume: Option<&str>,
        cancel: &Cancel,
        sink: &mut dyn FnMut(LoopEvent),
    ) -> io::Result<TurnResult> {
        let (requests, taken) = mpsc::channel();
        let endpoint = self.server.open(Arc::new(Desk { dispatch: self.dispatch.clone(), requests }))?;
        let cmd = prepare(&self.settings, &self.prompt.sections(), &endpoint, resume, false)?;
        let program = self.programs.spawn_duplex(&cmd)?;
        let result =
            Turn::new(program, taken, self.dispatch.clone(), &mut self.conversation, &self.inbox, cancel, sink)
                .run(opening);
        clean(&self.settings);
        Ok(result)
    }

    /// One run that compacts the program's session `id`.
    fn compact_run(&self, id: &str, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> io::Result<Compaction> {
        let (requests, _taken) = mpsc::channel();
        let endpoint = self.server.open(Arc::new(Desk { dispatch: self.dispatch.clone(), requests }))?;
        let cmd = prepare(&self.settings, &self.prompt.sections(), &endpoint, Some(id), true)?;
        let program = self.programs.spawn_duplex(&cmd);
        let result = program.map(|program| compact(program, cancel, sink));
        clean(&self.settings);
        result
    }
}

impl TurnRunner for ClaudeAgent {
    fn run_turn(&mut self, input: &str, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> TurnEnd {
        self.turns += 1;
        let turn = self.turns;
        sink(LoopEvent::TurnStarted { turn });
        let mut native = self.native.take().filter(|n| n.runner == self.settings.runner && n.holds(&self.conversation));
        let text = match self.context.context() {
            Some(context) => format!("{context}\n\n{input}"),
            None => input.to_string(),
        };
        let message = Message::user(text.clone());
        sink(LoopEvent::Appended { message: message.clone() });
        self.conversation.messages.push(message);

        let end = loop {
            if native.is_none() && self.conversation.messages.len() > 1 {
                sink(LoopEvent::Notice { text: NEW_SESSION.into() });
            }
            let seen = native.as_ref().map_or(0, |n| n.seen);
            let opening = self.opening(&text, seen);
            let resume = native.as_ref().map(|n| n.id.clone());
            match self.one_run(&opening, resume.as_deref(), cancel, sink) {
                Ok(run) if run.session_lost && resume.is_some() => native = None,
                Ok(run) => {
                    if let Some(id) = run.session {
                        let seen = self.conversation.messages.len();
                        let digest = self.conversation.digest(seen);
                        native = Some(Native { runner: self.settings.runner.clone(), id, seen, digest });
                    }
                    break run.end;
                }
                Err(e) => {
                    let error = CallError::Transport { message: format!("cannot run the program: {e}") };
                    break TurnEnd { reason: EndReason::Failed { error }, steps: 0, usage: Usage::default() };
                }
            }
        };
        self.native = native;
        sink(LoopEvent::TurnEnded { turn, end: end.clone() });
        end
    }

    /// The program's own session is compacted, which the next turn goes on from; the host's history stays whole. With
    /// no such session there is nothing to compact: the next turn starts one. A session found gone is let go.
    fn compact(&mut self, cancel: &Cancel, sink: &mut dyn FnMut(LoopEvent)) -> CompactOutcome {
        let Some(native) =
            self.native.clone().filter(|n| n.runner == self.settings.runner && n.holds(&self.conversation))
        else {
            return CompactOutcome::Nothing;
        };
        sink(LoopEvent::Compacting { reason: CompactReason::Manual });
        match self.compact_run(&native.id, cancel, sink) {
            Ok(run) => {
                if run.session_lost {
                    self.native = None;
                } else if let (Some(id), Some(kept)) = (run.session, self.native.as_mut()) {
                    kept.id = id;
                }
                run.outcome
            }
            Err(e) => {
                let error = format!("cannot run the program: {e}");
                sink(LoopEvent::CompactFailed { reason: CompactReason::Manual, error });
                CompactOutcome::Failed
            }
        }
    }

    fn inbox(&self) -> Inbox {
        self.inbox.clone()
    }

    fn conversation(&self) -> &Conversation {
        &self.conversation
    }

    fn restore(&mut self, conversation: Conversation, native: Option<Native>) {
        self.conversation = conversation.paired();
        self.native = native;
    }

    fn native(&self) -> Option<Native> {
        self.native.clone()
    }
}
