use crate::{Error as RuntimeError, Options as RuntimeOptions};
use crate::{
    config::{GatewayConfig, Protocol, ProviderModel, RuntimeInstance, RuntimeKind},
    conversation::{ConversationHead, ConversationSummary, RunState},
    provider_import,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use velune_agent_runtime::history::{self, HistoryConfig};
use velune_agent_runtime::native::{GatewayInjection, NativeConfig, NativeKind, NativeSession};
use velune_agent_runtime::probe::ProbeCancellation;
use velune_agent_runtime::{
    self as pi, BackgroundWork, Config as PiConfig, LiveConversation, PiProjection,
};

mod startup;

pub(crate) const ACP_LAUNCH_SETTING: &str = "acpLaunch";
mod acp_composition;
mod cohub_agents;
mod cohub_composition;
pub(crate) mod cohub_writes;
mod composer_quota;
pub(crate) mod discovery;
pub(crate) mod executable_health;
mod naming;
mod owner_events;
pub(crate) use owner_events::OwnerEvent;
pub(crate) fn conversation_listing<'a>(
    result: Result<impl Into<Box<crate::ConfigurationSnapshot>>, RuntimeError>,
    runtime_ids: impl IntoIterator<Item = &'a str>,
) -> velune_application_api::ConversationListing {
    use velune_application_api::ConversationListing;
    match result {
        Ok(snapshot) => {
            let snapshot = snapshot.into();
            for runtime_id in runtime_ids {
                if let Some(failure) = snapshot
                    .history_failures
                    .iter()
                    .find(|failure| failure.runtime_id == runtime_id)
                {
                    return ConversationListing::Failed {
                        failure: failure.failure.clone(),
                    };
                }
            }
            ConversationListing::Refreshed { snapshot }
        }
        Err(error) => ConversationListing::Failed {
            failure: crate::conversation_stage_failure("listing", error),
        },
    }
}
pub(crate) mod restart_resume;
mod runtime_address;
mod runtime_auth;
pub(crate) mod shutdown;
mod working_directories;

fn configured_permission_modes(kind: RuntimeKind) -> Vec<crate::config::PermissionMode> {
    velune_agent_runtime::version::variant(kind)
        .permission_modes
        .iter()
        .map(|mode| crate::config::PermissionMode {
            id: mode.id.into(),
            label: mode.label.into(),
            detail: mode.detail.into(),
        })
        .collect()
}

