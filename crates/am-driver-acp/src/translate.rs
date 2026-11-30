//! ACP `session/update`s as events: message and thought chunks as text and thinking, tool calls under the
//! [`am_backend_proto::Tool`] name of their kind, a finished tool call as its result.

use am_backend_proto::{Event, Usage};
use serde_json::Value;

/// The [`am_backend_proto::Tool`] name of an ACP tool kind; the agent's title for any other.
#[must_use]
pub fn tool_name(call: &Value) -> String {
    let named = match call.get("kind").and_then(Value::as_str) {
        Some("read") => Some("Read"),
        Some("edit" | "delete" | "move") => Some("Edit"),
        Some("execute") => Some("Bash"),
        Some("search") => Some("Grep"),
        Some("fetch") => Some("WebFetch"),
        _ => None,
    };
    named.map_or_else(|| call.get("title").and_then(Value::as_str).unwrap_or("?").to_string(), str::to_string)
}

fn text_of(update: &Value) -> Option<String> {
    let content = update.get("content")?;
    (content.get("type").and_then(Value::as_str) == Some("text"))
        .then(|| content.get("text").and_then(Value::as_str).unwrap_or_default().to_string())
}

fn output_of(update: &Value) -> String {
    let blocks = update.get("content").and_then(Value::as_array);
    let text: Vec<&str> = blocks
        .into_iter()
        .flatten()
        .filter_map(|b| b.pointer("/content/text").or_else(|| b.get("text")).and_then(Value::as_str))
        .collect();
    if !text.is_empty() {
        return text.join("\n");
    }
    update.get("rawOutput").map_or_else(String::new, |v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
}

/// The events of one update.
#[must_use]
pub fn session_update(update: &Value) -> Vec<Event> {
    let id = || update.get("toolCallId").and_then(Value::as_str).map(str::to_string);
    match update.get("sessionUpdate").and_then(Value::as_str) {
        Some("agent_message_chunk") => text_of(update).map(|text| Event::Text { text }).into_iter().collect(),
        Some("agent_thought_chunk") => text_of(update).map(|text| Event::Thinking { text }).into_iter().collect(),
        Some("tool_call") => vec![Event::ToolCall {
            id: id(),
            name: tool_name(update),
            input: update.get("rawInput").cloned().unwrap_or(Value::Null),
        }],
        Some("tool_call_update") => match update.get("status").and_then(Value::as_str) {
            Some(status @ ("completed" | "failed")) => {
                vec![Event::ToolResult { id: id(), error: status == "failed", text: output_of(update) }]
            }
            _ => Vec::new(),
        },
        Some("usage_update") => {
            let n = |k: &str| update.pointer(&format!("/usage/{k}")).and_then(Value::as_u64).unwrap_or(0);
            let usage = Usage {
                input: n("inputTokens"),
                output: n("outputTokens"),
                cache_read: n("cachedReadTokens"),
                cache_write: n("cachedWriteTokens"),
            };
            vec![Event::Usage { call: None, model: None, usage }]
        }
        _ => Vec::new(),
    }
}
