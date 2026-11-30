//! The client side of one ACP run as a state machine with no IO: feed it each message the agent sends, write
//! what it returns, stop when it says the run is done.

use std::path::Path;

use am_backend_proto::Event;
use serde_json::{json, Value};

use crate::permission::{Decision, PermissionResolver};
use crate::translate::session_update;

const INIT: u64 = 1;
const SESSION: u64 = 2;
const MODEL: u64 = 3;
const PROMPT: u64 = 4;

/// The model value meaning "whatever the agent uses".
pub const DEFAULT_MODEL: &str = "default";

/// Where the run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// `initialize` sent.
    Initializing,
    /// `session/new` or `session/load` sent; a load replays history, which is not this run's.
    Opening,
    /// `session/set_model` sent.
    SettingModel,
    /// `session/prompt` sent; updates are this run's.
    Prompting,
    /// Over.
    Done,
}

/// How a run ended on the protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The prompt's `stopReason`.
    Stopped(String),
    /// A request failed or the agent cannot do what the run asks (the reason).
    Failed(String),
}

/// What one message from the agent led to.
#[derive(Debug, Default)]
pub struct Step {
    /// Events for the harness.
    pub events: Vec<Event>,
    /// Messages to write to the agent, in order.
    pub writes: Vec<Value>,
    /// The run is over.
    pub done: Option<Outcome>,
}

/// One run's protocol state.
pub struct AcpRun<'r> {
    phase: Phase,
    prompt: String,
    cwd: String,
    model: String,
    resume: Option<String>,
    can_load: bool,
    session: Option<String>,
    resolver: &'r dyn PermissionResolver,
}

impl std::fmt::Debug for AcpRun<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpRun").field("phase", &self.phase).field("session", &self.session).finish_non_exhaustive()
    }
}

