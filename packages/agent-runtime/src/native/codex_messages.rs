use super::codex_history::RolloutTurn;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

/// Codex prefixes agent messages with a routing header that repeats the native
/// author. Encrypted messages keep only that header in readable form, so their
/// body is empty.
fn message_body<'a>(text: &'a str, author: &str) -> &'a str {
    let Some((header, body)) = text
        .strip_prefix("Message Type: ")
        .and_then(|rest| rest.split_once("\nPayload:"))
    else {
        return text;
    };
    let mut fields = header.lines().skip(1);
    let routed = fields
        .next()
        .is_some_and(|line| line.starts_with("Task name: "))
        && fields.next().and_then(|line| line.strip_prefix("Sender: ")) == Some(author)
        && fields.next().is_none();
    if routed { body.trim() } else { text }
}

/// Follow the native rollout in order. A marked envelope is only valid for
/// the next response item, never across a turn boundary.
#[derive(Default)]
pub(super) struct InputScan {
    turn: Option<String>,
    marked: bool,
}

impl InputScan {
    pub(super) fn interested(&self, line: &str) -> bool {
        line.contains("\"agent_message\"")
            || line.contains("\"inter_agent_communication")
            || line.contains("\"additional_content.")
            || (line.contains("\"function_call_output\"") && line.contains("\"agent\""))
            || (self.marked && line.contains("\"response_item\""))
    }

    /// The original format marks injected content on a user or developer
    /// message. Newer Codex also emits agent results without a paired call.
    pub(super) fn additional_context_turn<'a>(&'a self, record: &'a Value) -> Option<&'a str> {
        if record["type"] != "response_item" {
            return None;
        }
        let payload = &record["payload"];
        let metadata = &payload["internal_chat_message_metadata_passthrough"];
        match payload["type"].as_str()? {
            "function_call_output"
                if payload["namespace"] == "agent" && payload.get("call_id").is_none() => {}
            "message"
                if matches!(payload["role"].as_str(), Some("user" | "developer"))
                    && metadata["content_item_kinds"]
                        .as_array()?
                        .iter()
                        .any(|kind| {
                            kind.as_str()
                                .is_some_and(|k| k.starts_with("additional_content."))
                        }) => {}
            _ => return None,
        }
        metadata["turn_id"].as_str().or(self.turn.as_deref())
    }

