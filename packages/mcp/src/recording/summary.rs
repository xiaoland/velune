use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

// Only these dedicated free-text channels retain prose. Never run this on payloads.
pub(super) fn text(input: &str, max: usize, truncated: &mut bool) -> String {
    static PRIVATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?ix)
        -----BEGIN.*|(?:https?|file|velune|agents)://\S+|
        (?:authorization|cookie|bearer|basic|password|secret|token(?:[_-]?file)?|credentials?|api[_-]?key|private[_-]?key|signature|sig)\b.*|
        (?:glpat-|sk-|gh[pousr]_|github_pat_|xox[baprs]-|AKIA|ASIA|AIza)\S+|
        eyJ[a-z0-9_-]*\.[a-z0-9_-]+\.[a-z0-9_-]*|
        (?:[a-z]:\\|~/|/)[^\s]+|[a-z0-9_+./=~-]{24,}
    "#).unwrap()
    });
    // Normalize line breaks first so multi-line credentials cannot escape the match.
    let line: String = input
        .chars()
        .map(|c| {
            if c.is_control() || c.is_whitespace() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let clean = PRIVATE.replace_all(&line, "[redacted]");
    *truncated |= clean.chars().nth(max).is_some();
    clean.chars().take(max).collect()
}

#[cfg(test)]
#[test]
fn redact_before_truncation_even_for_unlabelled_credentials() {
    for prefix in [
        "glpat-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "AKIA",
        "ASIA",
        "xoxb-",
        "xoxa-",
        "xoxp-",
        "xoxr-",
        "xoxs-",
        "sk-",
        "sk-ant-",
        "AIza",
        "Bearer ",
        "Basic ",
        "eyJabc.eyJxyz.",
        "-----BEGIN PRIVATE KEY-----\n",
        "5cdWs0/9kHVq4I+Bz2Oe",
    ] {
        let input = format!("诊断 {prefix}Canary987");
        assert_eq!(text(&input, 512, &mut false), "诊断 [redacted]", "{prefix}");
        let mut truncated = false;
        assert_eq!(text(&input, 6, &mut truncated), "诊断 [re", "{prefix}");
        assert!(truncated);
    }
}

fn length(value: &Value) -> Value {
    json!({"redacted":true,"bytes":value.as_str().map(str::len)})
}

pub(super) fn arguments(v: &Value) -> Value {
    let mut out = json!({});
    for key in ["kind", "action", "view", "category", "severity"] {
        if let Some(s) = v[key].as_str().filter(|s| {
            matches!(
                *s,
                "devices"
                    | "runtimes"
                    | "settings"
                    | "config"
                    | "providers"
                    | "conversations"
                    | "schedules"
                    | "background_tasks"
                    | "harness"
                    | "provider"
                    | "schedule"
                    | "create"
                    | "create_from_candidate"
                    | "update"
                    | "validate"
                    | "create_draft"
                    | "rename"
                    | "archive"
                    | "restore"
                    | "move"
                    | "fork"
                    | "edit_message"
                    | "pause"
                    | "enable"
                    | "run_once"
                    | "delete"
                    | "summary"
                    | "messages"
                    | "turn"
                    | "interaction"
                    | "effective"
                    | "output"
                    | "minor"
                    | "friction"
                    | "blocking"
                    | "usability"
                    | "unclear_error"
                    | "missing_capability"
                    | "schema"
                    | "documentation"
                    | "blocked"
                    | "bug"
                    | "other"
            )
        }) {
            out[key] = json!(s);
        }
    }
    if let Some(n) = v["limit"].as_u64() {
        out["limit"] = json!(n);
    }
    for key in ["enabled", "notify", "auto_wake"] {
        if let Some(b) = v[key].as_bool() {
            out[key] = json!(b);
        }
    }
    for key in [
        "ref",
        "target",
        "conversation_ref",
        "turn_ref",
        "interaction_ref",
        "runtime_ref",
        "device",
        "cursor",
        "options",
        "value",
        "definition",
        "if_revision",
        "name",
        "file",
    ] {
        if v.get(key).is_some() {
            out[key] = json!({"present":true});
        }
    }
    if let Some(s) = v["bytes"].as_str() {
        out["encoded_bytes"] = json!(s.len());
    }
    for k in ["input", "filters"] {
        if let Some(t) = v[k].get("text") {
            out[k]["text"] = length(t);
        }
    }
    if let Some(a) = v["input"]["attachments"].as_array() {
        out["attachments_count"] = json!(a.len());
    }
    if let Some(a) = v["answers"].as_object() {
        out["answers_count"] = json!(a.len());
    }
    out
}
pub(super) fn result(v: &Value) -> Value {
    let mut out = json!({});
    for key in [
        "items",
        "events",
        "messages",
        "unavailable_devices",
        "attachments",
        "questions",
    ] {
        if let Some(a) = v[key].as_array() {
            out[format!("{key}_count")] = json!(a.len());
        }
    }
    if v.get("next_cursor").is_some() {
        out["has_next_cursor"] = json!(v["next_cursor"].is_string());
    }
    for key in [
        "has_more",
        "gap",
        "watching",
        "recorded",
        "accepted",
        "auto_wake",
    ] {
        if let Some(b) = v[key].as_bool() {
            out[key] = json!(b);
        }
    }
    if let Some(n) = v["size"].as_u64() {
        out["size"] = json!(n);
    }
    for k in ["delivery", "status", "state"] {
        if let Some(s) = v[k].as_str().filter(|s| {
            matches!(
                *s,
                "pull"
                    | "local_wake"
                    | "webhook"
                    | "running"
                    | "completed"
                    | "failed"
                    | "cancelled"
                    | "accepted"
                    | "ready"
                    | "pending"
                    | "scanned"
            )
        }) {
            out[k] = json!(s);
        }
    }
    for k in ["text", "bytes", "instructions"] {
        if let Some(t) = v.get(k) {
            out[k] = length(t);
        }
    }
    if let Some(t) = v["output"].get("text") {
        out["output"] = length(t);
    }
    out
}
