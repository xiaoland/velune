use serde_json::Value;

/// Claude's history helper is a transport projection, not a failure classifier.
/// It carries runtime failure details (and a structured status when present)
/// across the bridge; this registered external-input boundary applies the core
/// classification and credential redaction once, before typed history is built.
pub(super) fn normalize_bridge_failures(value: &mut Value) {
    let Some(messages) = value["history"]["messages"].as_array_mut() else {
        return;
    };
    for message in messages {
        let Some(blocks) = message["blocks"].as_array_mut() else {
            continue;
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
}