    pub(super) fn observe(&mut self, record: &Value, ordinal: usize) -> Option<Value> {
        let payload = &record["payload"];
        let kind = record["type"].as_str().unwrap_or_default();
        if kind == "turn_context" || (kind == "event_msg" && payload["type"] == "task_started") {
            self.marked = false;
            self.turn = payload["turn_id"].as_str().map(str::to_owned);
        }
        if kind == "inter_agent_communication_metadata" {
            self.marked = true;
            return None;
        }
        let communication = if kind == "inter_agent_communication"
            || (kind == "response_item" && payload["type"] == "agent_message")
        {
            Some(payload.clone())
        } else if kind == "response_item" && self.marked {
            payload["content"]
                .as_array()
                .filter(|p| p.len() == 1)
                .and_then(|p| p[0]["text"].as_str())
                .and_then(|t| serde_json::from_str::<Value>(t).ok())
        } else {
            None
        };
        if kind == "response_item" {
            self.marked = false;
        }
        let communication = communication?;
        if !["author", "recipient"].iter().all(|key| {
            communication[*key]
                .as_str()
                .is_some_and(|name| !name.trim().is_empty())
        }) {
            return None;
        }
        let text = communication["content"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| {
                communication["content"].as_array().map(|parts| {
                    parts
                        .iter()
                        .filter_map(|p| {
                            (p["type"] == "input_text")
                                .then(|| p["text"].as_str())
                                .flatten()
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                })
            });
        let text = text.filter(|t| !t.trim().is_empty())?;
        let text = message_body(&text, communication["author"].as_str()?);
        let turn = payload["internal_chat_message_metadata_passthrough"]["turn_id"]
            .as_str()
            .or_else(|| {
                communication["internal_chat_message_metadata_passthrough"]["turn_id"].as_str()
            })
            .or(self.turn.as_deref())?;
        let id = payload["id"]
            .as_str()
            .or_else(|| communication["id"].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("codex-agent-input:{turn}:{ordinal}"));
        let timestamp = record["timestamp"].as_str().and_then(|value| {
            time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
                .ok()
                .map(|at| (at.unix_timestamp_nanos() / 1_000_000) as i64)
        });
        Some(json!({"turnId":turn,"startedAtMs":timestamp,"item":{
            "id":id, "type":"agentInput","author":communication["author"],
            "recipient":communication["recipient"],"text":text
        }}))
    }
}

pub(super) fn supplement<'a>(
    items: &'a [Value],
    turns: &[Value],
    rollout: &HashMap<String, RolloutTurn>,
) -> Cow<'a, [Value]> {
    let mut inputs = turns
        .iter()
        .filter_map(|turn| rollout.get(turn["id"].as_str()?))
        .flat_map(|turn| &turn.inputs)
        .peekable();
    if inputs.peek().is_none() {
        return Cow::Borrowed(items);
    }
    let order: HashMap<_, _> = turns
        .iter()
        .enumerate()
        .filter_map(|(index, t)| Some((t["id"].as_str()?, index)))
        .collect();
    let mut seen: HashSet<String> = items
        .iter()
        .filter_map(|v| v["item"]["id"].as_str().map(str::to_owned))
        .collect();
    let mut items = items.to_vec();
    for input in inputs {
        let turn = input["turnId"].as_str().expect("validated agent turn");
        let id = input["item"]["id"].as_str().expect("validated agent id");
        if !seen.insert(id.to_owned()) {
            // Some histories also expose the same item as user input. Its
            // native author is authoritative, but its original order is kept.
            if let Some(original) = items.iter_mut().find(|item| {
                item["turnId"] == turn
                    && item["item"]["id"] == id
                    && item["item"]["type"] == "userMessage"
            }) {
                original["item"] = input["item"].clone();
            }
            continue;
        }
        let input = input.clone();
        let at = input["startedAtMs"].as_i64();
        let position = items
            .iter()
            .position(|entry| {
                let Some(other) = entry["turnId"].as_str().and_then(|id| order.get(id)) else {
                    return false;
                };
                if *other != order[turn] {
                    return *other > order[turn];
                }
                // Insert before an undated native item, but after earlier agent inputs
                // at the same (or unknown) time. Legacy timestamps have second precision.
                // An undated user message opened the turn, so an input never precedes it.
                let prior_input = entry["item"]["type"] == "agentInput";
                match at.zip(entry["startedAtMs"].as_i64()) {
                    Some((incoming, existing)) => {
                        existing > incoming || (existing == incoming && !prior_input)
                    }
                    None => !prior_input && entry["item"]["type"] != "userMessage",
                }
            })
            .unwrap_or(items.len());
        items.insert(position, input);
    }
    Cow::Owned(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_headers_are_removed_only_when_they_match_the_native_author() {
        let header = "Message Type: FINAL_ANSWER\nTask name: /root\nSender: /root/worker\nPayload:";
        let result = format!("{header}\nDone.\n\nPayload: kept");
        assert_eq!(
            message_body(&result, "/root/worker"),
            "Done.\n\nPayload: kept"
        );
        assert_eq!(message_body(&format!("{header}\n"), "/root/worker"), "");
        assert_eq!(message_body(&result, "/root/other"), result);
        assert_eq!(
            message_body("Message Type: note", "/root"),
            "Message Type: note"
        );
    }

    #[test]
    fn encrypted_messages_keep_their_turn_role_without_showing_an_empty_header() {
        let record = json!({"type":"response_item","payload":{"type":"agent_message","id":"secret",
            "author":"/root","recipient":"/root/worker",
            "content":[{"type":"input_text","text":"Message Type: NEW_TASK\nTask name: /root/worker\nSender: /root\nPayload:\n"},
                {"type":"encrypted_content","encrypted_content":"opaque"}],
            "internal_chat_message_metadata_passthrough":{"turn_id":"turn"}}});
        let input = InputScan::default().observe(&record, 0).unwrap();
        assert_eq!(input["item"]["type"], "agentInput");
        assert_eq!(input["item"]["text"], "");
        assert!(super::super::codex::project_item(&input["item"], "codex").is_none());
    }

    #[test]
    fn undated_history_keeps_agent_results_after_the_user_message_of_their_turn() {
        let items = [
            json!({"turnId":"turn","item":{"id":"user","type":"userMessage"}}),
            json!({"turnId":"turn","item":{"id":"answer","type":"agentMessage"}}),
        ];
        let mut turns = HashMap::<String, RolloutTurn>::new();
        turns.entry("turn".to_owned()).or_default().inputs.push(
            json!({"turnId":"turn","startedAtMs":1,"item":{"id":"result","type":"agentInput"}}),
        );
        let items = supplement(&items, &[json!({"id":"turn"})], &turns);
        let order: Vec<_> = items.iter().map(|entry| &entry["item"]["id"]).collect();
        assert_eq!(order, ["user", "result", "answer"]);
    }

    #[test]
    fn only_native_agent_inputs_in_surviving_turns_are_projected() {
        let items = vec![
            json!({"turnId":"kept","item":{"id":"answer","type":"agentMessage","text":"done"}}),
        ];
        let records = [
            json!({"type":"turn_context","payload":{"turn_id":"removed"}}),
            json!({"type":"inter_agent_communication","payload":{"id":"old","author":"/root","recipient":"/root/child","content":"removed input"}}),
            json!({"type":"turn_context","payload":{"turn_id":"kept"}}),
            json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"{\"author\":\"/root\",\"recipient\":\"/root/child\",\"content\":\"not marked\"}"}]}}),
            json!({"type":"inter_agent_communication_metadata","payload":{"trigger_turn":true}}),
            json!({"type":"response_item","payload":{"id":"input","type":"agent_message","author":"/root","recipient":"/root/child","content":[{"type":"input_text","text":"parent task"}]}}),
            json!({"type":"response_item","payload":{"id":"input","type":"agent_message","author":"/root","recipient":"/root/child","content":[{"type":"input_text","text":"parent task"}]}}),
        ];
        let bytes = records
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let mut scanner = InputScan::default();
        let mut turns = HashMap::<String, RolloutTurn>::new();
        for (ordinal, line) in bytes.lines().enumerate() {
            if let Some(input) = scanner.observe(&serde_json::from_str(line).unwrap(), ordinal) {
                turns
                    .entry(input["turnId"].as_str().unwrap().to_owned())
                    .or_default()
                    .inputs
                    .push(input);
            }
        }
        let items = supplement(&items, &[json!({"id":"kept"})], &turns);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["item"]["text"], "parent task");
        assert_eq!(items[1]["item"]["id"], "answer");
    }
}
