use crate::conversation::*;
use crate::creation::{DataRetention, Retained};
mod diagnostics;
mod process_lifecycle;
mod send_plan;
use crate::send_plan::{LiveChanges, RelaunchCause, SendHold, SendPlan, SendSettings};
mod retention;
mod turn_usage;
use crate::work::{BackgroundState, BackgroundTask};
use retention::{DataOwner, NativeData, retention_error};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};
use velune_conversation::{AutoCompactionSetting, ModelAutoCompaction};
#[cfg(all(test, unix))]
mod background_tests;
mod claude;
#[cfg(test)]
pub(crate) use claude::spawn_claude_rpc;
#[cfg(feature = "claude-idle-test-support")]
#[doc(hidden)]
pub use claude::wakeups::{ClaudeIdleTimeoutOverride, override_claude_idle_timeout_for_test};
mod claude_background;
mod claude_composed;
mod claude_loaded;
pub use claude_loaded::ReportedNames;
mod claude_detached;
pub(crate) use claude::claude_failure_evidence;
pub use claude::{ClaudeEditPoints, ClaudeLaterFact, ClaudeLaterState, ClaudeReturnedInput};
pub use claude_composed::ClaudeComposedAcceptance;
#[cfg(all(test, unix))]
mod claude_protocol_tests;
pub use claude::{
    CLAUDE_EFFORT_LEVELS, CLAUDE_USAGE_ARGS, CLAUDE_USAGE_REQUEST, claude_login_directory,
    claude_subscription_usage_at, claude_user_config_directory, rename_claude_session_at,
};
mod codex;
mod codex_activity;
mod codex_fork;
pub use codex_fork::CodexForkPoints;
mod codex_background;
mod interactive_history;
pub(crate) use codex::observe_takeover;
pub use codex::{
    CodexAdmissionError, CodexCommand, CodexDelivery, CodexInterruptDelivery,
    CodexInterruptReceipt, CodexOperationReceipt, CodexOperationTicket, ExternalQueueReceipt,
    ThreadChange, manage_thread, manage_thread_at, observed_resume_provider_matches,
    previous_external_submission, recover_external_archive, release_external_control,
    resume_provider_matches, submit_external_queue, update_read_state,
};
pub use interactive_history::{custom_history_command, interactive_history_command};
pub(crate) mod codex_history;
pub(crate) use codex_history::cleanup_owned_codex_import;
mod codex_handoff_summary;
mod codex_messages;
pub mod codex_projects;
mod codex_questions;
pub use codex_questions::{codex_question_reply, codex_question_reply_text};
mod codex_retry;
mod codex_side;
mod codex_title;
#[cfg(all(test, unix))]
mod question_reconciliation_tests;
pub use codex_handoff_summary::{
    HandoffSummaryArtifact, HandoffSummaryArtifactState, HandoffSummaryCleanupState,
    HandoffSummaryPhase, HandoffSummaryRequest, HandoffSummaryStatus,
};
pub use codex_history::{
    HandoffSummaryRecovery, codex_context_provider, materialize_owned_codex_import,
};
mod deepseek;
pub(crate) mod rpc;
use rpc::dependencies::{Dependencies, DependencyOwner};
#[derive(thiserror::Error, Debug)]
#[error("{detail}")]
pub struct Error {
    detail: String,
    code: &'static str,
    user_message: Option<String>,
    version_out_of_range: Option<Box<crate::version::VersionOutOfRange>>,
}
impl Error {
    pub(crate) fn new(detail: impl Into<String>) -> Self {
        Self::with_code(detail, "internal")
    }
    pub(crate) fn with_code(detail: impl Into<String>, code: &'static str) -> Self {
        Self {
            detail: detail.into(),
            code,
            user_message: None,
            version_out_of_range: None,
        }
    }
    pub(crate) fn with_version_out_of_range(
        mut self,
        version: crate::version::VersionOutOfRange,
    ) -> Self {
        self.version_out_of_range = Some(Box::new(version));
        self
    }
    pub fn version_out_of_range(&self) -> Option<&crate::version::VersionOutOfRange> {
        self.version_out_of_range.as_deref()
    }
    pub(crate) fn with_user_message(mut self, message: &str) -> Self {
        let truncated: String = message
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(300)
            .collect();
        let message = velune_conversation::sanitize_upstream_failure_text(&truncated);
        if !message.is_empty() {
            self.user_message = Some(message);
        }
        self
    }
    pub fn user_message(&self) -> Option<&str> {
        self.user_message.as_deref()
    }
    /// Only errors that establish the original conversation was not mutated
    /// may authorize rebuilding an edit.
    pub fn rewind_safe_to_rebuild(&self) -> bool {
        matches!(
            self.code,
            "claude_replay_boundary_unavailable" | "rewind_rejected" | "fork_rejected"
        )
    }
    pub fn code(&self) -> &'static str {
        self.code
    }
    pub(crate) fn detail(&self) -> &str {
        &self.detail
    }
}
impl From<crate::execution::Error> for Error {
    fn from(error: crate::execution::Error) -> Self {
        let code = error.code();
        Self::with_code(error.into_detail(), code)
    }
}
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NativeKind {
    Codex166,
    DeepSeek,
    ClaudeCode,
}
impl NativeKind {
    pub fn runtime_kind(self) -> crate::version::RuntimeKind {
        use crate::version::RuntimeKind;
        match self {
            Self::Codex166 => RuntimeKind::Codex166,
            Self::DeepSeek => RuntimeKind::DeepSeek,
            Self::ClaudeCode => RuntimeKind::ClaudeCode,
        }
    }
    pub fn of(kind: crate::version::RuntimeKind) -> Option<Self> {
        use crate::version::RuntimeKind;
        match kind {
            RuntimeKind::Codex166 => Some(Self::Codex166),
            RuntimeKind::DeepSeek => Some(Self::DeepSeek),
            RuntimeKind::ClaudeCode => Some(Self::ClaudeCode),
            RuntimeKind::Pi | RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::Cohub => None,
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
pub struct GatewayInjection {
    pub endpoint: String,
    pub token: String,
    pub model_alias: String,
    pub protocol: String,
    pub context_window: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub reasoning_levels: Option<Vec<String>>,
}
#[derive(Clone)]
pub struct NativeConfig {
    pub execution: crate::execution::ExecutionTarget,
    pub environment_settings: crate::execution::RuntimeEnvironmentSettings,
    pub os_home: Option<PathBuf>,
    pub kind: NativeKind,
    pub binary: PathBuf,
    pub node_binary: Option<PathBuf>,
    pub agent_dir: PathBuf,
    pub resources_directory: PathBuf,
    pub projection_directory: PathBuf,
    pub gateway: Option<GatewayInjection>,
    pub auto_compaction: Option<AutoCompactionSetting>,
    pub mcp_servers: Vec<crate::mcp::Server>,
    pub session_agents: Vec<SessionAgent>,
    pub session_resources: SessionResources,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct SessionResources {
    pub args: Vec<String>,
    pub output_style: Option<String>,
    pub plan: Option<std::sync::Arc<crate::management::session_home::LaunchPlan>>,
    pub acp_servers: Vec<Value>,
}

impl std::fmt::Debug for SessionResources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionResources").finish_non_exhaustive()
    }
}
/// Present only when launching a writer for an existing session identity.
/// Bootstrap RPCs discover capabilities without binding a session.
struct SessionLaunch<'a> {
    pub native_id: &'a str,
    pub cwd: Option<&'a Path>,
    pub claude_start: &'a claude::ClaudeStart,
    pub selection: Option<&'a RuntimeModel>,
    pub effort: Option<&'a str>,
    pub permission_mode: Option<&'a str>,
}

impl SessionLaunch<'_> {
    fn uses_resources(&self) -> bool {
        !matches!(
            self.claude_start,
            claude::ClaudeStart::Side | claude::ClaudeStart::SideContext { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionAgent {
    pub name: String,
    pub description: String,
    pub instructions: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub tools: Vec<String>,
    pub skills: Vec<String>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct RuntimeModel {
    pub provider_id: Option<String>,
    pub id: String,
    pub name: String,
}

pub fn display_model_name(kind: crate::version::RuntimeKind, model_id: &str) -> String {
    velune_conversation::model_variant::display_model_name(kind, model_id)
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelOption {
    pub model: RuntimeModel,
    pub reasoning_efforts: Option<Vec<String>>,
    pub is_default: bool,
}

#[derive(Clone)]
pub struct PendingFork {
    conversation_id: String,
    from: String,
    at: Option<String>,
    name: Option<String>,
}

impl PendingFork {
    pub fn conversation_id(&self) -> &str {
        &self.conversation_id
    }
}

#[derive(Clone)]
struct PendingRequest {
    id: Value,
    background: bool,
    method: String,
    options: Vec<String>,
    question_ids: Vec<String>,
    payload: Value,
}
#[derive(Clone, Copy)]
pub enum CodexCollaborationMode {
    Default,
    Plan,
}

#[derive(Default)]
pub struct NativeResumeContext {
    pub conversation: Option<ConversationSummary>,
    pub empty_import: bool,
    can_resume: bool,
    pending_interactions: Vec<RuntimeInteraction>,
    previous_execution: Option<crate::conversation::ExecutionRecord>,
    previous_user: Option<(String, Option<TurnUsage>)>,
    linked_children: std::collections::BTreeSet<String>,
    sub_agents: Vec<crate::conversation::SubAgent>,
}

impl NativeResumeContext {
    pub fn from_snapshot(source: &ConversationSnapshot) -> Self {
        Self {
            conversation: Some(source.conversation.clone()),
            empty_import: source.messages.is_empty(),
            can_resume: source.follow_up.can_resume,
            pending_interactions: source.pending_interactions.clone(),
            previous_execution: source.executions.latest_work().cloned(),
            previous_user: source
                .messages
                .iter()
                .rev()
                .find(|message| message.role == MessageRole::User)
                .map(|message| (message.id.clone(), message.turn_usage.clone())),
            linked_children: sub_agent_conversations(&source.conversation.id, &source.messages)
                .collect(),
            sub_agents: source.sub_agents.clone(),
        }
    }
}

pub struct NativeSession {
    refresh_executables: Option<Box<ExecutableRefresh>>,
    default_cwd: PathBuf,
    rpc: rpc::RpcClient,
    config: NativeConfig,
    dependencies: Option<Dependencies<Self>>,
    snapshot: Option<ConversationSnapshot>,
    data: NativeData,
    native_id: Option<String>,
    turn_id: Option<String>,
    compacting: bool,
    deepseek_prompt_confirmation: Option<crate::acp::PromptConfirmation>,
    interactions: BTreeMap<String, PendingRequest>,
    available_models: Vec<Value>,
    interaction_sequence: u64,
    live_interaction_sequence: u64,
    epoch: String,
    failed: bool,
    native_selection: Option<RuntimeModel>,
    native_provider: Option<String>,
    shadowed_mcp_servers: std::collections::BTreeSet<String>,
    compaction_message_id: Option<String>,
    sub_agents: std::collections::BTreeSet<String>,
    restart_required: bool,
    reported: Option<ReportedNames>,
    process_ended: bool,
    gateway_turn: bool,
    dsh_history_overlay: bool,
    projecting_history: bool,
    dsh_usage_anchor: Option<String>,
    resumed_user: Option<(String, Option<TurnUsage>)>,
    resumed_execution_members: Vec<String>,
    usage_reads: turn_usage::UsageReads,
    side: bool,
    codex: codex::State,
    claude: claude::State,
    detached: claude_detached::State,
    tunnel: Option<crate::execution::LoopbackTunnel>,
    _mcp: crate::mcp::Prepared,
    _creation_cleanup: Option<std::sync::Arc<crate::creation::ReadAccount>>,
}

pub struct RefreshedExecutables {
    pub binary: PathBuf,
    pub node: Option<PathBuf>,
    pub binary_version: Option<String>,
}

type ExecutableRefresh = dyn Fn(&NativeConfig) -> Result<RefreshedExecutables> + Send;
impl DependencyOwner for NativeSession {
    fn dependencies(&mut self) -> &mut Option<Dependencies<Self>> {
        &mut self.dependencies
    }

    fn rpc(&mut self) -> &mut rpc::RpcClient {
        &mut self.rpc
    }
}

mod branching;
mod opening;
mod projection;
mod session_models;
mod turns;
mod work;

impl NativeSession {
    pub(crate) fn confirmed_native_conversation_id(&self) -> Option<&str> {
        let native = self.native_id.as_deref().filter(|id| !id.is_empty())?;
        if self.config.kind == NativeKind::ClaudeCode
            && self.claude.confirmed_session_id.as_deref() != Some(native)
        {
            return None;
        }
        Some(self.snapshot.as_ref()?.conversation.id.as_str())
    }

    pub fn owns_control(&self, target: &crate::control::Target) -> bool {
        !self.process_ended
            && !self.failed
            && self.native_id.as_deref() == Some(&target.native_id)
            && self.config.kind.runtime_kind() == target.kind()
            && self.config.execution.target_identity_key() == target.execution.target_identity_key()
            && self.config.agent_dir == target.agent_dir
            && self.config.os_home == target.os_home
    }

    pub fn can_handoff_control(&self, target: Option<&crate::control::Target>) -> bool {
        if self.process_ended
            || self.failed
            || self.side
            || self.native_id.is_none()
            || self.gateway_turn
            || self.config.gateway.is_some()
        {
            return false;
        }
        let owns_reported_control = || target.is_some_and(|target| self.owns_control(target));
        match self.config.kind {
            NativeKind::Codex166 => {
                owns_reported_control()
                    && self.native_provider.as_deref() != Some("velune")
                    && self
                        .native_selection
                        .as_ref()
                        .and_then(|model| model.provider_id.as_deref())
                        != Some("velune")
            }
            NativeKind::DeepSeek => owns_reported_control() && !self.dsh_history_overlay,
            NativeKind::ClaudeCode => true,
        }
    }

    fn history_configuration(&self) -> crate::history::HistoryConfig {
        let config = &self.config;
        let sessions = if config.kind == NativeKind::ClaudeCode {
            "projects"
        } else {
            "sessions"
        };
        crate::history::HistoryConfig {
            kind: config.kind.runtime_kind(),
            execution: config.execution.clone(),
            environment_settings: config.environment_settings.clone(),
            os_home: config.os_home.clone(),
            binary: config.binary.clone(),
            node_binary: config.node_binary.clone().unwrap_or_default(),
            resources_directory: config.resources_directory.clone(),
            root: config
                .execution
                .join_path(&config.agent_dir, Path::new(sessions)),
            home: config.agent_dir.clone(),
        }
    }

    pub fn snapshot(&self) -> Option<&ConversationSnapshot> {
        self.snapshot.as_ref()
    }

    pub fn rename(&mut self, title: &str) -> Result<()> {
        if matches!(self.config.kind, NativeKind::Codex166) {
            self.codex_cancel_title();
        }
        let _saved_retention = self.data.try_clone(|_| true)?;
        let id = self
            .native_id
            .as_deref()
            .ok_or_else(|| Error::new("原生会话尚未创建"))?;
        match self.config.kind {
            NativeKind::Codex166 => {
                if self.process_ended {
                    manage_thread_at(
                        &self.history_configuration(),
                        id,
                        ThreadChange::Rename(title),
                    )?;
                } else {
                    self.rpc
                        .request("thread/name/set", &json!({"threadId":id,"name":title}))?;
                }
            }
            NativeKind::ClaudeCode => {
                if let claude::ClaudeStart::Fork { name, .. }
                | claude::ClaudeStart::Fresh { name } = &mut self.claude.start
                {
                    *name = Some(title.into());
                } else if self.process_ended || self.claude.bound_session_id.as_deref() != Some(id)
                {
                    let cwd = self
                        .snapshot
                        .as_ref()
                        .and_then(|view| view.conversation.cwd.as_deref())
                        .map(Path::new)
                        .unwrap_or(&self.default_cwd);
                    rename_claude_session_at(&self.history_configuration(), id, cwd, title)?;
                } else {
                    self.rpc.claude_control(json!({"subtype":"rename_session","title":title,"source":"host","session_id":id}))?;
                }
            }
            NativeKind::DeepSeek => return Err(Error::new("此运行时没有原生会话重命名接口")),
        }
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.conversation.title = conversation_title(Some(title), None);
            snapshot.revision = snapshot.revision.saturating_add(1);
        }
        Ok(())
    }

    pub fn turn_running(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|s| matches!(s.run_state, RunState::Running | RunState::Stopping))
    }
    fn clear_requests(&mut self) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot
                .pending_interactions
                .retain(|interaction| !self.interactions.contains_key(&interaction.id));
        }
        self.interactions.clear();
    }
    pub fn has_pending_requests(&self) -> bool {
        !self.interactions.is_empty()
    }
    pub fn supports_exact_turn_interrupt(&self) -> bool {
        self.config.kind == NativeKind::Codex166 && self.turn_running() && self.turn_id.is_some()
    }

    pub fn is_delegated_question(&self, id: &str) -> bool {
        self.interactions.get(id).is_some_and(|pending| {
            !pending.background
                && matches!(
                    (self.config.kind, pending.method.as_str()),
                    (NativeKind::Codex166, "item/tool/requestUserInput")
                        | (NativeKind::ClaudeCode, "AskUserQuestion")
                )
        })
    }
    pub fn reply(&mut self, interaction_id: &str, reply: RuntimeInteractionReply) -> Result<()> {
        self.ensure_no_pending_commands()?;
        let _copy_retention = self.data.try_clone(
            |owner| matches!(owner, DataOwner::Interaction(id) if id == interaction_id),
        )?;
        let pending = self
            .interactions
            .get(interaction_id)
            .cloned()
            .ok_or_else(|| Error::new("此交互请求已经失效"))?;
        match self.config.kind {
            NativeKind::Codex166 => self.codex_reply(&pending, reply)?,
            NativeKind::DeepSeek => self.dsh_reply(&pending, reply)?,
            NativeKind::ClaudeCode => self.claude_reply(&pending, reply)?,
        };
        self.interactions.remove(interaction_id);
        if let Some(snapshot) = &mut self.snapshot {
            snapshot
                .pending_interactions
                .retain(|i| i.id != interaction_id);
            snapshot.revision += 1;
        }
        Ok(())
    }
    fn ensure_no_pending_commands(&self) -> Result<()> {
        if self.codex.commands.pending() {
            return Err(Error::with_code(
                "Codex command still pending",
                "operation_pending",
            ));
        }
        Ok(())
    }
    fn ensure_idle(&self) -> Result<()> {
        if self.failed {
            return Err(Error::new("运行时连接已关闭，请重新连接"));
        }
        self.ensure_no_pending_commands()?;
        if self.dependencies.is_some() {
            return Err(Error::with_code("运行时正在确认设置", "operation_pending"));
        }
        if self.turn_running() || self.claude_later_pending() {
            Err(Error::new("运行时仍在执行"))
        } else {
            Ok(())
        }
    }
    fn validate_cwd_path(&self, cwd: Option<&Path>) -> Result<()> {
        if let Some(path) = cwd {
            self.config.execution.validate_path(path)?;
        }
        Ok(())
    }

    fn validate_creation_cwd(&self, cwd: Option<&Path>) -> Result<()> {
        if let Some(path) = cwd
            && (self.config.execution.validate_path(path).is_err()
                || !self.config.execution.is_directory(path)?)
        {
            return Err(Error::new("会话工作目录必须是目标主机上的已有绝对目录"));
        }
        Ok(())
    }
}

fn sub_agent_conversations<'a>(
    owner: &'a str,
    messages: &'a [Message],
) -> impl Iterator<Item = String> + 'a {
    messages
        .iter()
        .flat_map(|message| &message.blocks)
        .flat_map(move |block| block.child_links(owner))
        .map(str::to_owned)
}

#[cfg(all(test, unix))]
mod compaction_tests;

#[cfg(all(test, unix))]
mod turn_usage_latency_tests;
