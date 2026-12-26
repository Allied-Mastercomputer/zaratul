//! One call to a model over an API: what the harness sends ([`ModelRequest`]), what comes back while it streams
//! ([`Event`]) and when it ends ([`CallEnd`]), and the port a client implements ([`ModelCall`]). The agent loop
//! drives a conversation through it; a driver adapts a provider's protocol to it. No IO.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::{Cancel, Event, Usage};

/// One named part of the system prompt. Sections keep their order; a client may mark a stable prefix of them for
/// the provider's prompt cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    /// What the section is, for logs and cache bookkeeping.
    pub name: String,
    /// Its text.
    pub text: String,
}

impl Section {
    /// A section named `name` holding `text`.
    #[must_use]
    pub fn new(name: impl Into<String>, text: impl Into<String>) -> Section {
        Section { name: name.into(), text: text.into() }
    }
}

/// A tool call the model asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// The provider's id, pairing the call with its result.
    pub id: String,
    /// The tool's name, as given in [`ToolSpec::name`].
    pub name: String,
    /// Its input, an object matching the tool's schema when the model behaves.
    pub input: Value,
}

/// What the model said in one call: text and the tool calls, in the order it gave them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    /// The text, every text chunk joined.
    pub text: String,
    /// The tool calls.
    pub calls: Vec<ToolCall>,
}

/// One message of a conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    /// The user's text.
    User {
        /// The text.
        text: String,
    },
    /// What the model replied.
    Assistant {
        /// The reply.
        #[serde(flatten)]
        reply: Reply,
    },
    /// A tool's answer to one call.
    ToolResult {
        /// The id of the call it answers.
        id: String,
        /// The tool failed or was refused.
        error: bool,
        /// Its output.
        text: String,
    },
}

impl Message {
    /// A user message.
    #[must_use]
    pub fn user(text: impl Into<String>) -> Message {
        Message::User { text: text.into() }
    }
}

/// A tool offered to the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// Its name, unique in the request.
    pub name: String,
    /// What it does and when to use it, for the model.
    pub description: String,
    /// The JSON Schema of its input.
    pub schema: Value,
}

/// How hard a reasoning model thinks before it answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effort {
    /// Little.
    Low,
    /// Some.
    Medium,
    /// Much.
    High,
}

impl Effort {
    /// Every effort, least first.
    pub const ALL: [Effort; 3] = [Effort::Low, Effort::Medium, Effort::High];

    /// The word a configuration file and a command line use.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
        }
    }
}

/// One model call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelRequest {
    /// The provider's model name.
    pub model: String,
    /// The system prompt, in sections.
    pub system: Vec<Section>,
    /// The conversation so far, oldest first.
    pub messages: Vec<Message>,
    /// The tools the model may call.
    pub tools: Vec<ToolSpec>,
    /// The most output tokens (`None`: the provider's default).
    pub max_tokens: Option<u32>,
    /// Thinking effort (`None`: the provider's default).
    pub thinking: Option<Effort>,
    /// The conversation's prompt-cache key: requests that share it share a cache, and gateways route them to the
    /// same provider (`None`: no key sent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_key: Option<String>,
}

impl ModelRequest {
    /// A request to `model` with no system prompt, messages or tools.
    #[must_use]
    pub fn new(model: impl Into<String>) -> ModelRequest {
        ModelRequest {
            model: model.into(),
            system: Vec::new(),
            messages: Vec::new(),
            tools: Vec::new(),
            max_tokens: None,
            thinking: None,
            cache_key: None,
        }
    }
}

/// Why a call ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// The model finished its turn.
    EndTurn,
    /// The model waits for its tool calls' results.
    ToolUse,
    /// The output hit the token limit.
    MaxTokens,
    /// Another reason, as the provider named it (a content filter, say).
    Other(String),
}

/// How a call ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallEnd {
    /// What the model said.
    pub reply: Reply,
    /// Why it stopped.
    pub stop: Stop,
    /// The call's token counts.
    pub usage: Usage,
    /// The model that answered, as the provider named it.
    pub model: String,
    /// The provider that served the call, when a gateway names it (`OpenRouter`'s `provider`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

