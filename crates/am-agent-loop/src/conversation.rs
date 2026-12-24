//! The history a turn sends to the model.

use std::collections::BTreeSet;

use am_backend_proto::Message;
use serde::{Deserialize, Serialize};

use crate::OUTCOME_UNKNOWN;

/// The messages of an agent, oldest first. Serialisable, so a host can snapshot and restore it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    /// The messages.
    pub messages: Vec<Message>,
}

impl Conversation {
    /// The same with every tool call answered: a call without a result gets [`OUTCOME_UNKNOWN`] right after the
    /// results it has, and a result answering no earlier call is dropped. Providers refuse unpaired histories.
    #[must_use]
    pub fn paired(self) -> Conversation {
        let mut out: Vec<Message> = Vec::with_capacity(self.messages.len());
        let mut open: Vec<String> = Vec::new();
        let mut answered: BTreeSet<String> = BTreeSet::new();
        let close = |out: &mut Vec<Message>, open: &mut Vec<String>, answered: &mut BTreeSet<String>| {
            for id in open.drain(..) {
                if !answered.contains(&id) {
                    out.push(Message::ToolResult { id, error: true, text: OUTCOME_UNKNOWN.to_string() });
                }
            }
            answered.clear();
        };
        for message in self.messages {
            match message {
                Message::ToolResult { ref id, .. } => {
                    if open.contains(id) && answered.insert(id.clone()) {
                        out.push(message);
                    }
                }
                Message::Assistant { ref reply } => {
                    close(&mut out, &mut open, &mut answered);
                    open = reply.calls.iter().map(|c| c.id.clone()).collect();
                    out.push(message);
                }
                Message::User { .. } => {
                    close(&mut out, &mut open, &mut answered);
                    out.push(message);
                }
            }
        }
        close(&mut out, &mut open, &mut answered);
        Conversation { messages: out }
    }

    /// A short digest of the first `count` messages, the same on every machine and version (FNV-1a over their JSON).
    /// It tells whether a history was cut or changed; it is no protection against forgery.
    #[must_use]
    pub fn digest(&self, count: usize) -> String {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for message in self.messages.iter().take(count) {
            for byte in serde_json::to_vec(message).unwrap_or_default().into_iter().chain([b'\n']) {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        format!("{hash:016x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Native;
    use am_backend_proto::{Reply, ToolCall};
    use serde_json::json;

    fn calls(ids: &[&str]) -> Message {
        let calls = ids.iter().map(|id| ToolCall { id: (*id).into(), name: "t".into(), input: json!({}) }).collect();
        Message::Assistant { reply: Reply { text: String::new(), calls } }
    }

    fn result(id: &str) -> Message {
        Message::ToolResult { id: id.into(), error: false, text: "ok".into() }
    }

    #[test]
    fn unanswered_calls_get_an_unknown_outcome_and_strays_are_dropped() {
        let c = Conversation {
            messages: vec![
                result("stray"),
                Message::user("go"),
                calls(&["a", "b"]),
                result("b"),
                Message::user("next"),
                calls(&["c"]),
            ],
        }
        .paired();
        let unknown = Message::ToolResult { id: "a".into(), error: true, text: OUTCOME_UNKNOWN.into() };
        let unknown_c = Message::ToolResult { id: "c".into(), error: true, text: OUTCOME_UNKNOWN.into() };
        assert_eq!(
            c.messages,
            vec![
                Message::user("go"),
                calls(&["a", "b"]),
                result("b"),
                unknown,
                Message::user("next"),
                calls(&["c"]),
                unknown_c
            ]
        );
    }

    #[test]
    fn a_digest_covers_the_messages_counted() {
        let short = Conversation { messages: vec![Message::user("go")] };
        let long = Conversation { messages: vec![Message::user("go"), Message::user("on")] };
        assert_eq!(short.digest(1), long.digest(1));
        assert_ne!(long.digest(1), long.digest(2));
        assert_ne!(short.digest(1), Conversation { messages: vec![Message::user("no")] }.digest(1));
        let native = Native { runner: "r".into(), id: "s".into(), seen: 2, digest: long.digest(2) };
        assert!(native.holds(&long));
        assert!(!native.holds(&short));
    }

    #[test]
    fn a_paired_history_is_unchanged() {
        let messages = vec![Message::user("go"), calls(&["a"]), result("a")];
        assert_eq!(Conversation { messages: messages.clone() }.paired().messages, messages);
    }
}