fn request(id: u64, method: &str, params: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn rpc_error(message: &Value) -> Option<String> {
    let e = message.get("error")?;
    Some(e.get("message").and_then(Value::as_str).map_or_else(|| e.to_string(), str::to_string))
}

impl<'r> AcpRun<'r> {
    /// A run of `prompt` in `cwd` on `model` (`default`: the agent's own), resuming session `resume` when given.
    #[must_use]
    pub fn new(
        prompt: &str,
        cwd: &Path,
        model: &str,
        resume: Option<String>,
        resolver: &'r dyn PermissionResolver,
    ) -> AcpRun<'r> {
        AcpRun {
            phase: Phase::Initializing,
            prompt: prompt.to_string(),
            cwd: cwd.display().to_string(),
            model: model.to_string(),
            resume,
            can_load: false,
            session: None,
            resolver,
        }
    }

    /// Where the run is.
    #[must_use]
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The agent's session id, once open.
    #[must_use]
    pub fn session_id(&self) -> Option<String> {
        self.session.clone()
    }

    /// Whether the agent can load a session later (its id is then a resume token).
    #[must_use]
    pub fn can_load(&self) -> bool {
        self.can_load
    }

    /// The first message: `initialize`, with no file system or terminal offered.
    pub fn start(&mut self) -> Vec<Value> {
        vec![request(
            INIT,
            "initialize",
            &json!({"protocolVersion": 1,
                   "clientCapabilities": {"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false}}),
        )]
    }

    /// The `session/cancel` notification once the prompt is out; `None` before (stop the agent instead).
    #[must_use]
    pub fn cancel(&self) -> Option<Value> {
        let session = self.session.as_ref()?;
        (self.phase == Phase::Prompting)
            .then(|| json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}))
    }

    fn fail(&mut self, step: &mut Step, why: String) {
        self.phase = Phase::Done;
        step.done = Some(Outcome::Failed(why));
    }

    fn prompt_message(&mut self) -> Value {
        self.phase = Phase::Prompting;
        let session = self.session.clone().unwrap_or_default();
        request(
            PROMPT,
            "session/prompt",
            &json!({"sessionId": session, "prompt": [{"type": "text", "text": self.prompt}]}),
        )
    }

    fn opened(&mut self, result: &Value, step: &mut Step) {
        let id = result.get("sessionId").and_then(Value::as_str).map(str::to_string).or_else(|| self.resume.clone());
        let Some(id) = id else {
            return self.fail(step, "session/new returned no sessionId".into());
        };
        self.session = Some(id.clone());
        let models = result.get("models");
        let current = models.and_then(|m| m.get("currentModelId")).and_then(Value::as_str);
        if self.model == DEFAULT_MODEL || current == Some(self.model.as_str()) {
            let p = self.prompt_message();
            step.writes.push(p);
            return;
        }
        let offered: Vec<&str> = models
            .and_then(|m| m.get("availableModels"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| m.get("modelId").and_then(Value::as_str))
            .collect();
        if offered.contains(&self.model.as_str()) {
            self.phase = Phase::SettingModel;
            step.writes.push(request(MODEL, "session/set_model", &json!({"sessionId": id, "modelId": self.model})));
        } else if offered.is_empty() {
            self.fail(step, format!("the agent offers no model choice; route it with model = \"{DEFAULT_MODEL}\""));
        } else {
            self.fail(step, format!("the agent does not offer model {} (offered: {})", self.model, offered.join(", ")));
        }
    }

    fn response(&mut self, id: u64, message: &Value, step: &mut Step) {
        if let Some(why) = rpc_error(message) {
            return self.fail(step, why);
        }
        let result = message.get("result").cloned().unwrap_or(Value::Null);
        match id {
            INIT => {
                self.can_load = result.pointer("/agentCapabilities/loadSession").and_then(Value::as_bool) == Some(true);
                self.phase = Phase::Opening;
                let mut params = json!({"cwd": self.cwd, "mcpServers": []});
                let method = match &self.resume {
                    Some(session) if self.can_load => {
                        params["sessionId"] = json!(session);
                        "session/load"
                    }
                    _ => {
                        self.resume = None;
                        "session/new"
                    }
                };
                step.writes.push(request(SESSION, method, &params));
            }
            SESSION => self.opened(&result, step),
            MODEL => {
                let p = self.prompt_message();
                step.writes.push(p);
            }
            PROMPT => {
                self.phase = Phase::Done;
                let reason = result.get("stopReason").and_then(Value::as_str).unwrap_or("end_turn");
                step.done = Some(Outcome::Stopped(reason.to_string()));
            }
            _ => {}
        }
    }

    fn agent_request(&self, message: &Value, step: &mut Step) {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        if method != "session/request_permission" {
            step.writes.push(json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": format!("{method} is not offered by this client")}}));
            return;
        }
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let call = params.get("toolCall").cloned().unwrap_or(Value::Null);
        let decision = self.resolver.decide(&call);
        let options = params.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
        let wanted: &[&str] = match decision {
            Decision::Allow => &["allow_once"],
            Decision::Deny(_) => &["reject_once", "reject_always"],
        };
        let chosen = wanted
            .iter()
            .find_map(|kind| options.iter().find(|o| o.get("kind").and_then(Value::as_str) == Some(kind)))
            .and_then(|o| o.get("optionId").cloned());
        let outcome = match chosen {
            Some(option) => json!({"outcome": "selected", "optionId": option}),
            None => json!({"outcome": "cancelled"}),
        };
        step.writes.push(json!({"jsonrpc": "2.0", "id": id, "result": {"outcome": outcome}}));
        if let Decision::Deny(why) = decision {
            let tool = call.get("title").and_then(Value::as_str).unwrap_or("a tool");
            step.events.push(Event::ToolResult { id: None, error: true, text: format!("refused {tool}: {why}") });
        }
    }

    /// Take one message from the agent.
    pub fn push(&mut self, message: &Value) -> Step {
        let mut step = Step::default();
        let is_response = message.get("result").is_some() || message.get("error").is_some();
        match (message.get("id").and_then(Value::as_u64), is_response) {
            (Some(id), true) => self.response(id, message, &mut step),
            (_, false) if message.get("method").is_some() && message.get("id").is_some() => {
                self.agent_request(message, &mut step);
            }
            _ => {
                if message.get("method").and_then(Value::as_str) == Some("session/update")
                    && self.phase == Phase::Prompting
                {
                    step.events.extend(session_update(message.pointer("/params/update").unwrap_or(&Value::Null)));
                }
            }
        }
        step
    }
}
