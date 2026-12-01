//! What a run reports while it goes: text, thinking, tool calls and results, usage per model call.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Token counts of one model call; zero where the program reports nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Fresh input tokens.
    pub input: u64,
    /// Output tokens.
    pub output: u64,
    /// Input tokens read from the prompt cache.
    pub cache_read: u64,
    /// Input tokens written to the prompt cache.
    pub cache_write: u64,
}

impl Usage {
    /// Every token counted.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_read + self.cache_write
    }

    /// The sum of two counts.
    #[must_use]
    pub fn plus(self, other: Usage) -> Usage {
        Usage {
            input: self.input + other.input,
            output: self.output + other.output,
            cache_read: self.cache_read + other.cache_read,
            cache_write: self.cache_write + other.cache_write,
        }
    }
}

/// One thing a running run did, in the order the program reported it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// Assistant text.
    Text {
        /// The text.
        text: String,
    },
    /// Assistant thinking.
    Thinking {
        /// The text.
        text: String,
    },
    /// A tool call: the [`crate::Tool`] name when the program's tool maps onto one, else the program's own name.
    ToolCall {
        /// The program's id for the call, pairing it with its result.
        id: Option<String>,
        /// The tool.
        name: String,
        /// Its input as the program gave it.
        input: Value,
    },
    /// A tool's answer.
    ToolResult {
        /// The id of the call it answers.
        id: Option<String>,
        /// The tool failed or was refused.
        error: bool,
        /// Its output.
        text: String,
    },
    /// The usage of one model call. A call reported again under the same `call` id replaces its earlier usage;
    /// `call: None` is a call of its own.
    Usage {
        /// The program's id for the call.
        call: Option<String>,
        /// The model that answered.
        model: Option<String>,
        /// The counts.
        usage: Usage,
    },
    /// The program waits to send a failed model request again (a rate limit, a dropped connection, a server error);
    /// the run goes on after the wait.
    Retry {
        /// Which retry of the request this is, from 1.
        attempt: u32,
        /// How many retries the program allows (`None`: no limit).
        of: Option<u32>,
        /// The wait before it, in milliseconds.
        delay_ms: u64,
        /// What failed, as the program reports it.
        why: String,
    },
}

impl Event {
    /// A retry line for people: `retry 3/5 in 12s: 429 rate limited`.
    #[must_use]
    pub fn retry_line(attempt: u32, of: Option<u32>, delay_ms: u64, why: &str) -> String {
        let of = of.map_or_else(String::new, |n| format!("/{n}"));
        let secs = delay_ms.div_ceil(1000);
        if why.is_empty() {
            format!("retry {attempt}{of} in {secs}s")
        } else {
            format!("retry {attempt}{of} in {secs}s: {why}")
        }
    }
}

/// The usage of a run so far, folded from its events: a call id seen again replaces its earlier counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageTally {
    by_call: BTreeMap<String, Usage>,
    anonymous: Usage,
    calls: u32,
}

impl UsageTally {
    /// Count `usage` of the call `call`.
    pub fn record(&mut self, call: Option<&str>, usage: Usage) {
        if let Some(id) = call {
            if self.by_call.insert(id.to_string(), usage).is_none() {
                self.calls += 1;
            }
        } else {
            self.anonymous = self.anonymous.plus(usage);
            self.calls += 1;
        }
    }

    /// Count the usage `event` carries, if any.
    pub fn observe(&mut self, event: &Event) {
        if let Event::Usage { call, usage, .. } = event {
            self.record(call.as_deref(), *usage);
        }
    }

    /// The counts of every call.
    #[must_use]
    pub fn total(&self) -> Usage {
        self.by_call.values().fold(self.anonymous, |sum, u| sum.plus(*u))
    }

    /// How many model calls were counted.
    #[must_use]
    pub fn calls(&self) -> u32 {
        self.calls
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(input: u64) -> Usage {
        Usage { input, ..Usage::default() }
    }

    #[test]
    fn a_repeated_call_replaces_its_usage() {
        let mut t = UsageTally::default();
        t.record(Some("a"), u(10));
        t.record(Some("a"), u(15));
        t.record(None, u(1));
        t.record(None, u(2));
        assert_eq!(t.total().input, 18);
        assert_eq!(t.calls(), 3);
    }

    #[test]
    fn a_retry_reads_as_one_line() {
        assert_eq!(Event::retry_line(3, Some(5), 11_200, "429 rate limited"), "retry 3/5 in 12s: 429 rate limited");
        assert_eq!(Event::retry_line(7, None, 60_000, ""), "retry 7 in 60s");
    }

    #[test]
    fn events_serialise_tagged() {
        let e = Event::Text { text: "hi".into() };
        let json = serde_json::to_string(&e).unwrap();
        assert_eq!(json, r#"{"type":"text","text":"hi"}"#);
        assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), e);
    }
}
