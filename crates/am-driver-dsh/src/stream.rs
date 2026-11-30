//! `dsh headless --json` events as events: text and thinking, each tool call under the [`am_backend_proto::Tool`]
//! name, each model step's usage as one call; the final answer and reason make the report, with a record in Claude
//! Code's `result` shape as its `raw` (DSH prices nothing).

use am_backend_process::StreamParser;
use am_backend_proto::{Event, Exit, Report, Usage, UsageTally};
use serde_json::{json, Map, Value};

/// DSH's tool names as [`am_backend_proto::Tool`] names.
#[must_use]
pub fn tool_name(tool: &str) -> &str {
    match tool {
        "read" | "read_image" => "Read",
        "write" => "Write",
        "edit" | "str_replace_editor" | "apply_patch" => "Edit",
        "grep" => "Grep",
        "glob" => "Glob",
        "bash" => "Bash",
        "web_search" => "WebSearch",
        "web_fetch" => "WebFetch",
        other => other,
    }
}

/// The parser of one run's stdout.
#[derive(Debug, Clone, Default)]
pub struct DshStream {
    model: String,
    calls: usize,
    steps: u32,
    total: Usage,
    /// `final`: (completed, answer or error)
    end: Option<(bool, String)>,
    error: Option<String>,
}

impl DshStream {
    /// A parser for a run on `model`.
    #[must_use]
    pub fn new(model: &str) -> DshStream {
        DshStream { model: model.to_string(), ..DshStream::default() }
    }

    fn usage(&mut self, u: &Value) -> Event {
        let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
        let usage = Usage {
            input: n("inputTokens"),
            output: n("outputTokens"),
            cache_read: n("cacheReadTokens"),
            cache_write: n("cacheWriteTokens"),
        };
        self.total = self.total.plus(usage);
        self.calls += 1;
        Event::Usage { call: Some(format!("dsh-{}", self.calls)), model: Some(self.model.clone()), usage }
    }
}

fn reason_text(reason: &Value) -> String {
    reason["error"]["message"].as_str().or_else(|| reason["kind"].as_str()).unwrap_or("no terminal turn").to_string()
}

fn exit_text(exit: &Exit) -> String {
    match exit {
        Exit::TimedOut => "timed out".into(),
        Exit::Cancelled => "cancelled".into(),
        Exit::Code(c) => format!("dsh ended without a final event (exit {c})"),
        Exit::Signal(s) => format!("dsh was killed by signal {s}"),
        Exit::Crashed(why) => why.clone(),
    }
}

impl StreamParser for DshStream {
    fn line(&mut self, raw: &str, out: &mut dyn FnMut(Event)) {
        let Ok(ev) = serde_json::from_str::<Value>(raw) else { return };
        let text = |k: &str| ev[k].as_str().unwrap_or_default().to_string();
        match ev["type"].as_str() {
            Some("text") => out(Event::Text { text: text("text") }),
            Some("thinking") => out(Event::Thinking { text: text("text") }),
            Some("tool_call") => {
                let tool = tool_name(ev["tool"].as_str().unwrap_or("?")).to_string();
                let mut input = ev["input"].clone();
                // str_replace_editor names its file `path`; readers of tool calls look for `file_path`
                if input.get("file_path").is_none() {
                    if let Some(p) = input.get("path").cloned() {
                        input["file_path"] = p;
                    }
                }
                out(Event::ToolCall { id: ev["callId"].as_str().map(str::to_string), name: tool, input });
            }
            Some("status") => match ev["phase"].as_str() {
                Some("step_start") => self.steps += 1,
                Some("step_end") if ev["usage"].is_object() => {
                    let usage = self.usage(&ev["usage"]);
                    out(usage);
                }
                _ => {}
            },
            Some("final") => {
                let completed = ev["reason"]["kind"].as_str() == Some("completed");
                let answer = if completed { text("text") } else { reason_text(&ev["reason"]) };
                self.end = Some((completed, answer));
            }
            Some("error") => self.error = Some(text("message")),
            _ => {}
        }
    }

    fn finish(&mut self, exit: Exit, _usage: &UsageTally) -> Report {
        let (completed, answer) =
            self.end.clone().unwrap_or_else(|| (false, self.error.clone().unwrap_or_else(|| exit_text(&exit))));
        let ok = completed && exit == Exit::Code(0);
        let t = self.total;
        let mut model_usage = Map::new();
        if t.total() > 0 {
            model_usage.insert(
                self.model.clone(),
                json!({"inputTokens": t.input, "outputTokens": t.output,
                       "cacheReadInputTokens": t.cache_read, "cacheCreationInputTokens": t.cache_write}),
            );
        }
        let raw = json!({
            "type": "result",
            "subtype": if ok { "success" } else { "error_during_execution" },
            "is_error": !ok,
            "result": answer,
            "num_turns": self.steps,
            "usage": {"input_tokens": t.input, "output_tokens": t.output,
                      "cache_read_input_tokens": t.cache_read, "cache_creation_input_tokens": t.cache_write},
            "modelUsage": model_usage,
        });
        let mut report = Report::new(exit);
        report.error = (!completed).then_some(answer);
        report.turns = Some(self.steps);
        report.usage = t;
        report.model = Some(self.model.clone());
        report.raw = Some(raw);
        report
    }
}
