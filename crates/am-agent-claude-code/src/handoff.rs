//! The part of the host's history the program has not seen, as text before the next message.

use am_backend_proto::Message;
use am_backend_session::{BytesOverFour, HandoffBuilder, HistoryItem, Role};

/// The most tokens a handoff spends.
const BUDGET: usize = 16_000;

/// `messages` as a handoff, the first being number `from` of the conversation; none when there are none.
pub(crate) fn handoff(messages: &[Message], from: usize) -> Option<String> {
    let items: Vec<HistoryItem> = messages
        .iter()
        .enumerate()
        .filter_map(|(k, message)| {
            let (role, text) = match message {
                Message::User { text } => (Role::User, text.clone()),
                Message::Assistant { reply } => {
                    let calls = reply.calls.iter().map(|c| format!("[called {} with {}]", c.name, c.input));
                    let text = Some(reply.text.clone()).filter(|t| !t.is_empty());
                    (Role::Assistant, text.into_iter().chain(calls).collect::<Vec<_>>().join("\n"))
                }
                Message::ToolResult { text, .. } => (Role::Tool, text.clone()),
            };
            (!text.is_empty()).then(|| HistoryItem { id: format!("message {}", from + k + 1), role, text })
        })
        .collect();
    HandoffBuilder::new(&BytesOverFour, BUDGET).build(&items).map(|h| h.text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_backend_proto::{Reply, ToolCall};
    use serde_json::json;

    #[test]
    fn calls_and_results_are_told_in_words() {
        let call = ToolCall { id: "a".into(), name: "shelf".into(), input: json!({"n": 3}) };
        let messages = [
            Message::user("what is there?"),
            Message::Assistant { reply: Reply { text: String::new(), calls: vec![call] } },
            Message::ToolResult { id: "a".into(), error: false, text: "a red book".into() },
        ];
        let text = handoff(&messages, 4).unwrap_or_default();
        assert!(text.contains("[Historical user]\nwhat is there?"), "{text}");
        assert!(text.contains("[called shelf with {\"n\":3}]"), "{text}");
        assert!(text.contains("[Historical tool]\na red book"), "{text}");
        assert_eq!(handoff(&[], 0), None);
    }
}
