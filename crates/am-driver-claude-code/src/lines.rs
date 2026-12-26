//! Claude Code's `stream-json` lines one by one, for a caller that follows a conversation while it runs: messages as
//! they open, stream and close, messages of ours it has read, its account's limits, and how a turn ended. A one-shot
//! run needs only [`crate::stream::ClaudeStream`].

use am_backend_proto::{Event, Usage};
use serde_json::Value;

use crate::stream::{result_text, retry, usage_of};
use crate::text_of;

/// One line, as far as a conversation needs it.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    /// The session runs under this id.
    Session {
        /// The program's id of it.
        id: String,
    },
    /// The model began a message.
    MessageStarted {
        /// The model that answers.
        model: Option<String>,
    },
    /// A piece of the message being written.
    Delta(Event),
    /// A whole block of the message being written: text already streamed as pieces, or a tool call.
    Block(Block),
    /// The model said why it stopped and what the call cost.
    MessageUsage {
        /// The call's token counts.
        usage: Usage,
        /// `end_turn`, `tool_use`, `max_tokens`…; none when it was cut.
        stop: Option<String>,
    },
    /// The message is complete.
    MessageEnded,
    /// A tool call has its result, from our tools or from the program itself.
    ToolResult {
        /// The call.
        id: String,
        /// It failed or was refused.
        error: bool,
        /// The text the model reads.
        text: String,
    },
    /// The model reads this message of ours from here on.
    Read {
        /// The id we sent it under.
        uuid: String,
    },
    /// The program is done with this message of ours.
    Settled {
        /// The id we sent it under.
        uuid: String,
    },
    /// The program waits to send a failed request again.
    Retry(Event),
    /// The state of the account's usage limit.
    Limit(Limit),
    /// The program shortened the conversation to fit the model's context.
    Compacted {
        /// The person asked for it, rather than the context running full.
        manual: bool,
        /// The tokens it held before.
        before: Option<u64>,
    },
    /// The model's service refused, with the program's word for why (`rate_limit`, `authentication_failed`…).
    Refused {
        /// The word.
        kind: String,
    },
    /// The turn ended.
    Ended(Ended),
}

/// A block of a message.
#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    /// Text.
    Text(String),
    /// A tool call.
    Call {
        /// Its id.
        id: String,
        /// The tool, as the program names it.
        name: String,
        /// Its input.
        input: Value,
    },
}

/// An account's usage limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limit {
    /// Requests are refused until it resets.
    pub reached: bool,
    /// Which limit.
    pub kind: Option<String>,
    /// When it resets, in seconds since the Unix epoch.
    pub resets_at: Option<i64>,
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    /// `success`, `error_max_turns`, `error_during_execution`…
    pub subtype: String,
    /// It ended in an error.
    pub error: bool,
    /// The result text, else what went wrong.
    pub text: String,
}

impl Ended {
    /// The session the run was to resume does not exist.
    #[must_use]
    pub fn session_lost(&self) -> bool {
        self.error && self.text.contains("No conversation found")
    }
}

