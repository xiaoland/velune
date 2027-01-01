use crate::{ClientTelemetry, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    io::{BufRead, Read},
    path::{Path, PathBuf},
    rc::Rc,
};
use velune_application_api::{
    FailureClass, LocalizedText, RecoveryAction, RecoveryContext, UserFacing,
};

#[derive(Clone, Debug, Serialize, Deserialize, uniffi::Record)]
pub struct DiagnosticProblem {
    pub id: String,
    pub occurred_at_unix_ms: i64,
    pub source: String,
    pub detail: String,
    pub code: Option<String>,
    pub phase: Option<String>,
    pub operation_id: Option<String>,
    pub peer_id: Option<String>,
    pub activity_key: Option<String>,
    pub resolved_at_unix_ms: Option<i64>,
    #[serde(default, rename = "class")]
    pub failure_class: FailureClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub title: Option<LocalizedText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub explanation: Option<LocalizedText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub recovery: Option<Vec<RecoveryAction>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[uniffi(default = [])]
    pub shutdown_work_ids: Vec<String>,
}

impl DiagnosticProblem {
    fn inherit_context(&mut self, prior: &Self) {
        if self.title.is_none() {
            self.title.clone_from(&prior.title);
        }
        if self.explanation.is_none() {
            self.explanation.clone_from(&prior.explanation);
        }
        if self.recovery.is_none() {
            self.recovery.clone_from(&prior.recovery);
        }
        if self.shutdown_work_ids.is_empty() {
            self.shutdown_work_ids.clone_from(&prior.shutdown_work_ids);
        }
    }
}

impl ClientTelemetry {
    pub fn record_problem(&self, scope: &str, problem: DiagnosticProblem) -> Result<()> {
        self.problem_event(scope, json!({"event":"problem_recorded","problem":problem}))
    }

    pub fn resolve_problems(&self, scope: &str, ids: Vec<String>) -> Result<()> {
        self.problem_event(scope, json!({"event":"problems_resolved","ids":ids}))
    }

    pub fn dismiss_problems(&self, scope: &str, ids: Vec<String>) -> Result<()> {
        self.problem_event(scope, json!({"event":"problems_dismissed","ids":ids}))
    }

    fn problem_event(&self, scope: &str, mut fields: Value) -> Result<()> {
        let writer = self.writer.as_ref().ok_or(Error::Unavailable)?;
        fields["scope"] = json!(scope);
        let entry = json!({"timestamp_unix_ms":now(),"level":"INFO","target":"velune_problems","fields":fields});
        let mut line = serde_json::to_vec(&entry)?;
        line.push(b'\n');
        writer.persist(line)?;
        Ok(())
    }

    pub fn problems(&self, scope: &str) -> Result<Vec<DiagnosticProblem>> {
        let directory = self
            .directory
            .parent()
            .ok_or(Error::StorageFormat)?
            .join("logs");
        if !directory.exists() {
            return Ok(Vec::new());
        }
        self.replay(scope, committed_logs(&directory)?)
    }

