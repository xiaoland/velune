//! Temporary adapter for diagnostic tracing and the pre-7b client API.
//! Translates observations to the same lifecycle reducer; no text matching.
use super::{journal::Transaction, *};
use serde_json::Value;
use std::{
    io::{BufRead, Seek, SeekFrom},
    path::PathBuf,
};
use velune_application_api::{RecoveryContext, UserFacing};

#[derive(PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Cursor {
    name: String,
    offset: u64,
    line_index: usize,
}

pub(super) fn replay(
    state: &mut Transaction<'_>,
    files: Vec<(PathBuf, std::io::Take<std::fs::File>)>,
) -> Result<()> {
    for (file, mut input) in files {
        let logical_path = crate::local_log::logical_log_path(&file);
        let name = logical_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let (mut offset, mut index) = match state.cursor() {
            Some(cursor) if cursor.name.as_str() > name.as_ref() => continue,
            Some(cursor) if cursor.name == name => (cursor.offset, cursor.line_index),
            _ => (0, 0),
        };
        let input: Box<dyn std::io::Read> = if file != logical_path {
            let bytes = crate::local_log::read_archive(input.into_inner())?;
            if offset > bytes.len() as u64 {
                return Err(Error::StorageFormat);
            }
            let mut cursor = std::io::Cursor::new(bytes);
            cursor.set_position(offset);
            Box::new(cursor)
        } else {
            let length = input.limit();
            if offset > length {
                return Err(Error::StorageFormat);
            }
            input.get_mut().seek(SeekFrom::Start(offset))?;
            input.set_limit(length - offset);
            Box::new(input)
        };
        let mut input = std::io::BufReader::new(input);
        let mut line = Vec::new();
        loop {
            line.clear();
            let size = input.read_until(b'\n', &mut line)?;
            if size == 0 || !line.ends_with(b"\n") {
                break;
            }
            if let Ok(entry) = serde_json::from_slice::<LogEntry>(&line) {
                observe(state, &name, index, entry)?;
            }
            index += 1;
            offset += size as u64;
        }
        state.set_cursor(Cursor {
            name: name.into_owned(),
            offset,
            line_index: index,
        });
    }
    Ok(())
}

fn observe(
    state: &mut Transaction<'_>,
    name: &str,
    line_index: usize,
    entry: LogEntry,
) -> Result<()> {
    // The old problem DTO journal is retired. It may still be present in a
    // diagnostic shard; only actual tracing observations are imported.
    if entry.target == "velune_problems" {
        return Ok(());
    }
    if entry.level != "ERROR" && !(entry.level == "WARN" && entry.fields.get("detail").is_some()) {
        return Ok(());
    }
    if !entry.target.starts_with("velune_") {
        return Ok(());
    }
    let span = entry.span.as_ref().or_else(|| entry.spans.last());
    let string = |name: &str| entry.fields.get(name).and_then(Value::as_str);
    let field = |name: &str| string(name).map(str::to_owned);
    let span_string = |name: &str| {
        span.and_then(|fields| fields.get(name))
            .and_then(Value::as_str)
    };
    let operation_id = string("velune.operation.id")
        .or_else(|| span_string("velune.operation.id"))
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    let class = entry
        .fields
        .get("error.type")
        .or_else(|| span.and_then(|fields| fields.get("error.type")))
        .and_then(|value| serde_json::from_value::<FailureClass>(value.clone()).ok())
        .unwrap_or_default();
    let copy = string("velune.problem.user_facing")
        .and_then(|raw| serde_json::from_str::<UserFacing>(raw).ok());
    let source = string("velune.operation")
        .or_else(|| span_string("velune.operation"))
        .or_else(|| string("event"))
        .unwrap_or(&entry.target)
        .to_owned();
    let occurred = entry
        .timestamp
        .as_deref()
        .and_then(|s| {
            time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok()
        })
        .map(|t| (t.unix_timestamp_nanos() / 1_000_000) as i64)
        .unwrap_or(entry.timestamp_unix_ms);
    let detail = field("detail")
        .or_else(|| field("message"))
        .unwrap_or_else(|| "操作失败；当时的日志未记录原始详情".into());
    let id = backfill_id(name, line_index);
    // Only a producer-provided activity or a known stable subject
    // identifies recurring work. Uncorrelated tracing is a single observation.
    let activity = string("velune.problem.activity_id")
        .map(str::to_owned)
        .or_else(|| operation_id.clone())
        .unwrap_or_else(|| id.clone());
    let problem = DiagnosticProblem {
        id,
        occurred_at_unix_ms: occurred,
        source: match field("runtime_name").or_else(|| field("runtime_family")) {
            Some(runtime) => format!("{source} · {runtime}"),
            None => source,
        },
        detail,
        code: field("code"),
        phase: field("phase"),
        operation_id: operation_id.clone(),
        peer_id: field("peer_id"),
        runtime_id: field("runtime_id").or_else(|| span_string("runtime_id").map(str::to_owned)),
        logical_conversation_id_sha256: field("logical_conversation_id_sha256")
            .or_else(|| span_string("logical_conversation_id_sha256").map(str::to_owned)),
        activity_key: if field("event").as_deref() == Some("runtime_history_read_failed") {
            field("runtime_id").map(|id| match field("logical_conversation_id_sha256") {
                Some(session) => format!("history:{id}:{session}"),
                None => format!("history:{id}"),
            })
        } else {
            None
        },
        resolved_at_unix_ms: None,
        failure_class: class,
        title: copy.as_ref().map(|copy| copy.title.clone()),
        explanation: copy.as_ref().map(|copy| copy.explanation.clone()),
        recovery: copy.map(|copy| copy.recovery),
        shutdown_work_ids: string("velune.problem.shutdown_work_ids")
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default(),
    };

    state.record_legacy(problem, Some(activity), Some(name.into()))
}