fn string(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// What `raw` says, in order; nothing for a line that is no JSON object, is unknown, or belongs to a subagent.
#[must_use]
pub fn read(raw: &str) -> Vec<Line> {
    let Ok(msg) = serde_json::from_str::<Value>(raw) else { return Vec::new() };
    if string(&msg, "parent_tool_use_id").is_some() {
        return Vec::new();
    }
    match (msg.get("type").and_then(Value::as_str), msg.get("subtype").and_then(Value::as_str)) {
        (Some("system"), Some("init")) => {
            string(&msg, "session_id").map(|id| Line::Session { id }).into_iter().collect()
        }
        (Some("system"), Some("api_retry")) => vec![Line::Retry(retry(&msg))],
        (Some("system"), Some("compact_boundary")) => {
            let manual = msg.pointer("/compact_metadata/trigger").and_then(Value::as_str) == Some("manual");
            let before = msg.pointer("/compact_metadata/pre_tokens").and_then(Value::as_u64);
            vec![Line::Compacted { manual, before }]
        }
        (Some("stream_event"), _) => msg.get("event").and_then(streamed).into_iter().collect(),
        (Some("assistant"), _) => {
            let refused = string(&msg, "error").map(|kind| Line::Refused { kind });
            // a refusal comes as a message the program wrote itself; the model said nothing
            if refused.is_some() {
                return refused.into_iter().collect();
            }
            blocks(&msg).filter_map(block).map(Line::Block).collect()
        }
        (Some("user"), _) if msg.get("isReplay").and_then(Value::as_bool) == Some(true) => {
            string(&msg, "uuid").map(|uuid| Line::Read { uuid }).into_iter().collect()
        }
        (Some("user"), _) => blocks(&msg).filter_map(tool_result).collect(),
        (Some("command_lifecycle"), _) if msg.get("state").and_then(Value::as_str) == Some("completed") => {
            string(&msg, "command_uuid").map(|uuid| Line::Settled { uuid }).into_iter().collect()
        }
        (Some("rate_limit_event"), _) => {
            let info = msg.get("rate_limit_info").unwrap_or(&Value::Null);
            vec![Line::Limit(Limit {
                reached: info.get("status").and_then(Value::as_str) == Some("rejected"),
                kind: string(info, "rateLimitType"),
                resets_at: info.get("resetsAt").and_then(Value::as_i64),
            })]
        }
        (Some("result"), subtype) => vec![Line::Ended(ended(&msg, subtype))],
        _ => Vec::new(),
    }
}

fn blocks(msg: &Value) -> impl Iterator<Item = &Value> {
    msg.pointer("/message/content").and_then(Value::as_array).into_iter().flatten()
}

fn streamed(event: &Value) -> Option<Line> {
    match event.get("type").and_then(Value::as_str)? {
        "message_start" => Some(Line::MessageStarted { model: event.get("message").and_then(|m| string(m, "model")) }),
        "content_block_delta" => {
            let delta = event.get("delta")?;
            let text = |k: &str| string(delta, k);
            match delta.get("type").and_then(Value::as_str)? {
                "text_delta" => Some(Line::Delta(Event::Text { text: text("text")? })),
                "thinking_delta" => Some(Line::Delta(Event::Thinking { text: text("thinking")? })),
                _ => None,
            }
        }
        "message_delta" => Some(Line::MessageUsage {
            usage: event.get("usage").map_or_default(usage_of),
            stop: event.get("delta").and_then(|d| string(d, "stop_reason")),
        }),
        "message_stop" => Some(Line::MessageEnded),
        _ => None,
    }
}

fn block(b: &Value) -> Option<Block> {
    match b.get("type").and_then(Value::as_str)? {
        "text" => Some(Block::Text(string(b, "text")?)),
        "tool_use" => Some(Block::Call {
            id: string(b, "id")?,
            name: b.get("name").map_or_default(text_of),
            input: b.get("input").cloned().unwrap_or(Value::Null),
        }),
        _ => None,
    }
}

fn tool_result(b: &Value) -> Option<Line> {
    if b.get("type").and_then(Value::as_str) != Some("tool_result") {
        return None;
    }
    Some(Line::ToolResult {
        id: string(b, "tool_use_id")?,
        error: b.get("is_error").and_then(Value::as_bool).unwrap_or(false),
        text: result_text(b.get("content")),
    })
}

fn ended(msg: &Value, subtype: Option<&str>) -> Ended {
    let errors = msg.get("errors").and_then(Value::as_array).into_iter().flatten().map(text_of).collect::<Vec<_>>();
    Ended {
        subtype: subtype.unwrap_or_default().to_string(),
        error: msg.get("is_error").and_then(Value::as_bool).unwrap_or(false),
        text: string(msg, "result").unwrap_or_else(|| errors.join("; ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_used_up_limit_and_a_compaction_are_read() {
        // written from the program's documentation: neither can be recorded on demand
        let limit = r#"{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1800000000,"rateLimitType":"five_hour"}}"#;
        let want = Limit { reached: true, kind: Some("five_hour".into()), resets_at: Some(1_800_000_000) };
        assert_eq!(read(limit), [Line::Limit(want)]);
        let compact = r#"{"type":"system","subtype":"compact_boundary","compact_metadata":{"trigger":"auto","pre_tokens":160000}}"#;
        assert_eq!(read(compact), [Line::Compacted { manual: false, before: Some(160_000) }]);
        let asked = compact.replace("auto", "manual");
        assert_eq!(read(&asked), [Line::Compacted { manual: true, before: Some(160_000) }]);
        let refused =
            r#"{"type":"assistant","error":"rate_limit","message":{"content":[{"type":"text","text":"limit"}]}}"#;
        assert_eq!(read(refused), [Line::Refused { kind: "rate_limit".into() }]);
    }

    #[test]
    fn a_subagents_lines_and_unknown_ones_say_nothing() {
        let sub =
            r#"{"type":"assistant","parent_tool_use_id":"t1","message":{"content":[{"type":"text","text":"x"}]}}"#;
        assert_eq!(read(sub), []);
        assert_eq!(read(r#"{"type":"something_new"}"#), []);
        assert_eq!(read("not json"), []);
    }
}
