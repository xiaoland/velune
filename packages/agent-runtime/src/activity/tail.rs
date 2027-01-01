use super::SessionFormat;
use serde_json::Value;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

const TAIL_BYTES: u64 = 256 * 1024;

pub(super) fn unfinished(format: SessionFormat, path: &Path) -> bool {
    let Some((tail, truncated)) = read_tail(path) else {
        return false;
    };
    let mut lines: Vec<&str> = tail.split('\n').collect();
    if truncated {
        lines.remove(0);
    }
    let records = lines
        .iter()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok());
    let boundary = match format {
        SessionFormat::Codex => codex_boundary(records),
        SessionFormat::ClaudeCode => None,
        SessionFormat::Pi => pi_boundary(records),
    };
    boundary.unwrap_or(truncated && format == SessionFormat::Codex)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LastTurnFailure {
    pub failed: bool,
    pub occurred_unix_ms: Option<i64>,
    pub event_key: Option<String>,
}

pub fn scan_last_turn_failure(format: SessionFormat, path: &Path) -> LastTurnFailure {
    let Some((tail, truncated)) = read_tail(path) else {
        return LastTurnFailure::default();
    };
    let mut lines: Vec<&str> = tail.split('\n').collect();
    if truncated {
        lines.remove(0);
    }
    let mut records = lines
        .iter()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok());
    let scan = |(failed, record): (bool, &Value)| LastTurnFailure {
        failed,
        occurred_unix_ms: failed.then(|| record_unix_ms(record)).flatten(),
        event_key: failed.then(|| record_event_key(record)).flatten(),
    };
    match format {
        SessionFormat::Codex => records
            .filter(|record| record["type"] == "event_msg")
            .find_map(|record| match record["payload"]["type"].as_str()? {
                "task_complete" | "turn_complete" => {
                    Some(scan((!record["payload"]["error"].is_null(), &record)))
                }
                "task_started" | "turn_started" | "turn_aborted" => Some(scan((false, &record))),
                _ => None,
            })
            .unwrap_or_default(),
        SessionFormat::ClaudeCode => records
            .find(|record| matches!(record["type"].as_str(), Some("user" | "assistant")))
            .map(|record| scan((record["isApiErrorMessage"] == true, &record)))
            .unwrap_or_default(),
        SessionFormat::Pi => records
            .find(|record| {
                record["type"] == "message"
                    && matches!(
                        record["message"]["role"].as_str(),
                        Some("user" | "assistant" | "toolResult")
                    )
            })
            .map(|record| scan((record["message"]["stopReason"] == "error", &record)))
            .unwrap_or_default(),
    }
}

pub fn last_turn_failed(format: SessionFormat, path: &Path) -> bool {
    scan_last_turn_failure(format, path).failed
}

fn record_unix_ms(record: &Value) -> Option<i64> {
    ["timestamp", "timestampUnixMs", "timestampMs", "createdAtMs"]
        .into_iter()
        .find_map(|key| unix_ms(&record[key]))
        .or_else(|| unix_ms(&record["message"]["timestamp"]))
}

fn unix_ms(value: &Value) -> Option<i64> {
    if let Some(ms) = value.as_i64() {
        return Some(ms);
    }
    let text = value.as_str()?;
    let at =
        time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).ok()?;
    Some((at.unix_timestamp_nanos() / 1_000_000) as i64)
}

fn record_event_key(record: &Value) -> Option<String> {
    let values = [
        &record["payload"]["turnId"],
        &record["payload"]["turn_id"],
        &record["payload"]["taskId"],
        &record["payload"]["task_id"],
        &record["payload"]["id"],
        &record["uuid"],
        &record["message"]["id"],
    ];
    values
        .into_iter()
        .find_map(key_text)
        .or_else(|| record_unix_ms(record).map(|at| format!("timestamp:{at}")))
}

fn key_text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| value.as_i64().map(|value| value.to_string()))
}

fn read_tail(path: &Path) -> Option<(String, bool)> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some((String::from_utf8_lossy(&bytes).into_owned(), start > 0))
}

fn codex_boundary(records: impl Iterator<Item = Value>) -> Option<bool> {
    records
        .filter(|record| record["type"] == "event_msg")
        .find_map(|record| match record["payload"]["type"].as_str()? {
            "task_started" | "turn_started" => Some(true),
            "task_complete" | "turn_complete" | "turn_aborted" => Some(false),
            _ => None,
        })
}

fn pi_boundary(records: impl Iterator<Item = Value>) -> Option<bool> {
    records
        .filter(|record| record["type"] == "message")
        .find_map(|record| match record["message"]["role"].as_str()? {
            "user" | "toolResult" => Some(true),
            "assistant" => Some(record["message"]["stopReason"] == "toolUse"),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scanned(format: SessionFormat, line: &str) -> LastTurnFailure {
        let root = velune_test_support::TempRoot::new("turn-failure-scan");
        let path = root.write("session.jsonl", line);
        scan_last_turn_failure(format, &path)
    }

    #[test]
    fn failure_scans_keep_the_event_time_and_identity() {
        let claude = scanned(
            SessionFormat::ClaudeCode,
            r#"{"type":"assistant","isApiErrorMessage":true,"uuid":"claude-failure","timestamp":"2026-12-01T00:00:00.000Z"}"#,
        );
        assert!(claude.failed);
        assert_eq!(claude.occurred_unix_ms, Some(1796083200000));
        assert_eq!(claude.event_key.as_deref(), Some("claude-failure"));

        let pi = scanned(
            SessionFormat::Pi,
            r#"{"type":"message","message":{"role":"assistant","stopReason":"error","id":"pi-failure","timestamp":1234}}"#,
        );
        assert!(pi.failed);
        assert_eq!(pi.occurred_unix_ms, Some(1234));
        assert_eq!(pi.event_key.as_deref(), Some("pi-failure"));

        let codex = scanned(
            SessionFormat::Codex,
            r#"{"type":"event_msg","timestamp":"2026-12-01T00:00:00.000Z","payload":{"type":"turn_complete","turnId":"codex-turn","error":{"message":"failed"}}}"#,
        );
        assert!(codex.failed);
        assert_eq!(codex.occurred_unix_ms, Some(1796083200000));
        assert_eq!(codex.event_key.as_deref(), Some("codex-turn"));
    }
}
