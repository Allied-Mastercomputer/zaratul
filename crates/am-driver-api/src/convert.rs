//! Our types to genai's and back; the only module that names genai's chat types.

use std::time::Duration;

use am_backend_proto::{CallError, Effort, Message, ModelRequest, Stop, ToolCall, Usage};
use genai::chat::{
    CacheControl, ChatMessage, ChatOptions, ChatRequest, ContentPart, MessageContent, ReasoningEffort, StopReason,
    Tool, ToolResponse,
};
use serde_json::json;

use crate::settings::{ApiSettings, Protocol};

/// The longest provider body kept in an error.
const BODY_LIMIT: usize = 2000;

/// The genai request and options of `request`, sent to an instance with `settings`.
pub(crate) fn request(request: &ModelRequest, settings: &ApiSettings) -> (ChatRequest, ChatOptions) {
    let messages: Vec<ChatMessage> = request.messages.iter().map(message).collect();
    let mut chat = ChatRequest::new(messages);
    if !request.system.is_empty() {
        let system: Vec<&str> = request.system.iter().map(|s| s.text.as_str()).collect();
        chat = chat.with_system(system.join("\n\n"));
    }
    if !request.tools.is_empty() {
        chat =
            chat.with_tools(request.tools.iter().map(|t| {
                Tool::new(t.name.clone()).with_description(t.description.clone()).with_schema(t.schema.clone())
            }));
    }
    let mut options = ChatOptions::default()
        .with_capture_usage(true)
        .with_capture_content(true)
        .with_capture_tool_calls(true)
        .with_capture_reasoning_content(true);
    if let Some(max) = request.max_tokens {
        options = options.with_max_tokens(max);
    }
    if let Some(effort) = request.thinking {
        options = options.with_reasoning_effort(match effort {
            Effort::Low => ReasoningEffort::Low,
            Effort::Medium => ReasoningEffort::Medium,
            Effort::High => ReasoningEffort::High,
        });
    }
    if let Some(key) = &request.cache_key {
        options = options.with_prompt_cache_key(key.clone());
    }
    if settings.cache_control {
        options = match settings.protocol {
            Protocol::Anthropic => options.with_cache_control(CacheControl::Ephemeral),
            // the gateway's own top-level field; it moves the breakpoint forward as the conversation grows
            Protocol::OpenAi => options.with_extra_body(json!({"cache_control": {"type": "ephemeral"}})),
        };
    }
    (chat, options)
}

fn message(m: &Message) -> ChatMessage {
    match m {
        Message::User { text } => ChatMessage::user(text.clone()),
        Message::Assistant { reply } => {
            let mut parts = Vec::new();
            if !reply.text.is_empty() {
                parts.push(ContentPart::from_text(reply.text.clone()));
            }
            parts.extend(reply.calls.iter().map(|c| {
                ContentPart::ToolCall(genai::chat::ToolCall {
                    call_id: c.id.clone(),
                    fn_name: c.name.clone(),
                    fn_arguments: c.input.clone(),
                    thought_signatures: None,
                })
            }));
            ChatMessage::assistant(MessageContent::from_parts(parts))
        }
        Message::ToolResult { id, error, text } => {
            let content = if *error { format!("Error: {text}") } else { text.clone() };
            ChatMessage::from(ToolResponse::new(id.clone(), content))
        }
    }
}

/// Our tool call of genai's.
pub(crate) fn tool_call(call: genai::chat::ToolCall) -> ToolCall {
    ToolCall { id: call.call_id, name: call.fn_name, input: call.fn_arguments }
}

fn count(n: Option<i32>) -> u64 {
    n.and_then(|n| u64::try_from(n).ok()).unwrap_or(0)
}

/// Our counts of genai's usage, whose prompt tokens include the cached ones.
pub(crate) fn usage(u: &genai::chat::Usage) -> Usage {
    let details = u.prompt_tokens_details.as_ref();
    let cache_read = count(details.and_then(|d| d.cached_tokens));
    let cache_write = count(details.and_then(|d| d.cache_creation_tokens));
    Usage {
        input: count(u.prompt_tokens).saturating_sub(cache_read + cache_write),
        output: count(u.completion_tokens),
        cache_read,
        cache_write,
    }
}

/// Why the call stopped; without a reason, tool calls mean tool use.
pub(crate) fn stop(reason: Option<&StopReason>, has_calls: bool) -> Stop {
    match reason {
        Some(StopReason::ToolCall(_)) => Stop::ToolUse,
        Some(StopReason::MaxTokens(_)) => Stop::MaxTokens,
        Some(StopReason::ContentFilter(r) | StopReason::Other(r)) => Stop::Other(r.clone()),
        Some(StopReason::Completed(_) | StopReason::StopSequence(_)) | None if has_calls => Stop::ToolUse,
        Some(StopReason::Completed(_) | StopReason::StopSequence(_)) | None => Stop::EndTurn,
    }
}