    fn replay(
        &self,
        scope: &str,
        files: Vec<(PathBuf, std::io::Take<std::fs::File>)>,
    ) -> Result<Vec<DiagnosticProblem>> {
        let mut problems = BTreeMap::<Rc<str>, DiagnosticProblem>::new();
        let mut operations = HashMap::<String, Rc<str>>::new();
        let mut repeated = HashMap::new();
        let mut backfill_aliases = HashMap::<u128, Rc<str>>::new();
        for (file, input) in files {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let mut input = std::io::BufReader::new(input);
            let mut index = 0;
            let mut line = Vec::new();
            loop {
                line.clear();
                if input.read_until(b'\n', &mut line)? == 0 || !line.ends_with(b"\n") {
                    break;
                }
                let line_index = index;
                index += 1;
                let Ok(entry) = serde_json::from_slice::<LogEntry>(&line) else {
                    continue;
                };
                if entry.target == "velune_problems" {
                    if entry.fields.get("scope").and_then(Value::as_str) != Some(scope) {
                        continue;
                    }
                    match entry.fields.get("event").and_then(Value::as_str) {
                        Some("problem_recorded") => {
                            let Some(value) = entry.fields.get("problem") else {
                                continue;
                            };
                            let Ok(mut problem) =
                                serde_json::from_value::<DiagnosticProblem>(value.clone())
                            else {
                                continue;
                            };
                            problem.id = problem.id.to_ascii_uppercase();
                            problem.operation_id = problem.operation_id.filter(|id| !id.is_empty());
                            let key = Rc::<str>::from(problem.id.as_str());
                            if let Some(operation) = &problem.operation_id
                                && let Some(previous) =
                                    operations.insert(operation.clone(), Rc::clone(&key))
                                && let Some(prior) = problems.get(&previous)
                            {
                                let same_operation = prior.operation_id.as_ref() == Some(operation);
                                problem.inherit_context(prior);
                                if same_operation {
                                    problems.remove(&previous);
                                }
                            }
                            if let Some(prior) = problems.get(&key) {
                                problem.inherit_context(prior);
                            }
                            problems.insert(key, problem);
                        }
                        Some(event @ ("problems_resolved" | "problems_dismissed")) => {
                            let Some(ids) = entry.fields.get("ids") else {
                                continue;
                            };
                            let Ok(ids) = serde_json::from_value::<Vec<String>>(ids.clone()) else {
                                continue;
                            };
                            for id in ids {
                                let id = id.to_ascii_uppercase();
                                let key = if problems.contains_key(id.as_str()) {
                                    id.as_str()
                                } else if let Some(origin) =
                                    parse_backfill_id(&id).and_then(|id| backfill_aliases.get(&id))
                                {
                                    origin.as_ref()
                                } else {
                                    continue;
                                };
                                if event == "problems_dismissed" {
                                    problems.remove(key);
                                } else if let Some(problem) = problems.get_mut(key) {
                                    problem.resolved_at_unix_ms = Some(entry.timestamp_unix_ms);
                                }
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                if entry.level != "ERROR"
                    && !(entry.level == "WARN" && entry.fields.get("detail").is_some())
                {
                    continue;
                }
                if !entry.target.starts_with("velune_") {
                    continue;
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
                        time::OffsetDateTime::parse(
                            s,
                            &time::format_description::well_known::Rfc3339,
                        )
                        .ok()
                    })
                    .map(|t| (t.unix_timestamp_nanos() / 1_000_000) as i64)
                    .unwrap_or(entry.timestamp_unix_ms);
                let detail = field("detail")
                    .or_else(|| field("message"))
                    .unwrap_or_else(|| "操作失败；当时的日志未记录原始详情".into());
                let repeat = (
                    source.clone(),
                    field("code"),
                    field("phase"),
                    detail.clone(),
                    class.as_str(),
                );
                let occurrence_id = backfill_id(&name, line_index);
                let id = format_backfill_id(occurrence_id);
                let origin = Rc::<str>::from(id.as_str());
                let problem = DiagnosticProblem {
                    id,
                    occurred_at_unix_ms: occurred,
                    source,
                    detail,
                    code: field("code"),
                    phase: field("phase"),
                    operation_id: operation_id.clone(),
                    peer_id: None,
                    activity_key: if field("event").as_deref()
                        == Some("runtime_history_read_failed")
                    {
                        field("runtime_id").map(|id| format!("history:{id}"))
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
                if let Some(operation) = &operation_id
                    && let Some(key) = operations.get(operation)
                {
                    if let Some(previous) = problems.get_mut(key)
                        && previous.operation_id.as_ref() == Some(operation)
                    {
                        previous.inherit_context(&problem);
                    }
                    continue;
                }
                if let Some(key) = repeated.get(&repeat)
                    && let Some(open) = problems
                        .get_mut(key)
                        .filter(|problem| problem.resolved_at_unix_ms.is_none())
                {
                    open.id = problem.id;
                    open.occurred_at_unix_ms = open.occurred_at_unix_ms.max(occurred);
                    open.operation_id = problem.operation_id.clone();
                    open.title = problem.title;
                    open.explanation = problem.explanation;
                    open.recovery = problem.recovery;
                    open.shutdown_work_ids = problem.shutdown_work_ids;
                    if let Some(operation) = operation_id {
                        operations.insert(operation, Rc::clone(key));
                    }
                    backfill_aliases.insert(occurrence_id, Rc::clone(key));
                    continue;
                }
                if let Some(operation) = operation_id {
                    operations.insert(operation, Rc::clone(&origin));
                }
                repeated.insert(repeat, Rc::clone(&origin));
                problems.insert(origin, problem);
            }
        }
        if let Some(health) = self
            .local_log_health()
            .filter(|health| health.dropped_records > 0 || health.failed_writes > 0)
        {
            let copy = UserFacing::for_class(
                LocalizedText::plain("本地诊断存储"),
                FailureClass::Io,
                None,
                RecoveryContext::default(),
            );
            problems.insert(
                "local-log-health".into(),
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
                    resolved_at_unix_ms: None,
                    failure_class: FailureClass::Io,
                    title: Some(copy.title),
                    explanation: Some(copy.explanation),
                    recovery: Some(copy.recovery),
                    shutdown_work_ids: Vec::new(),
                },
            );
        }
        let mut values = problems.into_values().collect::<Vec<_>>();
        values.sort_by_key(|p| p.occurred_at_unix_ms);
        Ok(values)
    }
}

fn committed_logs(directory: &Path) -> Result<Vec<(PathBuf, std::io::Take<std::fs::File>)>> {
    let _committed = crate::local_log::lock_directory(directory)?;
    let mut shards = Vec::new();
    for path in crate::local_log::ordered_logs(directory)? {
        let file = crate::local_log::read_log(&path)?;
        let length = file.metadata()?.len();
        shards.push((path, file.take(length)));
    }
    Ok(shards)
}

fn backfill_id(name: &str, line_index: usize) -> u128 {
    let key = format!("{name}:{line_index}");
    let hash = |h: u64, b: u8| (h ^ u64::from(b)).wrapping_mul(0x100000001b3);
    let first = key.bytes().fold(0xcbf29ce484222325u64, hash);
    let second = key.bytes().rev().fold(0xcbf29ce484222325u64, hash);
    (u128::from(first) << 64) | u128::from(second)
}

fn format_backfill_id(id: u128) -> String {
    let hex = format!("{id:032X}");
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

fn parse_backfill_id(id: &str) -> Option<u128> {
    let mut parts = id.split('-');
    let mut value = 0;
    for width in [8, 4, 4, 4, 12] {
        let part = parts.next()?;
        if part.len() != width || !part.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        value = (value << (width * 4)) | u128::from_str_radix(part, 16).ok()?;
    }
    parts.next().is_none().then_some(value)
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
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

#[cfg(test)]
mod tests;

#[test]
fn mcp_expected_errors_do_not_create_user_problems() {
    use crate::*;
    let root = tempfile::tempdir().unwrap();
    let owner = ClientTelemetry::open_service(
        root.path(),
        TelemetryIdentity::new("test", "fixture").unwrap(),
        None,
    )
    .unwrap();
    let fail = |stage, code| {
        let mut op = owner.mcp_call(
            McpEntrypoint::Collaboration,
            McpToolName::Read,
            McpIntentStatus::Missing,
        );
        op.complete_mcp(Outcome::Failure, Some((stage, code)), None);
        assert!(owner.flush());
    };
    fail(
        McpErrorStage::SchemaValidation,
        McpErrorCode::InvalidArgument,
    );
    fail(McpErrorStage::Execution, McpErrorCode::Forbidden);
    assert!(owner.problems("test").unwrap().is_empty());
    fail(McpErrorStage::Persistence, McpErrorCode::Unavailable);
    assert_eq!(owner.problems("test").unwrap().len(), 1);
    owner.shutdown().unwrap();
}