fn backfill_id(name: &str, line_index: usize) -> String {
    hash_id(&format!("{name}:{line_index}"))
}

// The old DTO cannot carry an attempt watermark. Its projected ID identifies
// the exact observation shown to the old client, so a stale action is harmless.
pub(super) fn typed_alias(id: &str, attempt: u64) -> String {
    hash_id(&format!("typed:{id}:{attempt}"))
}

fn hash_id(key: &str) -> String {
    let hash = |h: u64, b: u8| (h ^ u64::from(b)).wrapping_mul(0x100000001b3);
    let first = key.bytes().fold(0xcbf29ce484222325u64, hash);
    let second = key.bytes().rev().fold(0xcbf29ce484222325u64, hash);
    format_id(&format!("{first:016X}{second:016X}"))
}

pub(super) fn format_id(hex: &str) -> String {
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
    .to_ascii_uppercase()
}

pub(super) fn storage_health(health: crate::LocalLogHealth) -> DiagnosticProblem {
    let copy = UserFacing::for_class(
        LocalizedText::plain("本地诊断存储"),
        FailureClass::Io,
        None,
        RecoveryContext::default(),
    );
    DiagnosticProblem {
        id: "4F43414C-4C4F-4748-4541-4C5448000001".into(),
        occurred_at_unix_ms: now(),
        source: "本地诊断存储".into(),
        detail: format!(
            "本次进程拒绝或未确认 {} 条诊断记录，磁盘写入失败 {} 次；日志可能不完整。",
            health.dropped_records, health.failed_writes
        ),
        code: Some("local_log_incomplete".into()),
        phase: Some("local_log".into()),
        operation_id: None,
        peer_id: None,
        activity_key: Some("local-log-health".into()),
        runtime_id: None,
        logical_conversation_id_sha256: None,
        resolved_at_unix_ms: None,
        failure_class: FailureClass::Io,
        title: Some(copy.title),
        explanation: Some(copy.explanation),
        recovery: Some(copy.recovery),
        shutdown_work_ids: Vec::new(),
    }
}

#[derive(Deserialize)]
struct LogEntry {
    #[serde(default)]
    timestamp: Option<String>,
    #[serde(default)]
    timestamp_unix_ms: i64,
    #[serde(default)]
    level: String,
    #[serde(default)]
    target: String,
    #[serde(default)]
    fields: serde_json::Map<String, Value>,
    #[serde(default)]
    span: Option<serde_json::Map<String, Value>>,
    #[serde(default)]
    spans: Vec<serde_json::Map<String, Value>>,
}
