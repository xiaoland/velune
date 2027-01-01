mod acp;
pub use acp::{
    AcpAgentInfo, AcpAuthMethod, AcpCapabilities, AcpConfigChoice, AcpConfigOption, AcpConfigValue,
    AcpLaunch, AcpRuntimeInfo,
};
mod analytics;
mod commands;
mod error;
pub use error::Error;
mod composer;
mod data_changes;
mod scheduled_tasks;
pub mod trajectory;
pub use velune_application_api::{
    SchedulePattern, SchedulePreview, ScheduledRun, ScheduledRunPhase, ScheduledTarget,
    ScheduledTask, ScheduledTaskAvailability, ScheduledTaskSource, ScheduledTaskStatus,
    ScheduledTasksOperation, ScheduledTasksState,
};
mod service;
pub use service::{
    ApplicationService, NativeUserMessageEvents, RemoteConfigBridge, ShutdownImpactWait,
    SubmissionCancellation,
};
mod acp_subscription;
mod analytics_report;
mod antigravity_cli;
mod antigravity_quota;
mod api_account_quota;
mod ark_quota;
mod authentication_resolver;
mod billing;
mod claude_cli;
mod claude_quota;
mod credential_helper;
mod devin_cli;
mod devin_quota;
mod kimi_quota;
mod native_quota_source;
mod provider_account;
mod provider_analytics;
mod provider_authentication;
mod provider_login;
mod query_credential;
mod quota_authentication;
mod quota_history;
mod runtime_quota;
mod subscription_auth;
mod subscription_quota;
pub use provider_authentication::{
    AuthenticationEdit, AuthenticationMethod, AuthenticationProvenance,
    CODEX_SUBSCRIPTION_ENDPOINT, CODEX_SUBSCRIPTION_PROTOCOL, LinkedClaudeLogin,
    ProviderAuthenticationDescription, ProviderAuthenticationSource,
    QuotaAuthenticationDescription, QuotaAuthenticationEdit, SubscriptionDisclosure,
};
pub use velune_application_api::{
    BilledCost, BillingAuthenticationEdit, BillingConfiguration, BillingRateLimit, BillingReport,
    BillingScope, BillingService, BillingSpendLimit, BillingUsage, ProviderBillingStatus,
};
pub use velune_application_api::{
    ProviderAccountCredits, ProviderAccountDailyUsage, ProviderAccountFailure,
    ProviderAccountProfile, ProviderAccountResetGrant, ProviderAccountResets,
    ProviderAccountSource, ProviderAccountState, ProviderAccountStatus,
    ProviderAccountTopInvocation,
};
pub use velune_application_api::{
    ProviderAnalyticsArea, ProviderAnalyticsChatgptProfileTotal, ProviderAnalyticsDailyTotal,
    ProviderAnalyticsFailure, ProviderAnalyticsOrganizationTotal, ProviderAnalyticsReport,
    ProviderAnalyticsScope, ProviderAnalyticsSource, ProviderAnalyticsSourceKind,
    ProviderAnalyticsSourceState, ProviderAnalyticsUsage,
};
pub use velune_application_api::{ProviderTemplate, ProviderTemplateKind, provider_templates};

pub fn default_codex_client_version() -> &'static str {
    velune_agent_runtime::version::CODEX_LATEST_SUPPORTED_VERSION
}

pub mod config;
mod local;
pub use local::McpCaller;
pub mod model_catalog;
mod native_draft;
mod native_provider_import;
mod persistence_migrations;
mod provider_configuration;
mod provider_import;
mod read_only_database;
mod repository;
mod runtime_catalog;
mod runtime_execution;
pub use runtime_execution::{RuntimeExecution, RuntimeHome, RuntimeTransport};
mod resource_library;
pub use resource_library::{
    AssemblyCondition, AssemblyContext, AssemblyDecision, AssemblyEffect, AssemblyOverride,
    AssemblyRule, AssemblySource, BoundEntry, KnownTemplate, LoadedMismatch, LoadedResource,
    ReportedResources, ResourceBinding, ResourceBindingResolution, ResourceCatalogSnapshot,
    ResourceDriftFile, ResourceRuntime, ResourceSaveResult, ResourceSyncState, ResourceSyncStatus,
    ResourceTemplate, ResourceTemplateContent, ResourceTemplateImport, ResourceTemplateSummary,
    SubagentModel, TemplateApplyOutcome, TemplateApplyReport, TemplateApplyTarget,
    TemplateMcpTransport, TemplateSkillFile, UnmanagedRuntimeResource, evaluate_assembly,
    model_pending, project_loaded, read_git_library, read_git_library_index,
    session_resource_limitation,
};
mod runtime_management;
pub use runtime_management::{
    RuntimeResourceAccess, RuntimeResourceCatalog, RuntimeResourceDocument, RuntimeResourceEntry,
    RuntimeResourceKey, RuntimeResourceKind, RuntimeResourceNode, RuntimeResourceRevision,
    RuntimeResourceScope, RuntimeResourceState, RuntimeResourceSupport,
};
pub use velune_agent_runtime::management::{
    ErrorCode as RuntimeManagementErrorCode, native_resource_limitation,
};
mod runtime_discovery;
pub use velune_application_api::records::*;
pub use velune_application_api::{AgentRuntime, RuntimeExecutionAvailability};
pub use velune_application_api::{
    ApplicationReply, AttachmentContent, AttachmentReference, ClientView, ClientViewId, Command,
    ExecutionContext, Failure, FailureClass, Response, Revision, ShutdownImpact,
};
mod transcript_delivery;