fn runtime_types() -> Vec<crate::config::RuntimeTypeDescriptor> {
    let field = |key: &str,
                 label: &str,
                 kind: crate::conversation::SettingKind,
                 required: bool,
                 value: String,
                 help: &str| {
        crate::conversation::SettingField {
            key: key.into(),
            label: label.into(),
            kind,
            required,
            value,
            options: Vec::new(),
            help: Some(help.into()),
            executable_discovery: None,
        }
    };
    let mut node = field(
        "nodeBinary",
        "Node 可执行文件",
        crate::conversation::SettingKind::FilePath,
        true,
        String::new(),
        "Node 22.19+ 的绝对路径；用于运行时接入与会话历史读取。",
    );
    node.executable_discovery = Some(crate::conversation::ExecutableDiscovery {
        command: "node".into(),
        minimum_version: "22.19.0".into(),
    });
    velune_agent_runtime::version::variants().iter().map(|variant| {
        let mut binary=field("binary","运行时入口",crate::conversation::SettingKind::FilePath,true,String::new(),"当前运行时版本的绝对可执行路径。执行准备时会核对实际版本。");
        if variant.kind==RuntimeKind::Acp {binary.help=Some("支持 ACP v1 的命令或 bridge 的绝对路径；启动参数与环境变量在下方设置，启动时协商协议。".into());}
        if variant.kind == RuntimeKind::Devin {binary.help=Some("Devin CLI 的可执行路径。Velune 使用 devin acp 连接。".into());}
        if let Some((command, minimum)) = variant.executable() {
            binary.executable_discovery = Some(crate::conversation::ExecutableDiscovery {
                command: command.into(),
                minimum_version: minimum.into(),
            });
        }
        let mut runtime_node = node.clone();
        runtime_node.required = variant.kind.runs_on_node();
        if variant.kind == RuntimeKind::Cohub {
            runtime_node.help = Some("Node 24+ 的绝对路径；用于运行 @neta-art/cohub SDK 桥接与本地认证。".into());
            runtime_node.executable_discovery = Some(crate::conversation::ExecutableDiscovery {
                command: "node".into(),
                minimum_version: "24.0.0".into(),
            });
        }
        let mut fields=vec![binary,runtime_node,field("agentDir","运行时目录",crate::conversation::SettingKind::DirectoryPath,variant.kind != RuntimeKind::Cohub,String::new(),match variant.kind {RuntimeKind::ClaudeCode=>"该实例的 CLAUDE_CONFIG_DIR；配置与原生会话目录，不是任务工作目录。",RuntimeKind::Codex166 =>"该实例的 CODEX_HOME；配置与会话根目录，不是任务工作目录。",RuntimeKind::DeepSeek=>"该实例的 DeepSeek Harness 配置与会话根目录，不是任务工作目录。",RuntimeKind::Cohub=>"可选：Cohub 认证与状态目录覆盖；Inherit 模式留空将共享 ~/.config/cohub，指定目录或使用 Managed HOME 可隔离多账号凭据。",_=>"该实例的 Pi 配置与状态根目录，不是任务工作目录。"})];
        if variant.kind.uses_acp_client() {fields.retain(|field| field.key=="binary");}
        if variant.kind==RuntimeKind::Cohub {fields.retain(|field| field.key!="binary");}
        if variant.kind==RuntimeKind::Acp {
            fields.push(field("nativeViewBinary","原生查看程序（可选）",crate::conversation::SettingKind::FilePath,false,String::new(),"原生查看程序的绝对路径。留空使用 ACP 实例的运行时入口。"));
            fields.push(field("nativeViewArgs","原生查看参数（可选）",crate::conversation::SettingKind::Text,false,String::new(),"填写 JSON 字符串数组，例如 [\"--resume\", \"{sessionId}\"]。{sessionId} 代表当前原生会话 ID。留空时隐藏查看入口。"));
        }
        if variant.kind==RuntimeKind::Pi {fields.push(field("sessionDir","会话存储目录",crate::conversation::SettingKind::DirectoryPath,false,String::new(),"覆盖 Pi 默认的会话存储位置；留空采用运行时目录的 sessions，此项不是任务工作目录。"));}
        if variant.kind==RuntimeKind::Cohub {
            fields.push(field("apiBaseUrl","API 地址（可选）",crate::conversation::SettingKind::Text,false,String::new(),"留空使用官方 https://api.cohub.live；自托管实例可填写自定义 http(s) 地址。"));
            fields.push(field("webBaseUrl","网页地址（可选）",crate::conversation::SettingKind::Text,false,String::new(),"用于打开 Cohub 原生会话。自托管的网页与 API 地址不同时填写。"));
            fields.push(field("wsUrl","WebSocket 地址（可选）",crate::conversation::SettingKind::Text,false,String::new(),"留空使用官方 wss://gateway.cohub.live/ws；自托管实例可填写自定义 ws(s) 地址。"));
            fields.push(field("authIssuer","Auth Issuer（可选）",crate::conversation::SettingKind::Text,false,String::new(),"留空使用官方 OIDC Issuer（https://auth.neta.art）。"));
            fields.push(field("authClientId","Auth Client ID（可选）",crate::conversation::SettingKind::Text,false,String::new(),"留空使用 Cohub 官方公开客户端 ID。"));
            fields.push(field("authResource","Auth Resource（可选）",crate::conversation::SettingKind::Text,false,String::new(),"留空使用 Cohub 默认 API Resource。"));
            fields.push(field("authScope","Auth Scope（可选）",crate::conversation::SettingKind::Text,false,String::new(),"留空使用默认 OIDC Scope（openid profile email offline_access）。"));
        }
        if !variant.names_conversations {
            let mut naming = field("automaticNaming", "自动命名兜底", crate::conversation::SettingKind::Choice, false, "false".into(), "原生名称优先；由 Velune 使用所选模型为尚未命名的会话取名。");
            naming.options = vec![crate::conversation::SettingOption { id: "false".into(), label: "关闭".into() }, crate::conversation::SettingOption { id: "true".into(), label: "开启".into() }];
            fields.push(naming);
            fields.push(field("automaticNamingModel", "命名模型", crate::conversation::SettingKind::Text, false, String::new(), "Velune 中配置的模型记录键。"));
            fields.push(field("automaticNamingPrompt", "命名提示词", crate::conversation::SettingKind::Text, false, String::new(), "留空使用默认命名提示词。"));
        }
        crate::config::RuntimeTypeDescriptor {
            id: variant.kind,
            family_id: variant.family_id.into(),
            compatible_versions: variant.versions.describe(),
            can_rename_conversations: variant.can_rename_conversations,
            can_delete_conversations: variant.can_delete_conversations,
            can_side_chat: variant.side_chat.is_supported(),
            launch_options: variant.kind == RuntimeKind::Acp,
            agent_info: variant.kind.uses_acp_client(),
            session_options: variant.kind.uses_acp_client(),
            native_account_quota: crate::native_quota_source::Capture::supported(variant.kind),
            runtime_authentication: variant.kind == RuntimeKind::Cohub,
            remote_resources: !variant.kind.uses_acp_client(),
            supported_protocols: crate::config::runtime_protocols(variant.kind),
            supported_provider_protocols: crate::config::runtime_provider_protocols(variant.kind),
            name: variant.name.into(),
            fields,
            permission_modes: configured_permission_modes(variant.kind),
        }
    }).collect()
}

