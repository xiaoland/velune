pub use crate::native::codex_history::{materialize_codex_import, materialize_owned_codex_import};
use crate::{
    conversation::*,
    creation::{DataRetention, Retained},
    native::{Error, Result as NativeResult, codex_history},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

mod bridge;
pub use bridge::set_pin;
mod claude_tasks;
pub use claude_tasks::ClaudeTasks;
pub(crate) use claude_tasks::read_output_file as read_claude_task_output_file;
mod context;
mod failures;
mod pi;
mod summaries;
pub use summaries::{
    AppendCursor, SummaryObservation, SummaryPage, SummarySeed, summaries, summary_page,
};

use bridge::Request;
pub(crate) use context::{ContextExport, claude_replay_contains};
pub use context::{
    export_claude_context_through_turn, export_codex_context_through_turn,
    export_codex_context_with_summary, export_context, export_context_before,
    export_context_without_many,
};
pub use pi::{
    PiForkBoundary, PiListing, PiSessionFile, PiSessionSummary, delete_pi_message,
    export_pi_context, export_pi_context_before, export_pi_context_through_turn, fork_pi_session,
    list_pi, list_pi_page, manage_pi, pi_reference, pi_session_id, read_pi, read_pi_for_trajectory,
    read_pi_with_summary,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryFailureKind {
    InvalidConfiguration,
    UnsupportedProvider,
    Transport,
    Spawn,
    Timeout,
    ProcessExit,
    CageGuestUnavailable,
    CageShareUnmounted,
    CageShareRequired,
    BridgeContract,
    SessionNotFound,
    AmbiguousSession,
    ProviderRead,
}
impl HistoryFailureKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidConfiguration => "invalid_configuration",
            Self::UnsupportedProvider => "unsupported_provider",
            Self::Transport => "transport",
            Self::Spawn => "spawn",
            Self::Timeout => "timeout",
            Self::ProcessExit => "process_exit",
            Self::CageGuestUnavailable => crate::execution::CAGE_GUEST_UNAVAILABLE,
            Self::CageShareUnmounted => crate::execution::CAGE_SHARE_UNMOUNTED,
            Self::CageShareRequired => crate::execution::CAGE_SHARE_REQUIRED,
            Self::BridgeContract => "bridge_contract",
            Self::SessionNotFound => "session_not_found",
            Self::AmbiguousSession => "ambiguous_session",
            Self::ProviderRead => "provider_read",
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("history {phase}: {kind:?}")]
pub struct HistoryError {
    kind: HistoryFailureKind,
    phase: &'static str,
    detail: String,
    version_out_of_range: Option<Box<crate::version::VersionOutOfRange>>,
}
impl HistoryError {
    fn new(kind: HistoryFailureKind, phase: &'static str) -> Self {
        Self {
            kind,
            phase,
            detail: String::new(),
            version_out_of_range: None,
        }
    }
    fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }
    pub fn kind(&self) -> HistoryFailureKind {
        self.kind
    }
    pub fn code(&self) -> &'static str {
        self.kind.code()
    }
    pub fn phase(&self) -> &'static str {
        self.phase
    }
    pub fn version_out_of_range(&self) -> Option<&crate::version::VersionOutOfRange> {
        self.version_out_of_range.as_deref()
    }
    pub fn full_message(&self) -> String {
        let base = format!(
            "会话历史读取失败（阶段：{}，类别：{}）",
            self.phase(),
            self.code()
        );
        if self.detail.is_empty() {
            base
        } else {
            format!("{base} 原始错误：{}", self.detail)
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct HistoryConfig {
    pub kind: RuntimeKind,
    pub execution: crate::execution::ExecutionTarget,
    pub environment_settings: crate::execution::RuntimeEnvironmentSettings,
    pub os_home: Option<PathBuf>,
    pub binary: PathBuf,
    pub node_binary: PathBuf,
    pub resources_directory: PathBuf,
    pub root: PathBuf,
    pub home: PathBuf,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    #[serde(default)]
    pub native_read_state: Option<NativeReadState>,
    pub native_id: String,
    pub title: ConversationTitle,
    pub cwd: Option<String>,
    #[serde(deserialize_with = "failures::bridge_messages")]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub pending_interactions: Vec<RuntimeInteraction>,
    #[serde(default)]
    pub executions: Executions,
    #[serde(default)]
    pub can_resume: bool,
    #[serde(skip)]
    pub native_turns: Vec<(String, Option<TurnOutcome>)>,
    #[serde(skip)]
    pub legacy_codex: bool,
}

pub fn restart_resume_digest(
    cwd: Option<&str>,
    messages: &[Message],
    executions: &Executions,
    native_turns: &[(String, Option<TurnOutcome>)],
) -> serde_json::Result<String> {
    let mut digest = Sha256::new();
    digest.update(b"velune-restart-resume-history-v1\0");
    digest.update(serde_json::to_vec(&cwd)?);
    digest.update([0]);
    for message in messages {
        digest.update(serde_json::to_vec(&(
            &message.id,
            &message.role,
            message.completed,
            &message.blocks,
            &message.branch_point,
            &message.turn_settings,
        ))?);
        // Keep existing restart receipts valid for histories without these facts.
        if message.agent_source.is_some() || message.phase.is_some() {
            digest.update(serde_json::to_vec(&(&message.agent_source, message.phase))?);
        }
    }
    digest.update([0]);
    for record in &executions.records {
        digest.update(serde_json::to_vec(record)?);
    }
    digest.update([0]);
    digest.update(serde_json::to_vec(native_turns)?);
    Ok(format!("v1:{:x}", digest.finalize()))
}

pub struct CodexHistoryPage {
    pub summary: ConversationSummary,
    pub history: History,
    pub older_cursor: Option<String>,
    pub turn_settings_head: Option<crate::conversation::HeadTurnSettings>,
    pub thread_usage: Option<crate::conversation::TurnUsage>,
    pub file_revision: Option<String>,
}

/// A browser can decline an ineligible page. Opening a transcript may instead
/// return an entire read-only child. Submission only needs the writable head.
pub enum HistoryPageRequest {
    Browse { before: Option<String> },
    Transcript { before: Option<String> },
    Submission,
}

impl HistoryPageRequest {
    pub fn before(&self) -> Option<&str> {
        match self {
            Self::Browse { before } | Self::Transcript { before } => before.as_deref(),
            Self::Submission => None,
        }
    }
}

pub enum HistoryPageRead<T> {
    Unavailable,
    Unchanged,
    Loaded(T),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    native_id: String,
    title: ConversationTitle,
    cwd: Option<String>,
    updated_at_unix_ms: Option<i64>,
    created_at_unix_ms: Option<i64>,
    #[serde(default)]
    parent_native_id: Option<String>,
    #[serde(default)]
    first_user_text: Option<String>,
    #[serde(default)]
    native_activity: Option<velune_conversation::NativeConversationActivity>,
    #[serde(default)]
    content_version: Option<velune_conversation::ContentVersion>,
    /// The client that wrote the session (Claude Code's `entrypoint`).
    #[serde(default)]
    entrypoint: Option<String>,
}
impl Summary {
    fn for_runtime(self, runtime_id: &str) -> ConversationSummary {
        ConversationSummary {
            initiator: velune_conversation::classify_claude_entrypoint(self.entrypoint.as_deref())
                .initiator
                .or_else(|| {
                    self.first_user_text
                        .as_deref()
                        .and_then(velune_conversation::ConversationInitiator::from_first_user_text)
                }),
            native_read_state: None,
            native_activity: self.native_activity,
            content_version: self.content_version,
            can_rename: false,
            can_delete: false,
            id: format!("{runtime_id}:{}", self.native_id),
            title: self.title,
            updated_at_unix_ms: self.updated_at_unix_ms,
            created_at_unix_ms: self.created_at_unix_ms,
            runtime_id: runtime_id.into(),
            cwd: self.cwd,
            parent_conversation_id: self
                .parent_native_id
                .map(|parent| format!("{runtime_id}:{parent}")),
            fork_parent_id: None,
        }
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct List {
    contract_version: u32,
    sessions: Vec<Summary>,
    #[serde(default)]
    observations: std::collections::HashMap<String, SummaryObservation>,
    #[serde(default)]
    failures: Vec<BridgeFailure>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Read {
    contract_version: u32,
    history: History,
    summary: Option<Summary>,
    revision: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadEnvelope {
    contract_version: Option<u32>,
    native_id: Option<String>,
    #[serde(default)]
    unchanged: bool,
    error: Option<BridgeFailure>,
}
#[derive(Deserialize)]
struct BridgeFailure {
    #[serde(rename = "code")]
    code: String,
    #[serde(default)]
    detail: String,
}
fn bridge_error(code: &str, detail: &str, phase: &'static str) -> HistoryError {
    let kind = match code {
        "session_not_found" => HistoryFailureKind::SessionNotFound,
        "ambiguous_session" => HistoryFailureKind::AmbiguousSession,
        "provider_read" => HistoryFailureKind::ProviderRead,
        _ => HistoryFailureKind::BridgeContract,
    };
    HistoryError::new(kind, phase).with_detail(detail)
}

pub fn list_codex(
    config: &HistoryConfig,
    runtime_id: &str,
) -> Result<Retained<Vec<ConversationSummary>>, HistoryError> {
    if config.kind != crate::version::RuntimeKind::Codex166 {
        return Err(HistoryError::new(
            HistoryFailureKind::UnsupportedProvider,
            "validate",
        ));
    }
    codex_history::list_codex_history_at(config, runtime_id, false)
        .map_err(|error| native_history_error(error, "native_list"))
}

fn decode_list(bytes: &[u8], phase: &'static str) -> Result<List, HistoryError> {
    let result: List = serde_json::from_slice(bytes).map_err(|error| {
        HistoryError::new(HistoryFailureKind::BridgeContract, phase).with_detail(error.to_string())
    })?;
    if result.contract_version != 1 {
        return Err(HistoryError::new(HistoryFailureKind::BridgeContract, phase));
    }
    if !result.failures.is_empty() {
        tracing::warn!(target: "velune_agent_runtime", event = "history_entries_skipped", phase, skipped = result.failures.len(), causes = ?result.failures.iter().map(|failure| (&failure.code, &failure.detail)).collect::<Vec<_>>());
    }
    Ok(result)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexedSession {
    pub path: Option<PathBuf>,
    pub native_id: String,
    pub revision: String,
    pub modified_at_unix_ms: Option<i64>,
    pub created_at_unix_ms: Option<i64>,
    pub cwd: Option<String>,
    /// Creating client stamped in the file head, read in the same pass as the index.
    #[serde(default)]
    pub entrypoint: Option<String>,
    pub native_pin: Option<bool>,
}
impl IndexedSession {
    pub fn initiator(&self) -> Option<velune_conversation::ConversationInitiator> {
        velune_conversation::classify_claude_entrypoint(self.entrypoint.as_deref()).initiator
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    contract_version: u32,
    entries: Vec<IndexedSession>,
}

pub fn index(config: &HistoryConfig) -> Result<Vec<IndexedSession>, HistoryError> {
    if !matches!(
        config.kind,
        crate::version::RuntimeKind::ClaudeCode | crate::version::RuntimeKind::DeepSeek
    ) {
        return Err(HistoryError::new(
            HistoryFailureKind::UnsupportedProvider,
            "validate",
        ));
    }
    decode_index(Request::Index.run(config, "")?, "index")
}

pub fn preview_claude_index(
    config: &HistoryConfig,
    runtime_id: &str,
    limit: usize,
    included: &[String],
    excluded: &[String],
) -> Result<Vec<(IndexedSession, ConversationSummary)>, HistoryError> {
    #[derive(Deserialize)]
    struct PreviewEntry {
        #[serde(flatten)]
        index: IndexedSession,
        summary: Summary,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Preview {
        contract_version: u32,
        entries: Vec<PreviewEntry>,
    }

    let bytes = Request::PreviewIndex {
        limit,
        included,
        excluded,
    }
    .run(config, runtime_id)?;
    let preview: Preview = serde_json::from_slice(&bytes).map_err(|error| {
        HistoryError::new(HistoryFailureKind::BridgeContract, "preview_index")
            .with_detail(error.to_string())
    })?;
    if preview.contract_version != 1 {
        return Err(HistoryError::new(
            HistoryFailureKind::BridgeContract,
            "preview_index",
        ));
    }
    Ok(preview
        .entries
        .into_iter()
        .map(|entry| (entry.index, entry.summary.for_runtime(runtime_id)))
        .collect())
}

fn decode_index(bytes: Vec<u8>, phase: &'static str) -> Result<Vec<IndexedSession>, HistoryError> {
    let result: Index = serde_json::from_slice(&bytes).map_err(|error| {
        HistoryError::new(HistoryFailureKind::BridgeContract, phase).with_detail(error.to_string())
    })?;
    if result.contract_version != 1 {
        return Err(HistoryError::new(HistoryFailureKind::BridgeContract, phase));
    }
    Ok(result.entries)
}

pub fn claude_title(
    config: &HistoryConfig,
    native_id: &str,
) -> Result<Option<String>, HistoryError> {
    if config.kind != RuntimeKind::ClaudeCode {
        return Err(HistoryError::new(
            HistoryFailureKind::UnsupportedProvider,
            "title",
        ));
    }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Title {
        Error { error: BridgeFailure },
        Value { title: Option<String> },
    }
    let bytes = Request::Title { native_id }.run(config, "")?;
    match serde_json::from_slice(&bytes) {
        Ok(Title::Value { title }) => Ok(title),
        Ok(Title::Error { error }) => Err(bridge_error(&error.code, &error.detail, "title")),
        Err(error) => Err(
            HistoryError::new(HistoryFailureKind::BridgeContract, "title")
                .with_detail(error.to_string()),
        ),
    }
}

pub fn list_archived(
    config: &HistoryConfig,
    runtime_id: &str,
) -> Result<Retained<Vec<ConversationSummary>>, HistoryError> {
    if config.kind != crate::version::RuntimeKind::Codex166 {
        return Ok(Retained::from_parts(Vec::new(), DataRetention::default()));
    }
    codex_history::list_codex_history_at(config, runtime_id, true)
        .map_err(|error| native_history_error(error, "native_list"))
}
pub fn read_summary(
    config: &HistoryConfig,
    runtime_id: &str,
    native_id: &str,
) -> NativeResult<Option<Retained<(ConversationSummary, bool)>>> {
    if config.kind != crate::version::RuntimeKind::Codex166 {
        return Ok(None);
    }
    codex_history::read_codex_summary_at(config, runtime_id, native_id)
}

pub fn read_codex_draft_summary(
    config: &HistoryConfig,
    runtime_id: &str,
    native_id: &str,
) -> NativeResult<Option<Retained<(ConversationSummary, bool)>>> {
    if config.kind != crate::version::RuntimeKind::Codex166 {
        return Ok(None);
    }
    codex_history::read_codex_draft_summary_at(config, runtime_id, native_id)
}

pub fn codex_requires_portable_summary(
    config: &HistoryConfig,
    native_id: &str,
) -> NativeResult<bool> {
    if config.kind != crate::version::RuntimeKind::Codex166 {
        return Err(Error::with_code(
            "portable compaction summary checks are only supported for Codex",
            "unsupported",
        ));
    }
    codex_history::codex_requires_portable_summary(config, native_id)
}

pub fn codex_thread_model(
    config: &HistoryConfig,
    native_id: &str,
) -> NativeResult<Retained<(String, String)>> {
    if config.kind != crate::version::RuntimeKind::Codex166 {
        return Err(Error::with_code(
            "Codex thread model lookup is only supported for Codex",
            "unsupported",
        ));
    }
    codex_history::codex_thread_model(config, native_id)
}

pub fn codex_models_for_provider(
    config: &HistoryConfig,
    provider_id: &str,
) -> NativeResult<Retained<Vec<crate::native::ModelOption>>> {
    if config.kind != crate::version::RuntimeKind::Codex166 {
        return Err(Error::with_code(
            "Codex model catalog is only supported for Codex",
            "unsupported",
        ));
    }
    codex_history::codex_models_for_provider(config, provider_id)
}

pub use codex_history::{recover_codex_handoff_summary, verify_codex_handoff_summary_source};

pub fn read_codex_with_summary(
    config: &HistoryConfig,
    runtime_id: &str,
    native_id: &str,
) -> Result<Retained<(ConversationSummary, History)>, HistoryError> {
    if config.kind != crate::version::RuntimeKind::Codex166 {
        return Err(HistoryError::new(
            HistoryFailureKind::UnsupportedProvider,
            "validate",
        ));
    }
    read_codex_history_observed(config, runtime_id, native_id, None)?
        .map(|read| read.map(|read| read.value))
        .ok_or_else(|| HistoryError::new(HistoryFailureKind::BridgeContract, "native_read"))
}

pub fn read_codex_history_observed(
    config: &HistoryConfig,
    runtime_id: &str,
    native_id: &str,
    known_revision: Option<&str>,
) -> Result<Option<ObservedHistory>, HistoryError> {
    codex_history::read_codex_with_summary_at(config, runtime_id, native_id, known_revision)
        .map_err(|error| native_history_error(error, "native_read"))
}

pub fn read_codex_history_page(
    config: &HistoryConfig,
    runtime_id: &str,
    native_id: &str,
    before: Option<&str>,
) -> Result<Option<Retained<CodexHistoryPage>>, HistoryError> {
    match read_codex_history_page_observed(
        config,
        runtime_id,
        native_id,
        &HistoryPageRequest::Browse {
            before: before.map(str::to_owned),
        },
        None,
    )? {
        HistoryPageRead::Loaded(page) => Ok(Some(page)),
        HistoryPageRead::Unavailable | HistoryPageRead::Unchanged => Ok(None),
    }
}

pub fn read_codex_history_page_observed(
    config: &HistoryConfig,
    runtime_id: &str,
    native_id: &str,
    request: &HistoryPageRequest,
    known_revision: Option<&str>,
) -> Result<HistoryPageRead<Retained<CodexHistoryPage>>, HistoryError> {
    if config.kind != crate::version::RuntimeKind::Codex166 {
        return Ok(HistoryPageRead::Unavailable);
    }
    codex_history::read_codex_history_page_at(
        config,
        runtime_id,
        native_id,
        request,
        known_revision,
    )
    .map_err(|error| native_history_error(error, "native_read"))
}

pub fn read(
    config: &HistoryConfig,
    runtime_id: &str,
    native_id: &str,
) -> Result<Retained<History>, HistoryError> {
    if config.kind == crate::version::RuntimeKind::Codex166 {
        return codex_history::read_codex_history_at(config, runtime_id, native_id)
            .map_err(|error| native_history_error(error, "native_read"));
    }
    Ok(Retained::from_parts(
        read_bridge(config, runtime_id, native_id)?.history,
        DataRetention::default(),
    ))
}

pub fn read_bridge_with_summary(
    config: &HistoryConfig,
    runtime_id: &str,
    native_id: &str,
    known_revision: Option<&str>,
) -> Result<Option<ObservedHistory>, HistoryError> {
    let Some(read) = read_bridge_observed(config, runtime_id, native_id, known_revision)? else {
        return Ok(None);
    };
    let summary = read
        .summary
        .filter(|summary| summary.native_id == native_id)
        .ok_or_else(|| HistoryError::new(HistoryFailureKind::BridgeContract, "read_summary"))?;
    Ok(Some(Retained::from_parts(
        FileHistory {
            value: (summary.for_runtime(runtime_id), read.history),
            revision: read.revision,
        },
        DataRetention::default(),
    )))
}

/// A complete history read and its summary from the same file revision.
pub type ObservedHistory = Retained<FileHistory<(ConversationSummary, History)>>;

pub struct FileHistory<T> {
    pub value: T,
    pub revision: Option<String>,
}

pub(crate) const TURN_USAGE_TAIL_BYTES: u64 = 2 * 1024 * 1024;

pub(crate) fn read_native_turn_usage(
    config: &HistoryConfig,
    native_id: &str,
    anchor_id: &str,
) -> Result<Option<crate::conversation::TurnUsage>, HistoryError> {
    Ok(read_native_turn_facts(config, native_id, anchor_id)?.usage)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NativeTurnFacts {
    contract_version: u32,
    native_id: String,
    pub usage: Option<crate::conversation::TurnUsage>,
    pub user_message_id: Option<String>,
}

pub(crate) fn read_native_turn_facts(
    config: &HistoryConfig,
    native_id: &str,
    anchor_id: &str,
) -> Result<NativeTurnFacts, HistoryError> {
    let bytes = Request::TurnUsage {
        native_id,
        anchor_id,
        tail_bytes: TURN_USAGE_TAIL_BYTES,
    }
    .run(config, "")?;
    let result: NativeTurnFacts = serde_json::from_slice(&bytes).map_err(|error| {
        HistoryError::new(HistoryFailureKind::BridgeContract, "turn_usage")
            .with_detail(error.to_string())
    })?;
    if result.contract_version != 1 || result.native_id != native_id {
        return Err(HistoryError::new(
            HistoryFailureKind::BridgeContract,
            "turn_usage",
        ));
    }
    Ok(result)
}

fn read_bridge(
    config: &HistoryConfig,
    runtime_id: &str,
    native_id: &str,
) -> Result<Read, HistoryError> {
    read_bridge_observed(config, runtime_id, native_id, None)?
        .ok_or_else(|| HistoryError::new(HistoryFailureKind::BridgeContract, "read"))
}

fn read_bridge_observed(
    config: &HistoryConfig,
    runtime_id: &str,
    native_id: &str,
    known_revision: Option<&str>,
) -> Result<Option<Read>, HistoryError> {
    let bytes = Request::Read {
        native_id,
        known_revision,
    }
    .run(config, runtime_id)?;
    let contract = |error: serde_json::Error| {
        HistoryError::new(HistoryFailureKind::BridgeContract, "read").with_detail(error.to_string())
    };
    // The envelope decides whether a history follows at all; the history itself goes
    // straight into typed messages, never through a second whole-document tree.
    let envelope: ReadEnvelope = serde_json::from_slice(&bytes).map_err(contract)?;
    if let Some(error) = envelope.error {
        return Err(bridge_error(&error.code, &error.detail, "read"));
    }
    if known_revision.is_some()
        && envelope.unchanged
        && envelope.contract_version == Some(1)
        && envelope.native_id.as_deref() == Some(native_id)
    {
        return Ok(None);
    }
    let result: Read = serde_json::from_slice(&bytes).map_err(contract)?;
    drop(bytes);
    if result.contract_version != 1 || result.history.native_id != native_id {
        return Err(HistoryError::new(
            HistoryFailureKind::BridgeContract,
            "read",
        ));
    }
    Ok(Some(result))
}

fn native_history_error(error: Error, phase: &'static str) -> HistoryError {
    tracing::warn!(target:"velune_agent_runtime",event="history_native_failed",phase,runtime_family="codex",native_code=error.code());
    let kind = cage_history_kind(error.code()).unwrap_or(HistoryFailureKind::ProviderRead);
    let mut history = HistoryError::new(kind, phase).with_detail(error.detail());
    history.version_out_of_range = error.version_out_of_range().cloned().map(Box::new);
    history
}

fn cage_history_kind(code: &str) -> Option<HistoryFailureKind> {
    Some(match code {
        crate::execution::CAGE_GUEST_UNAVAILABLE => HistoryFailureKind::CageGuestUnavailable,
        crate::execution::CAGE_SHARE_UNMOUNTED => HistoryFailureKind::CageShareUnmounted,
        crate::execution::CAGE_SHARE_REQUIRED => HistoryFailureKind::CageShareRequired,
        _ => return None,
    })
}

#[cfg(test)]
mod restart_resume_tests;