use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf, time::Instant};
pub use transcript_delivery::{
    ConversationHistoryPage, DeliveredBlock, DeliveredImageSource, DeliveredMessage,
    DeliveredSnapshot, HistoryPageMessageReference, MessagePayload, SnapshotUpdate,
    TranscriptCursor,
};
pub use velune_conversation as conversation;
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    pub home_directory: PathBuf,
    pub resources_directory: PathBuf,
}
impl Options {
    fn validate(&self) -> Result<(), Error> {
        for path in [Some(&self.home_directory), Some(&self.resources_directory)]
            .into_iter()
            .flatten()
        {
            if !path.is_absolute() {
                return Err(Error::invalid("application paths must be absolute"));
            }
        }
        fs::create_dir_all(&self.home_directory)
            .map_err(|_| Error::invalid("无法确定 Velune 的数据目录"))?;
        if !self.resources_directory.is_dir() {
            return Err(Error::invalid("找不到 Velune 的应用资源目录"));
        }
        Ok(())
    }
}

fn conversation_stage_failure(phase: &str, error: impl Into<Failure>) -> Failure {
    let mut failure = error.into();
    failure.phase = phase.into();
    failure
}

pub struct Application {
    composer: composer::ComposerInputs,
    runtime: local::CoreRuntime,
    analytics: std::sync::Arc<analytics::AnalyticsStore>,
    attachment_directory: PathBuf,
    uploaded_attachments: std::collections::BTreeMap<String, (ClientViewId, PathBuf)>,
}
impl Application {
    pub fn open(options: Options) -> Result<Self, Error> {
        options.validate()?;
        let home_lock = repository::Repository::lock_home(&options.home_directory)?;
        persistence_migrations::prepare(&options.home_directory)?;
        let analytics = std::sync::Arc::new(
            analytics::AnalyticsStore::open(&options.home_directory).unwrap_or_else(|error| {
                analytics::AnalyticsStore::unavailable(&options.home_directory, error)
            }),
        );
        let attachment_directory = options.home_directory.join("remote-attachments");
        let composer_home = options.home_directory.clone();
        let runtime = local::CoreRuntime::open(options, analytics.clone(), home_lock)?;
        let composer = composer::ComposerInputs::open(&composer_home)?;
        Ok(Self {
            composer,
            attachment_directory,
            uploaded_attachments: Default::default(),
            runtime,
            analytics,
        })
    }
    pub fn provider_account(
        &self,
        gateway_id: &str,
        provider_id: &str,
        refresh: bool,
    ) -> Result<ProviderAccountStatus, Error> {
        self.runtime
            .provider_account(gateway_id, provider_id, refresh)
    }
    pub fn shutdown_impact(&self) -> ShutdownImpact {
        self.runtime.shutdown_impact()
    }

    pub fn close(&mut self) -> Result<(), Error> {
        self.close_until(false, Instant::now() + local::reaping::EXIT_REAP_WINDOW)
    }
    pub fn close_stopping_work(&mut self) -> Result<(), Error> {
        self.close_until(true, Instant::now() + local::reaping::EXIT_REAP_WINDOW)
    }

    fn close_until(&mut self, stop_work: bool, reap_deadline: Instant) -> Result<(), Error> {
        self.runtime.close_if_idle(stop_work, reap_deadline)?;
        let _ = self.analytics.barrier();
        Ok(())
    }

    pub fn close_stopping_work_for_restart(&mut self) -> Result<(), Error> {
        self.runtime
            .close_stopping_work_for_restart(Instant::now() + local::reaping::EXIT_REAP_WINDOW)
    }
}

fn new_record_key() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system time")
        .as_nanos();
    format!(
        "model_record_{time:x}_{:x}",
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(all(test, unix))]
mod cleanup_fixture;