pub(crate) enum Focus {
    None,
    New,
    Conversation(String),
    Existing(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Login {
    Allows,
    Blocks,
}

#[derive(Default)]
enum ActiveState {
    #[default]
    Empty,
    History(Box<browsing::HistorySnapshot>),
    Pi(Box<pi::PiSession>),
    Native(Box<NativeSession>),
    Acp(Box<velune_agent_runtime::acp::Client>),
    Cohub(Box<velune_agent_runtime::cohub::CohubSession>),
    Pending(Box<execution_workers::PendingExecution>),
}

impl ActiveState {
    fn live(&self) -> Option<&dyn LiveConversation> {
        match self {
            Self::Pi(session) => Some(session.as_ref()),
            Self::Native(session) => Some(session.as_ref()),
            Self::Acp(session) => Some(session.as_ref()),
            Self::Cohub(session) => Some(session.as_ref()),
            Self::Pending(pending) => Some(pending.live()),
            Self::Empty | Self::History(_) => None,
        }
    }
    fn live_mut(&mut self) -> Option<&mut dyn LiveConversation> {
        match self {
            Self::Pi(session) => Some(session.as_mut()),
            Self::Native(session) => Some(session.as_mut()),
            Self::Acp(session) => Some(session.as_mut()),
            Self::Cohub(session) => Some(session.as_mut()),
            Self::Pending(_) => None,
            Self::Empty | Self::History(_) => None,
        }
    }
}

struct UnsubmittedDraft {
    public_id: String,
    original_runtime_id: String,
    runtime_id: String,
    native_id: String,
    creation_token: Option<native_control::CreationToken>,
}

pub struct CoreRuntime {
    pub(crate) submission_cancellation: Option<(String, ProbeCancellation)>,
    telemetry: Option<Arc<velune_telemetry::ClientTelemetry>>,
    owner_wakers: BTreeMap<OwnerEvent, std::task::Waker>,
    pub(crate) native_user_messages: Option<tokio::sync::broadcast::Sender<String>>,
    options: RuntimeOptions,
    client_baseline: Option<Box<ClientState>>,
    device_usage_display_in_view: Option<crate::config::UsageDisplay>,
    local_presentation_commit: std::cell::RefCell<Option<crate::repository::PresentationDefaults>>,
    collaboration: collaboration::Broker,
    mcp_recorder: Option<velune_mcp::recording::Recorder>,
    session: session::Session,
    parked: Vec<session::Session>,
    observed_conversations: BTreeSet<(String, String)>,
    control_observations: control::ControlObservations,
    execution_workers: execution_workers::ExecutionWorkers,
    detached_turns: detached_turns::Registry,
    restart_shutdown: Option<restart_resume::Shutdown>,
    restart_recovery: restart_resume::Recovery,
    execution_command: Option<execution_workers::ExecutionCommand>,
    continuation_replies:
        BTreeMap<execution_workers::ExecutionTicket, velune_application_api::ContinuationReceipt>,
    edited_fork_replies: BTreeMap<execution_workers::ExecutionTicket, (String, String)>,
    cohub_created_identities: Vec<(execution_workers::ExecutionTicket, String)>,
    execution_results: BTreeMap<
        execution_workers::ExecutionTicket,
        Result<execution_workers::ExecutionSuccess, RuntimeError>,
    >,
    pub(crate) handoff_forks: handoff_summary::ForkRegistry,
    handoff_compaction_events: Vec<handoff_events::HandoffCompactionEvent>,
    prepared_handoff_work_id: Option<String>,
    handoffs: handoff::Handoffs,
    elsewhere: live::ElsewhereScan,
    codex_lists: live::CodexListWatch,
    finished_turns: session::FinishedTurns,
    scheduled_tasks: crate::scheduled_tasks::Store,
    pub(crate) data_changes: crate::data_changes::DataChanges,
    background_observations: background_tasks::Observations,
    agent_observations: agent_rows::AgentObservations,
    schedule_next_check: Option<std::time::Instant>,
    scheduled_runs_pending: bool,
    scheduled_history: Option<scheduled_tasks::ScheduledHistoryRead>,
    gateways: Vec<GatewayConfig>,
    model_templates: Vec<crate::config::ModelTemplate>,
    conversation_links: Vec<crate::config::ConversationLink>,
    history_source_generations: BTreeMap<String, u64>,
    pending_history_reads: BTreeMap<String, usize>,
    conversation_browser_limits: crate::ConversationBrowserLimits,
    organization: crate::config::ConversationOrganization,
    projects: project_library::ProjectStore,
    project_host_id: Option<String>,
    project_locations: std::cell::RefCell<project_library::SessionLocations>,
    /// Conversation id to position in `organization.conversations`, built on first
    /// use and dropped whenever the organization is replaced.
    marks_index: organization::MarksIndex,
    projection_cache: std::cell::RefCell<organization::ProjectionCache>,
    native_projects_revision: std::cell::Cell<u64>,
    observed_file_origins: std::cell::RefCell<BTreeMap<String, agent_files::FileOrigin>>,
    async_question_marks_retry_at: Option<std::time::Instant>,
    browser_window: organization::BrowserWindow,
    read_group_retention: std::cell::RefCell<organization::ReadGroupRetention>,
    unread_holds: organization::UnreadHolds,
    last_listed: std::cell::RefCell<organization::ListedProjection>,
    installed_entries: std::cell::RefCell<Option<configuration::InstalledEntries>>,
    archived_listing: std::cell::RefCell<BTreeMap<String, browsing::HistoryArchive>>,
    archive_refresh_required: std::cell::Cell<bool>,
    view_read_generation: u64,
    native_read_generation: u64,
    history_failures: std::cell::RefCell<Vec<crate::HistoryFailure>>,
    executable_health: executable_health::ExecutableObservations,
    reached: std::cell::RefCell<BTreeMap<String, browsing::CachedSource>>,
    outline_presentation: crate::config::OutlinePresentation,
    linked_conversation_opening: crate::config::LinkedConversationOpening,
    usage_display: crate::config::UsageDisplay,
    context_usage_display: crate::config::UsageDisplay,
    status_line: Vec<crate::config::StatusLineItem>,
    composer_choices: crate::config::ComposerChoices,
    archive_generations: BTreeMap<String, u64>,
    pending_unarchives: BTreeMap<String, organization::ArchiveBasis>,
    pub(crate) attachment_cleanup: std::cell::RefCell<Vec<agent_files::AttachmentCleanup>>,
    pub(crate) queued_attachment_work: Vec<(String, u64, attachments::AttachmentWork)>,
    turn_requests: crate::repository::CommittedTurnRequests,
    pending_turn_requests: Option<TurnRequests>,
    edit_read: Option<editing::LoadedEditRead>,
    resource_templates: Vec<crate::ResourceTemplate>,
    resource_bindings: Vec<crate::ResourceBinding>,
    assembly_rules: Vec<crate::AssemblyRule>,
    /// 会话里手动的资源开关，按会话标识保存；压过所有规则，重启后仍在。
    assembly_overrides: crate::repository::SessionOverrides,
    resource_sync_due: std::collections::BTreeSet<String>,
    resource_observations: std::cell::RefCell<resource_library::ResourceObservations>,
    conversation_browser_preferences: crate::config::ConversationBrowserPreferences,
    subscription_login: Option<crate::provider_login::Login>,
    authentication_provider: Option<(String, String)>,
    agent_runtimes: Vec<crate::config::AgentRuntime>,
    workspace_target_generations: BTreeMap<String, String>,
    runtime_workspaces: runtime_workspaces::RuntimeWorkspaces,
    workspaces: Result<workspaces::Workspaces, crate::Failure>,
    environment_health: std::cell::RefCell<BTreeMap<String, velune_application_api::RuntimeHealth>>,
    stopping_environments: BTreeMap<String, reaping::CloseGeneration>,
    environment_probe_generation: std::cell::Cell<u64>,
    executable_config_generations: BTreeMap<String, u64>,
    executable_config_generation: u64,
    cage_startups:
        std::cell::RefCell<BTreeMap<PathBuf, velune_agent_runtime::execution::CageStartup>>,
    agent_harnesses: Vec<crate::config::AgentHarness>,
    runtime_instances: Vec<RuntimeInstance>,
    next_turn_runtime_id: Option<String>,
    authentication: Option<authentication::Login>,
    pending_runtime_auth: BTreeMap<String, runtime_auth::PendingRuntimeAuth>,
    model_catalogs: std::cell::RefCell<model_selection::ModelCatalogs>,
    acp_capability_cache: std::cell::RefCell<BTreeMap<String, crate::AcpCapabilities>>,
    acp_list_backoff: std::cell::RefCell<BTreeMap<String, list_refresh::AcpListBackoff>>,
    native_projects: std::cell::RefCell<BTreeMap<String, projects::NativeProjects>>,
    history_listings: std::cell::RefCell<BTreeMap<String, browsing::HistoryListing>>,
    history_index_generation: std::cell::Cell<u64>,
    codex_active_indexes: std::cell::RefCell<BTreeMap<String, list_refresh::CodexActiveIndex>>,
    delivery: delivery::TranscriptDelivery,
    prepared_remote_resources: std::cell::RefCell<BTreeSet<runtime_execution::RemoteResourcesKey>>,
    observed_remote_resources:
        std::cell::RefCell<BTreeMap<String, runtime_execution::RemoteResourcesObservation>>,
    remote_homes: std::cell::RefCell<BTreeMap<String, Arc<organization::RemoteHomeRead>>>,
    sub_agent_failures: std::cell::RefCell<BTreeMap<String, bool>>,
    worktree_origins: std::cell::RefCell<worktree_origins::WorktreeOrigins>,
    turn_failures: std::cell::RefCell<turn_failures::TurnFailures>,
    failure_notices: std::cell::RefCell<failure_notice::FailureNotices>,
    pi_binding_aliases:
        std::cell::RefCell<std::collections::HashMap<String, model_selection::PiBindingAliases>>,
    analytics: Arc<crate::analytics::AnalyticsStore>,
    scheduling_state: velune_gateway::SchedulingState,
    execution_backends: velune_gateway::ExecutionBackends,
    retired_gateway_providers: Vec<(String, crate::config::ProviderDefinition)>,
    pending_provider_identity_changes: std::collections::BTreeSet<(String, String)>,
    provider_account: Arc<crate::provider_account::ProviderAccountService>,
    subscription_quota: Arc<crate::subscription_quota::SubscriptionQuota>,
    billing: Arc<crate::billing::Billing>,
    runtime_quota: Arc<crate::runtime_quota::RuntimeQuota>,
    repository: crate::repository::Repository,
}

pub(crate) mod agent_files;
pub(crate) mod attachments;
mod client_state;
pub(crate) use client_state::ClientState;
pub(crate) mod agent_uri;
mod authentication_coordination;
mod browsing;
mod claude_submission;
pub(crate) mod collaboration;
pub use collaboration::McpCaller;
pub(crate) use collaboration::target_on;
mod composer_choices;
mod composer_target;
mod conversation_head;
pub(crate) mod conversation_history;
mod failure_notice;
mod legacy_history_identity;
mod transcript_window;
pub(crate) use composer_choices::{TurnKey, TurnRequests};
mod compaction;
mod configuration;
mod continuation;
pub(crate) mod continuation_commit;
pub(crate) mod continuation_io;
mod conversation_address;
mod conversations;
mod native_conversation;
pub(crate) use native_conversation::NativeConversationLaunch;
mod cloudflare_configuration;
pub(crate) mod cloudflare_provisioning;
mod runtime_environment;
mod runtime_environment_auth;
#[cfg(test)]
mod runtime_environment_tests;
mod runtime_workspaces;
pub(crate) use conversations::TurnRequest;
mod agent_rows;
mod delivery;
mod detached_turns;
pub(crate) mod editing;
mod execution;
mod runtime_events;
mod session_info;
mod snapshots;
use execution_workers::{LiveOperation, OperationCompletion};
pub(crate) mod execution_workers;
mod follow_up;
pub(crate) use follow_up::{PreparationState, SubmissionEvidenceIds};
#[cfg(all(test, unix))]
mod detached_shutdown_tests;
mod handoff;
pub(crate) mod handoff_events;
pub(crate) mod handoff_summary;
#[cfg(all(test, unix))]
mod shutdown_tests;
mod submission;
use crate::SendQueueOperation;
mod background_tasks;
mod collaborators;
mod control;
pub(crate) mod list_refresh;
pub(crate) mod live;
pub(crate) mod mcp_configuration;
pub(crate) mod model_selection;
mod native_composition;
mod native_control;
mod native_initialization;
mod organization;
pub(crate) use organization::OrganizationStep;
pub(crate) use organization::SearchProjection;
mod observation;
mod pi_composition;
mod pi_location;
mod project_library;
mod projects;
mod provider_management;
pub(crate) mod reaping;
mod resource_library;
mod rpc_submission;
pub(crate) mod runtime_execution;
mod runtime_management;
mod runtime_source;
mod scheduled_tasks;
mod session;
mod side_chat;
mod sub_agents;
pub(crate) mod subscription_models;
mod telemetry;
mod turn_analytics;
pub(crate) mod turn_failures;
mod user_intents;
pub(crate) mod working_changes;
pub(crate) mod workspaces;
mod worktree_origins;
pub(crate) use organization::unix_ms_now;

/// Work counters for the async evals: rows projected and listed entries rebuilt.
#[cfg(test)]
pub(crate) static PROJECTED_ROWS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
pub(crate) static LISTED_REBUILT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
use pi_composition::*;

impl CoreRuntime {
    #[cfg(test)]
    pub(crate) fn home_directory(&self) -> &std::path::Path {
        &self.options.home_directory
    }

    fn sync_scheduling(&mut self, previous: &[GatewayConfig]) {
        for runtime in &self.runtime_instances {
            if previous.iter().any(|old| {
                old.id == runtime.gateway_id
                    && self.gateways.iter().find(|gateway| gateway.id == old.id) != Some(old)
            }) {
                self.invalidate_model_catalog(&runtime.id);
            }
        }
        if crate::config::availability_only_change(previous, &self.gateways) {
            self.subscription_quota.configure(&self.gateways);
            self.billing.configure(&self.gateways);
            self.provider_account.configure(&self.gateways);
            return;
        }
        let leased = std::iter::once(&self.session)
            .chain(&self.parked)
            .any(|session| {
                session.executing()
                    && session
                        .gateway()
                        .map(|gateway| gateway.config())
                        .is_some_and(|captured| {
                            previous.iter().any(|old| {
                                old.id == captured.id
                                    && self
                                        .gateways
                                        .iter()
                                        .find(|current| current.id == captured.id)
                                        != Some(old)
                            })
                        })
            });
        if leased {
            self.subscription_quota = self.subscription_quota.fork_configuration(&self.gateways);
            self.execution_backends = self.execution_backends.fork();
        }
        for gateway in previous {
            for provider in &gateway.providers {
                if self
                    .gateways
                    .iter()
                    .find(|current| current.id == gateway.id)
                    .and_then(|current| {
                        current
                            .providers
                            .iter()
                            .find(|current| current.id == provider.id)
                    })
                    != Some(provider)
                    && !self
                        .retired_gateway_providers
                        .iter()
                        .any(|(id, old)| id == &gateway.id && old == provider)
                {
                    self.retired_gateway_providers
                        .push((gateway.id.clone(), provider.clone()));
                }
            }
        }
        self.retire_gateway_configurations();
        self.subscription_quota.configure(&self.gateways);
        self.billing.configure(&self.gateways);
        self.provider_account.configure(&self.gateways);
    }

    fn retire_gateway_configurations(&mut self) {
        self.pending_provider_identity_changes
            .extend(self.subscription_quota.take_identity_changes());
        for (gateway, provider) in std::mem::take(&mut self.pending_provider_identity_changes) {
            if self.provider_in_use(&gateway, &provider) {
                self.pending_provider_identity_changes
                    .insert((gateway, provider));
            } else {
                self.scheduling_state
                    .invalidate_provider(&gateway, &provider);
            }
        }
        let retired = std::mem::take(&mut self.retired_gateway_providers);
        for (gateway_id, provider) in retired {
            if self.provider_in_use(&gateway_id, &provider.id) {
                self.retired_gateway_providers.push((gateway_id, provider));
                continue;
            }
            self.retire_provider_configuration(&gateway_id, &provider);
        }
    }

    fn retire_provider_configuration(
        &self,
        gateway_id: &str,
        provider: &crate::config::ProviderDefinition,
    ) {
        let current = self
            .gateways
            .iter()
            .find(|gateway| gateway.id == gateway_id)
            .and_then(|gateway| {
                gateway
                    .providers
                    .iter()
                    .find(|current| current.id == provider.id)
            });
        let same_account_source = current.is_some_and(|current| {
            matches!(
                current.request_profile,
                crate::config::RequestProfile::KimiCoding
                    | crate::config::RequestProfile::ArkCoding
            ) && provider.request_profile == current.request_profile
                && current.endpoint == provider.endpoint
                && current.protocol == provider.protocol
                && current.execution_backend == provider.execution_backend
                && current.quota_source == provider.quota_source
                && matches!(
                    current.authentication.material,
                    crate::provider_authentication::AuthenticationMaterial::ApiKey { .. }
                )
                && matches!(
                    provider.authentication.material,
                    crate::provider_authentication::AuthenticationMaterial::ApiKey { .. }
                )
        });
        if same_account_source {
            if current.is_some_and(|current| {
                current.authentication != provider.authentication
                    || current.quota_authentication != provider.quota_authentication
            }) {
                self.scheduling_state
                    .invalidate_credentials(gateway_id, &provider.id);
            }
        } else if current.is_none_or(|current| {
            current.authentication != provider.authentication
                || current.endpoint != provider.endpoint
                || current.protocol != provider.protocol
                || current.execution_backend != provider.execution_backend
                || current.request_profile != provider.request_profile
        }) {
            self.execution_backends
                .invalidate_provider(gateway_id, &provider.id);
            self.scheduling_state
                .invalidate_provider(gateway_id, &provider.id);
        }
        self.cleanup_retired_provider(provider);
    }
    fn turn_running(&self) -> bool {
        self.session.turn_running()
    }
    fn public_gateways(&self) -> Vec<crate::GatewaySummary> {
        let mut summaries = crate::provider_configuration::summaries(&self.gateways);
        for gateway in &mut summaries {
            for provider in &mut gateway.providers {
                if provider.request_profile == crate::config::RequestProfile::KimiCoding {
                    (
                        provider.authentication.configured,
                        provider.authentication.account_label,
                    ) = self
                        .subscription_quota
                        .identity_status(&gateway.id, &provider.id);
                }

                if let Some(source) = self.gateways.iter().find(|g| g.id == gateway.id).and_then(|g| g.providers.iter().find(|p| p.id == provider.id))
                    && let crate::provider_authentication::AuthenticationMaterial::CodexSubscription { credential_id, .. } = &source.authentication.material
                { (provider.authentication.configured, provider.authentication.account_label) = crate::subscription_auth::status(&self.options.home_directory, credential_id, source.authentication.generation); }
            }
        }
        summaries
    }
    pub(crate) fn serve<T>(
        &mut self,
        focus: Focus,
        login: Login,
        run: impl FnOnce(&mut Self) -> Result<T, RuntimeError>,
    ) -> Result<T, RuntimeError> {
        let result = self.prepare(focus, login).and_then(|()| run(self));
        self.trim_sessions();
        self.register_session_waker(&self.session.active_state);
        result
    }

    fn prepare(&mut self, focus: Focus, login: Login) -> Result<(), RuntimeError> {
        let standalone = self.owner_wakers.is_empty();
        if standalone {
            self.advance_detached_turns();
        }
        match focus {
            Focus::None => {}
            Focus::New => self.focus_new(),
            Focus::Conversation(id) => self.focus_conversation(&id),
            Focus::Existing(id) => {
                self.focus_existing(&id);
            }
        }
        let focused = self.drain_runtime();
        if !standalone {
            focused?;
            if login == Login::Blocks && self.login_running() {
                return Err(RuntimeError::invalid("authentication is running"));
            }
            return Ok(());
        }
        for index in 0..self.parked.len() {
            std::mem::swap(&mut self.session, &mut self.parked[index]);
            if let Err(error) = self.drain_runtime() {
                tracing::warn!(target: "velune_application", event = "session_drain_failed", detail = %error);
            }
            std::mem::swap(&mut self.session, &mut self.parked[index]);
        }
        self.finish_mcp_controls();
        self.serve_direct_collaboration();
        focused?;
        self.sync_due_resources();
        self.retire_gateway_configurations();
        if login == Login::Blocks && self.login_running() {
            return Err(RuntimeError::invalid("authentication is running"));
        }
        Ok(())
    }

    fn login_running(&self) -> bool {
        self.authentication
            .as_ref()
            .is_some_and(authentication::Login::is_running)
            || self
                .subscription_login
                .as_ref()
                .is_some_and(crate::provider_login::Login::is_running)
    }
}

use velune_agent_runtime::authentication;

impl Drop for CoreRuntime {
    fn drop(&mut self) {
        self.collaboration.shutdown();
        self.close_mcp_journal();
        self.shutdown_execution_workers();
        if let Some(owner) = &self.telemetry {
            owner.execution_owner_unavailable();
        }
        self.subscription_quota.stop();
        self.billing.stop();
        self.provider_account.stop();
        self.runtime_quota.stop();
        self.execution_backends.shutdown();
    }
}