/// Our error of genai's, with the wait the provider asked for, if any.
pub(crate) fn error(e: &genai::Error) -> (CallError, Option<Duration>) {
    // a failed status that arrives while the stream opens is boxed inside the stream error
    if let genai::Error::WebStream { error: inner, .. } = e {
        if let Some(inner) = inner.downcast_ref::<genai::Error>() {
            return error(inner);
        }
    }
    let retry_after = e.headers().and_then(|h| {
        let header = |name: &str| h.get(name).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<f64>().ok());
        header("retry-after-ms")
            .map(|ms| ms / 1000.0)
            .or_else(|| header("retry-after"))
            .and_then(|secs| (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs_f64(secs)))
    });
    let text = clip(&e.to_string());
    let error = match e {
        genai::Error::RequiresApiKey { .. } | genai::Error::NoAuthResolver { .. } | genai::Error::NoAuthData { .. } => {
            CallError::Auth { message: text }
        }
        _ => match e.status().map(|s| s.as_u16()) {
            Some(401 | 403) => CallError::Auth { message: text },
            Some(code) => CallError::Status { code, body: text },
            None if matches!(
                e,
                genai::Error::WebStream { .. }
                    | genai::Error::WebModelCall { .. }
                    | genai::Error::WebAdapterCall { .. }
            ) =>
            {
                CallError::Transport { message: text }
            }
            None => CallError::Protocol { message: text },
        },
    };
    // a throttle or a body over a byte cap is not a full context, whatever its words
    let full = match &error {
        CallError::Status { code, body } => *code != 429 && *code != 413 && CallError::says_context_full(body),
        CallError::Protocol { message } => CallError::says_context_full(message),
        _ => false,
    };
    let error = if full { CallError::ContextFull { message: error.to_string() } } else { error };
    (error, retry_after)
}

fn clip(s: &str) -> String {
    match s.char_indices().nth(BODY_LIMIT) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_backend_proto::{Reply, Section, ToolSpec};
    use serde_json::json;

    #[test]
    fn a_request_converts_with_its_history() {
        let mut r = ModelRequest::new("m");
        r.system = vec![Section::new("role", "You help."), Section::new("rules", "Be brief.")];
        r.messages = vec![
            Message::user("look it up"),
            Message::Assistant {
                reply: Reply {
                    text: "Looking.".into(),
                    calls: vec![ToolCall { id: "c1".into(), name: "lookup".into(), input: json!({"w": 1}) }],
                },
            },
            Message::ToolResult { id: "c1".into(), error: true, text: "no such word".into() },
        ];
        r.tools = vec![ToolSpec { name: "lookup".into(), description: "Look up.".into(), schema: json!({}) }];
        let (chat, options) = request(&r, &settings(Protocol::OpenAi, false));
        assert_eq!(chat.system.as_deref(), Some("You help.\n\nBe brief."));
        assert_eq!(options.prompt_cache_key, None);
        assert_eq!(options.extra_body, None);
        assert_eq!(chat.messages.len(), 3);
        assert_eq!(chat.tools.as_ref().map(Vec::len), Some(1));
        let calls = chat.messages[1].content.tool_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].call_id, "c1");
        let responses = chat.messages[2].content.tool_responses();
        assert_eq!(responses[0].content, "Error: no such word");
    }

    fn settings(protocol: Protocol, cache_control: bool) -> ApiSettings {
        ApiSettings { protocol, base_url: None, key_env: "K".into(), models: Vec::new(), cache_control }
    }

    #[test]
    fn the_cache_key_and_cache_control_reach_the_options() {
        let mut r = ModelRequest::new("m");
        r.cache_key = Some("book#agent".into());
        let (_, options) = request(&r, &settings(Protocol::OpenAi, true));
        assert_eq!(options.prompt_cache_key.as_deref(), Some("book#agent"));
        assert_eq!(options.extra_body, Some(json!({"cache_control": {"type": "ephemeral"}})));
        assert_eq!(options.cache_control, None);
        let (_, options) = request(&r, &settings(Protocol::Anthropic, true));
        assert_eq!(options.cache_control, Some(CacheControl::Ephemeral));
        assert_eq!(options.extra_body, None);
    }

    #[test]
    fn usage_splits_cached_tokens_out_of_the_prompt() {
        let u: genai::chat::Usage = serde_json::from_value(json!({
            "prompt_tokens": 10720, "completion_tokens": 5,
            "prompt_tokens_details": {"cached_tokens": 8768}
        }))
        .unwrap();
        assert_eq!(usage(&u), Usage { input: 1952, output: 5, cache_read: 8768, cache_write: 0 });
    }

    #[test]
    fn stop_reasons_map_and_tool_calls_imply_tool_use() {
        assert_eq!(stop(Some(&StopReason::from("length".to_string())), false), Stop::MaxTokens);
        assert_eq!(stop(Some(&StopReason::from("tool_calls".to_string())), true), Stop::ToolUse);
        assert_eq!(stop(Some(&StopReason::from("stop".to_string())), true), Stop::ToolUse);
        assert_eq!(stop(None, false), Stop::EndTurn);
    }
}
