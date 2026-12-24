//! Claude Code's `stream-json` lines as events: each `assistant` message's blocks in order (text, thinking, tool
//! calls), then its usage under the message id; `user` messages' tool results; the last `result` object is the
//! run's own record.

use am_backend_process::StreamParser;
use am_backend_proto::{Event, Exit, Report, ResumeToken, Usage, UsageTally};
use serde_json::{Map, Value};

use crate::{text_of, truthy};

/// The parser of one run's stdout.
#[derive(Debug, Clone, Default)]
pub struct ClaudeStream {
    result: Option<Value>,
    model: Option<String>,
}

/// A stream-json usage object as counts.
#[must_use]
pub fn usage_of(u: &Value) -> Usage {
    let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
    Usage {
        input: n("input_tokens"),
        output: n("output_tokens"),
        cache_read: n("cache_read_input_tokens"),
        cache_write: n("cache_creation_input_tokens"),
    }
}

pub(crate) fn result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => {
            blocks.iter().filter_map(|b| b.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n")
        }
        _ => String::new(),
    }
}

impl ClaudeStream {
    fn assistant(&mut self, msg: &Value, out: &mut dyn FnMut(Event)) {
        let empty = Value::Object(Map::new());
        let body = msg.get("message").filter(|b| truthy(b)).unwrap_or(&empty);
        for block in body.get("content").and_then(Value::as_array).into_iter().flatten() {
            let text = |k: &str| block.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
            match block.get("type").and_then(Value::as_str) {
                Some("tool_use") => out(Event::ToolCall {
                    id: block.get("id").and_then(Value::as_str).map(str::to_string),
                    name: block.get("name").map_or_else(|| "?".to_string(), text_of),
                    input: block.get("input").cloned().unwrap_or(Value::Null),
                }),
                Some("text") => out(Event::Text { text: text("text") }),
                Some("thinking") => out(Event::Thinking { text: text("thinking") }),
                _ => {}
            }
        }
        if let Some(u) = body.get("usage").filter(|u| truthy(u)) {
            let model = body.get("model").and_then(Value::as_str).map(str::to_string);
            if model.is_some() {
                self.model.clone_from(&model);
            }
            out(Event::Usage { call: body.get("id").filter(|v| truthy(v)).map(text_of), model, usage: usage_of(u) });
        }
    }
}

fn tool_results(msg: &Value, out: &mut dyn FnMut(Event)) {
    let blocks = msg.get("message").and_then(|m| m.get("content")).and_then(Value::as_array);
    for block in blocks.into_iter().flatten() {
        if block.get("type").and_then(Value::as_str) == Some("tool_result") {
            out(Event::ToolResult {
                id: block.get("tool_use_id").and_then(Value::as_str).map(str::to_string),
                error: block.get("is_error").and_then(Value::as_bool).unwrap_or(false),
                text: result_text(block.get("content")),
            });
        }
    }
}

/// A `system` / `api_retry` line: Claude Code waits to send a failed API request again.
pub(crate) fn retry(msg: &Value) -> Event {
    let n = |k: &str| msg.get(k).and_then(Value::as_u64);
    let status = n("error_status").map(|s| s.to_string());
    let error = msg.get("error").and_then(Value::as_str).map(str::to_string);
    let why = [status, error].into_iter().flatten().collect::<Vec<_>>().join(" ");
    Event::Retry {
        attempt: n("attempt").and_then(|a| u32::try_from(a).ok()).unwrap_or(1),
        of: n("max_retries").and_then(|a| u32::try_from(a).ok()),
        delay_ms: n("retry_delay_ms").unwrap_or(0),
        why,
    }
}

impl StreamParser for ClaudeStream {
    fn line(&mut self, raw: &str, out: &mut dyn FnMut(Event)) {
        let Ok(msg) = serde_json::from_str::<Value>(raw) else { return };
        if !msg.is_object() {
            return;
        }
        match msg.get("type").and_then(Value::as_str) {
            Some("result") => self.result = Some(msg),
            Some("assistant") => self.assistant(&msg, out),
            Some("user") => tool_results(&msg, out),
            Some("system") if msg.get("subtype").and_then(Value::as_str) == Some("api_retry") => out(retry(&msg)),
            _ => {}
        }
    }

    fn finish(&mut self, exit: Exit, usage: &UsageTally) -> Report {
        let mut report = Report::new(exit);
        report.model.clone_from(&self.model);
        report.usage = usage.total();
        if let Some(result) = self.result.take() {
            report.turns = result.get("num_turns").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
            report.cost_usd = result.get("total_cost_usd").and_then(Value::as_f64);
            if result.get("is_error").and_then(Value::as_bool) == Some(true) {
                let why = result.get("result").and_then(Value::as_str).filter(|s| !s.is_empty());
                let subtype = result.get("subtype").and_then(Value::as_str).unwrap_or("error");
                report.error = Some(why.unwrap_or(subtype).to_string());
            }
            report.resume = result
                .get("session_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| ResumeToken(s.into()));
            report.raw = Some(result);
        }
        report
    }
}
