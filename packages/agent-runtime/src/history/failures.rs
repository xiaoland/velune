use crate::conversation::Message;
use serde::{
    Deserializer,
    de::{Error, SeqAccess, Visitor},
};
use serde_json::Value;

/// Reads bridge messages one at a time, so a long session never exists both as a JSON
/// tree and as typed messages.
///
/// Claude's history helper is a transport projection, not a failure classifier.
/// It carries runtime failure details (and a structured status when present)
/// across the bridge; this registered external-input boundary applies the core
/// classification and credential redaction once, before typed history is built.
pub(super) fn bridge_messages<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Message>, D::Error> {
    struct Messages;
    impl<'de> Visitor<'de> for Messages {
        type Value = Vec<Message>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("history messages")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Self::Value, A::Error> {
            let mut messages = Vec::new();
            while let Some(mut message) = sequence.next_element::<Value>()? {
                normalize_failures(&mut message);
                messages.push(serde_json::from_value(message).map_err(A::Error::custom)?);
            }
            messages.shrink_to_fit();
            Ok(messages)
        }
    }
    deserializer.deserialize_seq(Messages)
}

fn normalize_failures(message: &mut Value) {
    let Some(blocks) = message["blocks"].as_array_mut() else {
        return;
    };
    for block in blocks {
        if block["kind"] != "runtimeFailure" {
            continue;
        }
        let detail = block["detail"].as_str().unwrap_or_default().to_owned();
        let failure = block["apiErrorStatus"]
            .as_u64()
            .and_then(crate::conversation::http_status_failure_kind)
            .unwrap_or_else(|| crate::conversation::classify_upstream_failure_text(&detail));
        block["failure"] = serde_json::to_value(failure).expect("failure kind serializes");
        block["detail"] = crate::conversation::sanitize_upstream_failure_text(&detail).into();
        if let Some(object) = block.as_object_mut() {
            object.remove("apiErrorStatus");
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::conversation::{MessageBlock, RuntimeFailureKind};
    use serde_json::json;

    /// Messages are typed one at a time; each must still pass the failure boundary.
    #[test]
    fn streamed_messages_classify_and_redact_every_runtime_failure() {
        let message =
            |id: &str, block| json!({"id":id,"role":"assistant","completed":true,"blocks":[block]});
        let bytes = serde_json::to_vec(&json!([
            message("text", json!({"kind":"text","text":"ok"})),
            message(
                "failed",
                json!({"kind":"runtimeFailure","retry":null,"apiErrorStatus":401,
                "detail":"Login expired. Authorization: Bearer claude-secret"})
            ),
        ]))
        .unwrap();
        let messages =
            super::bridge_messages(&mut serde_json::Deserializer::from_slice(&bytes)).unwrap();
        assert_eq!(messages.len(), 2);
        let MessageBlock::RuntimeFailure {
            failure, detail, ..
        } = &messages[1].blocks[0]
        else {
            panic!("runtime failure keeps its type");
        };
        assert_eq!(*failure, RuntimeFailureKind::Unauthorized);
        assert!(!detail.contains("claude-secret"));
    }
}
