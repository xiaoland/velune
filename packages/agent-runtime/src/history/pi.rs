use super::{Error, FileHistory, NativeResult};
use serde::Deserialize;
use serde_json::json;
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiSessionFile {
    pub path: String,
    #[serde(default)]
    pub parent_path: Option<String>,
    #[serde(default)]
    pub fork_parent_path: Option<String>,
    pub session_id: Option<String>,
    pub size: String,
    pub mtime_ns: String,
    pub revision: Option<String>,
    #[serde(default)]
    pub unstable: bool,
    pub modified_at_unix_ms: Option<i64>,
    pub cwd: Option<String>,
    pub created_at_unix_ms: Option<i64>,
}
impl PiSessionFile {
    // A parent's logical ID can change when a duplicate appears, even if
    // the child file is untouched. Include the resolved references.
    pub fn identity(&self, references: &std::collections::BTreeMap<String, String>) -> String {
        let resolve = |path: &String| {
            references
                .get(path)
                .cloned()
                .unwrap_or_else(|| path.clone())
        };
        serde_json::json!([
            self.path,
            self.revision,
            self.size,
            self.mtime_ns,
            self.parent_path.as_ref().map(resolve),
            self.fork_parent_path.as_ref().map(resolve)
        ])
        .to_string()
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiSessionSummary {
    pub path: String,
    pub session_id: Option<String>,
    #[serde(default)]
    pub parent_path: Option<String>,
    #[serde(default)]
    pub fork_parent_path: Option<String>,
    pub cwd: Option<String>,
    pub name: Option<String>,
    pub created_unix_ms: Option<i64>,
    pub modified_unix_ms: Option<i64>,
    #[serde(default)]
    pub content_version: Option<velune_conversation::ContentVersion>,
    pub first_message: Option<String>,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiListing {
    contract_version: u32,
    pub files: Vec<PiSessionFile>,
    pub sessions: Vec<PiSessionSummary>,
}

pub fn pi_session_id(reference: &str) -> Option<&str> {
    reference
        .strip_prefix("pi-session:")
        .filter(|id| !id.is_empty() && !id.chars().any(char::is_control))
}

pub fn pi_reference(runtime_id: &str, session_id: Option<&str>, path: &str) -> String {
    match session_id.filter(|id| !id.is_empty() && !id.chars().any(char::is_control)) {
        Some(id) => format!("{runtime_id}:pi-session:{id}"),
        None => format!("{runtime_id}:{path}"),
    }
}

impl PiListing {
    pub fn references(&self, runtime_id: &str) -> std::collections::BTreeMap<String, String> {
        let mut counts = std::collections::BTreeMap::new();
        for id in self
            .files
            .iter()
            .filter_map(|file| file.session_id.as_deref())
        {
            *counts.entry(id).or_insert(0usize) += 1;
        }
        self.files
            .iter()
            .map(|file| {
                let unique = file.session_id.as_deref().filter(|id| counts[id] == 1);
                (
                    file.path.clone(),
                    pi_reference(runtime_id, unique, &file.path),
                )
            })
            .collect()
    }
}

pub fn list_pi(config: &crate::Config, read: &[String]) -> NativeResult<PiListing> {
    list_pi_page(config, read, &std::collections::HashMap::new())
}

pub fn list_pi_page(
    config: &crate::Config,
    read: &[String],
    paths: &std::collections::HashMap<String, std::path::PathBuf>,
) -> NativeResult<PiListing> {
    let input = serde_json::to_vec(&json!({ "want": read, "paths":paths }))
        .map_err(|error| Error::new(format!("Pi 历史列表请求无效：{error}")))?;
    let listing: PiListing =
        serde_json::from_value(execute_pi(config, PiOperation::List, Some(input))?)
            .map_err(|error| Error::new(format!("Pi 历史 SDK 格式不匹配：{error}")))?;
    if listing.contract_version != 3 {
        return Err(Error::new("Pi 历史列表契约版本不匹配"));
    }
    Ok(listing)
}
pub fn read_pi(config: &crate::Config, session: &Path) -> NativeResult<serde_json::Value> {
    execute_pi(
        config,
        PiOperation::Inspect(session, Inspection::Messages),
        None,
    )
}

pub fn read_pi_with_summary(
    config: &crate::Config,
    session: &Path,
    known_revision: Option<&str>,
) -> NativeResult<Option<FileHistory<(PiSessionSummary, serde_json::Value)>>> {
    inspect_pi_with_summary(config, session, SummaryRead::Observed(known_revision))
}

pub fn read_pi_for_trajectory(
    config: &crate::Config,
    session: &Path,
) -> NativeResult<FileHistory<(PiSessionSummary, serde_json::Value)>> {
    inspect_pi_with_summary(config, session, SummaryRead::Trajectory)?
        .ok_or_else(|| Error::new("Pi 未返回原生会话"))
}

fn inspect_pi_with_summary(
    config: &crate::Config,
    session: &Path,
    read: SummaryRead<'_>,
) -> NativeResult<Option<FileHistory<(PiSessionSummary, serde_json::Value)>>> {
    let mut value = execute_pi(
        config,
        PiOperation::Inspect(session, Inspection::WithSummary(read)),
        None,
    )?;
    if matches!(read, SummaryRead::Observed(Some(_))) && value["unchanged"] == true {
        return Ok(None);
    }
    let summary: PiSessionSummary = serde_json::from_value(
        value
            .get_mut("summary")
            .map(serde_json::Value::take)
            .unwrap_or_default(),
    )
    .map_err(|error| Error::new(format!("Pi 历史摘要格式不匹配：{error}")))?;
    if Path::new(&summary.path).as_os_str() != session.as_os_str() {
        return Err(Error::new("Pi 返回不同的原生会话"));
    }
    let revision = value["revision"].as_str().map(str::to_owned);
    Ok(Some(FileHistory {
        value: (summary, value),
        revision,
    }))
}
pub fn export_pi_context(
    config: &crate::Config,
    session: &Path,
) -> NativeResult<crate::import::Context> {
    let value = execute_pi(config, PiOperation::ExportContext(session), None)?;
    crate::import::Context::parse(
        &serde_json::to_vec(&value).map_err(|error| Error::new(error.to_string()))?,
    )
}

pub fn export_pi_context_before(
    config: &crate::Config,
    session: &Path,
    message_id: &str,
) -> NativeResult<crate::import::Context> {
    let value = execute_pi(config, PiOperation::ExportBefore(session, message_id), None)?;
    crate::import::Context::parse_before(
        &serde_json::to_vec(&value).map_err(|error| Error::new(error.to_string()))?,
    )
}

pub fn export_pi_context_through_turn(
    config: &crate::Config,
    session: &Path,
    user_message_id: &str,
    through_entry_id: &str,
) -> NativeResult<crate::import::Context> {
    let value = execute_pi(
        config,
        PiOperation::ExportThroughTurn(session, user_message_id, through_entry_id),
        None,
    )?;
    crate::import::Context::parse(
        &serde_json::to_vec(&value).map_err(|error| Error::new(error.to_string()))?,
    )
}

#[derive(Clone, Copy)]
pub enum PiForkBoundary<'a> {
    ThroughEntry(&'a str),
    ThroughTurn {
        user: &'a str,
        through: &'a str,
    },
    BeforeEntry(&'a str),
    BeforeEditedEntry {
        entry: &'a str,
        expected_digest: &'a str,
    },
}

pub fn fork_pi_session(
    config: &crate::Config,
    source: &Path,
    boundary: PiForkBoundary<'_>,
) -> NativeResult<std::path::PathBuf> {
    let (position, entry, through, expected_digest) = match boundary {
        PiForkBoundary::ThroughEntry(entry) => ("at", entry, None, None),
        PiForkBoundary::ThroughTurn { user, through } => ("turn", user, Some(through), None),
        PiForkBoundary::BeforeEntry(entry) => ("before", entry, None, None),
        PiForkBoundary::BeforeEditedEntry {
            entry,
            expected_digest,
        } => ("before", entry, None, Some(expected_digest)),
    };
    let input = serde_json::to_vec(
        &json!({"position":position,"entryId":entry,"throughEntryId":through,"expectedDigest":expected_digest}),
    )
    .map_err(|error| Error::new(error.to_string()))?;
    let value = execute_pi(config, PiOperation::Fork(source), Some(input))
        .map_err(|error| Error::with_code(error.to_string(), "fork_outcome_unknown"))?;
    if let Some(error) = value["error"].as_str() {
        let code = match value["code"].as_str() {
            Some("fork_rejected") => "fork_rejected",
            Some("fork_created") => "fork_created",
            _ => "fork_outcome_unknown",
        };
        return Err(Error::with_code(error, code));
    }
    let path = value["path"]
        .as_str()
        .map(std::path::PathBuf::from)
        .filter(|path| config.execution.validate_path(path).is_ok())
        .ok_or_else(|| Error::with_code("Pi 分叉没有返回原生身份", "fork_outcome_unknown"))?;
    Ok(path)
}

pub fn manage_pi(config: &crate::Config, session: &Path, title: Option<&str>) -> NativeResult<()> {
    let (operation, input) = match title {
        Some(title) => (
            PiOperation::Rename(session),
            Some(
                serde_json::to_vec(&json!({"title":title}))
                    .map_err(|error| Error::new(format!("Pi 会话修改请求无效：{error}")))?,
            ),
        ),
        None => (PiOperation::Delete(session), None),
    };
    let result = execute_pi(config, operation, input)?;
    if result["ok"] != true {
        return Err(Error::new("Pi 会话修改未确认"));
    }
    Ok(())
}
pub fn delete_pi_message(
    config: &crate::Config,
    session: &Path,
    message_id: &str,
    truncate: bool,
    expected_digest: &str,
    backup_directory: &Path,
) -> NativeResult<()> {
    let input = serde_json::to_vec(&json!({
        "messageId":message_id, "truncate":truncate,
        "expectedDigest":expected_digest, "backupDirectory":backup_directory
    }))
    .map_err(|error| Error::new(error.to_string()))?;
    let result = execute_pi(config, PiOperation::DeleteMessage(session), Some(input))?;
    if result["ok"] != true {
        return Err(Error::new("Pi 消息删除未确认"));
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum SummaryRead<'a> {
    Observed(Option<&'a str>),
    Trajectory,
}

enum Inspection<'a> {
    Messages,
    WithSummary(SummaryRead<'a>),
}

enum PiOperation<'a> {
    List,
    Inspect(&'a Path, Inspection<'a>),
    ExportContext(&'a Path),
    ExportBefore(&'a Path, &'a str),
    ExportThroughTurn(&'a Path, &'a str, &'a str),
    Fork(&'a Path),
    Rename(&'a Path),
    Delete(&'a Path),
    DeleteMessage(&'a Path),
}
fn execute_pi(
    config: &crate::Config,
    operation: PiOperation<'_>,
    input: Option<Vec<u8>>,
) -> NativeResult<serde_json::Value> {
    let node = config
        .node_binary
        .as_ref()
        .filter(|path| config.execution.validate_path(path).is_ok())
        .ok_or_else(|| Error::new("Pi 历史 Node 路径无效"))?;
    let helper = config
        .sdk_helper
        .as_ref()
        .filter(|path| config.execution.validate_path(path).is_ok())
        .ok_or_else(|| Error::new("Pi 历史 SDK helper 路径无效"))?;
    let mut command = velune_process::command(node);
    let agent_dir = config
        .agent_dir
        .as_ref()
        .filter(|path| config.execution.validate_path(path).is_ok())
        .ok_or_else(|| Error::new("Pi 历史来源目录无效"))?;
    command
        .arg(helper)
        .arg("--agent-dir")
        .arg(agent_dir)
        .arg("--cli")
        .arg(&config.binary)
        .arg("--runtime-type")
        .arg(crate::version::RuntimeKind::Pi.id());
    match operation {
        PiOperation::List => {}
        PiOperation::ExportContext(session) => {
            command.arg("--export-context").arg(session);
        }
        PiOperation::ExportBefore(session, message_id) => {
            command
                .arg("--export-context")
                .arg(session)
                .arg("--before-message-id")
                .arg(message_id);
        }
        PiOperation::ExportThroughTurn(session, user_message_id, through_entry_id) => {
            command
                .arg("--export-context")
                .arg(session)
                .arg("--through-turn-message-id")
                .arg(user_message_id)
                .arg("--through-entry-id")
                .arg(through_entry_id);
        }
        PiOperation::Fork(session) => {
            command.arg("--fork-session").arg(session);
        }
        PiOperation::Inspect(session, inspection) => {
            let flag = match inspection {
                Inspection::WithSummary(SummaryRead::Trajectory) => "--inspect-isolated-session",
                _ => "--inspect-session",
            };
            command.arg(flag).arg(session);
            if let Inspection::WithSummary(read) = inspection {
                command.arg("--with-summary");
                if let SummaryRead::Observed(Some(revision)) = read {
                    command.args(["--known-revision", revision]);
                }
            }
        }
        PiOperation::Rename(session) => {
            command.arg("--rename-session").arg(session);
        }
        PiOperation::Delete(session) => {
            command.arg("--delete-session").arg(session);
        }
        PiOperation::DeleteMessage(session) => {
            command.arg("--delete-message").arg(session);
        }
    }
    if let Some(root) = &config.session_dir {
        command.arg("--session-dir").arg(root);
    }
    let output = config.execution.output_with_settings(
        command,
        input,
        config.os_home.as_deref(),
        &config.environment_settings,
    )?;
    let value = serde_json::from_slice(&output)
        .map_err(|error| Error::new(format!("Pi 历史 SDK 格式不匹配：{error}")))?;
    crate::projection::validate_pi_executions(&value).map_err(Error::new)?;
    Ok(value)
}