/// Why a call failed.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CallError {
    /// The provider answered with an error status.
    #[error("{code} {body}")]
    Status {
        /// The HTTP status.
        code: u16,
        /// The provider's body.
        body: String,
    },
    /// No answer: the connection failed, broke or timed out.
    #[error("transport: {message}")]
    Transport {
        /// What failed.
        message: String,
    },
    /// The credentials are missing or refused.
    #[error("auth: {message}")]
    Auth {
        /// What is wrong.
        message: String,
    },
    /// The account's usage limit is reached; nothing goes through until it resets.
    #[error("usage limit reached: {message}")]
    Quota {
        /// Which limit, as the provider names it.
        message: String,
        /// When it resets, in seconds since the Unix epoch, when the provider says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resets_at: Option<i64>,
    },
    /// The request is larger than the model's context window; a shorter conversation may get through.
    #[error("context full: {message}")]
    ContextFull {
        /// The provider's words.
        message: String,
    },
    /// The provider's answer could not be read.
    #[error("protocol: {message}")]
    Protocol {
        /// What could not be read.
        message: String,
    },
    /// The call was cancelled.
    #[error("cancelled")]
    Cancelled,
}

impl CallError {
    /// Whether sending the same request again may succeed: a rate limit, an overloaded or failing server, a
    /// broken connection.
    #[must_use]
    pub fn retryable(&self) -> bool {
        match self {
            CallError::Status { code, .. } => *code == 408 || *code == 429 || *code >= 500,
            CallError::Transport { .. } => true,
            CallError::Auth { .. }
            | CallError::Quota { .. }
            | CallError::ContextFull { .. }
            | CallError::Protocol { .. }
            | CallError::Cancelled => false,
        }
    }

    /// Whether a provider's error `text` says the request did not fit the model's context window, in the words
    /// providers use for it.
    #[must_use]
    pub fn says_context_full(text: &str) -> bool {
        let text = text.to_lowercase();
        CONTEXT_FULL.iter().any(|phrase| text.contains(phrase))
    }
}

/// What providers say when a request does not fit the model's context window.
const CONTEXT_FULL: &[&str] = &[
    "context_length_exceeded",
    "prompt is too long",
    "prompt too long",
    "input is too long for",
    "exceeds the context window",
    "maximum context length",
    "context window exceeds limit",
    "exceeds the available context size",
    "greater than the context length",
    "longer than the model's context length",
    "exceeds the model's context limit",
    "input tokens exceed",
    "context length is only",
];

/// A model reached over an API. A call reports [`Event::Text`], [`Event::Thinking`] and [`Event::ToolCall`]
/// (with its id) as they stream, and [`Event::Retry`] before sending again; its usage comes in [`CallEnd`]. It
/// returns [`CallError::Cancelled`] soon after `cancel` is set. Blocking: a client keeps any async runtime inside.
pub trait ModelCall: Send + Sync {
    /// Send `request` and stream the answer to `sink`.
    fn call(&self, request: &ModelRequest, cancel: &Cancel, sink: &mut dyn FnMut(Event)) -> Result<CallEnd, CallError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_context_is_known_by_the_providers_words_and_not_sent_again_as_is() {
        assert!(CallError::says_context_full(r#"{"error":{"code":"context_length_exceeded"}}"#));
        assert!(CallError::says_context_full("400 prompt is too long: 210000 tokens > 200000 maximum"));
        assert!(CallError::says_context_full("This model's maximum context length is 128000 tokens."));
        assert!(!CallError::says_context_full("rate limit reached, try again"));
        assert!(!CallError::ContextFull { message: String::new() }.retryable());
    }

    #[test]
    fn messages_serialise_by_role() {
        let m = Message::Assistant {
            reply: Reply {
                text: "ok".into(),
                calls: vec![ToolCall { id: "c1".into(), name: "read".into(), input: serde_json::json!({}) }],
            },
        };
        let json = serde_json::to_string(&m).unwrap();
        assert_eq!(json, r#"{"role":"assistant","text":"ok","calls":[{"id":"c1","name":"read","input":{}}]}"#);
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), m);
    }

    #[test]
    fn rate_limits_and_server_errors_are_retryable() {
        let status = |code| CallError::Status { code, body: String::new() };
        assert!(status(429).retryable());
        assert!(status(503).retryable());
        assert!(!status(400).retryable());
        assert!(!status(404).retryable());
        assert!(CallError::Transport { message: "reset".into() }.retryable());
        assert!(!CallError::Cancelled.retryable());
        assert!(!CallError::Quota { message: "five hours".into(), resets_at: Some(1) }.retryable());
    }
}
