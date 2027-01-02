use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

mod diagnostics;
mod kind;
mod response;
pub use kind::CommandKind;
pub use response::Response;
mod traits;
pub use traits::*;

#[cfg(test)]
mod traits_tests;

mod domains;
mod records;
pub use records::*;

// Preserve declaration order across domains. It determines UniFFI discriminants.
domains::command_domains! {
    Composer {
        ReadComposerOwner,
        ReadComposerTarget { context: crate::ComposerContextKey },
        ReadComposerTargetIdentity { request: crate::ComposerTargetRequest },
        ReadComposerTargetBasis {
            request: crate::ComposerTargetRequest,
            choices: Option<crate::ComposerTargetChoices>,
        },
        ManageComposerInputs { operation: crate::ComposerInputOperation },
        UploadComposerAttachment {
            name: String,
            #[serde(with = "crate::bytes")]
            bytes: Vec<u8>,
        },
        DeclareOversizedComposerAttachment {
            name: String,
            bytes: u64,
        },
        ReadComposerAttachment { attachment_id: String },
    }

    Lifecycle {
        ManageScheduledTasks { operation: crate::ScheduledTasksOperation },
        ListDetachedRecoveryProblems,
        DiscardDetachedRecovery { recovery_id: String },
        ReleaseView,
        SetObservedConversations { conversations: Vec<ObservedConversation> },
    }

    Resources {
        ListResourceTemplates,
        ReadResourceTemplate { template_id: String },
        DistributeResourceTemplate {
            source_device_id: String,
            template: crate::ResourceTemplate,
            expected_version: Option<String>,
            targets: Vec<crate::TemplateApplyTarget>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            initial_rule: Option<crate::AssemblyRule>,
        },
        SaveResourceTemplate { template: crate::ResourceTemplate },
        ImportGitResource {
            directory: String,
            if_commit: String,
            kind: crate::RuntimeResourceKind,
            name: String,
            if_version: Option<String>,
        },
        DeleteResourceTemplate { template_id: String },
        ImportRuntimeResource {
            runtime_id: String,
            kind: crate::RuntimeResourceKind,
            path: String,
        },
        AdoptRuntimeResource {
            runtime_id: String,
            kind: crate::RuntimeResourceKind,
            path: String,
        },
        ReadResourceSyncStatus,
        ReadResourceDrift {
            runtime_id: String,
            template_id: String,
        },
        ReadResourceCatalog,
        ReadAssemblyRules,
        SaveAssemblyRule { rule: crate::AssemblyRule },
        DeleteAssemblyRule { rule_id: String },
        ReadLoadedResources,
        /// 当前会话里对一项资源的手动开关；enabled 为空表示撤销，回到规则的结论。随会话保存。
        SetAssemblyOverride {
            template_id: String,
            enabled: Option<bool>,
        },
        PreviewAssembly {
            context: crate::AssemblyContext,
            overrides: Vec<crate::AssemblyOverride>,
        },
        ApplyResourceTemplate {
            template_id: String,
            targets: Vec<crate::TemplateApplyTarget>,
        },
        ReadResourceNativeImport {
            runtime_id: String,
            template_id: String,
        },
        ResolveResourceBinding {
            runtime_id: String,
            template_id: String,
            resolution: crate::ResourceBindingResolution,
        },
    }

    Analytics {
        QueryAnalytics { query: AnalyticsQuery },
        ReadProviderAnalytics { refresh: bool },
    }

    Discovery {
        ReadRuntimeDiscoveryHints {
            user_home: String,
            overrides: BTreeMap<String, String>,
        },
        DiscoverRuntimes { probes: Vec<RuntimeDiscoveryProbe> },
        DiscoverAgentHarnesses { runtime_id: String },
        ReadHarnessExecutableHealth,
        RedetectRuntimeExecutable {
            runtime: crate::config::RuntimeInstance,
            field: crate::ExecutableField,
        },
    }

    Preferences {
        ReadConfiguration,
        SetOutlinePresentation { presentation: OutlinePresentation },
        SetLinkedConversationOpening { opening: LinkedConversationOpening },
        SetUsageDisplay { display: UsageDisplay },
        SetContextUsageDisplay { display: UsageDisplay },
        SetStatusLine { items: Vec<StatusLineItem> },
        SetConversationBrowserPreferences { preferences: ConversationBrowserPreferences },
        ReadComposerDrafts,
        SetComposerDraft {
            conversation_id: String,
            text: String,
        },
        ReadComposerChoices,
        SetNextTurnIntent { intent: crate::config::NextTurnIntent },
        SetRuntimeComposerChoices { choices: crate::config::RuntimeComposerChoices },
    }

    Browser {
        SetConversationBrowserLimits { limits: ConversationBrowserLimits },
        OrganizeConversations {
            conversations: Vec<ConversationReference>,
            change: ConversationOrganizationChange,
        },
        LoadMoreConversations { group: ConversationGroupKey },
        ShowArchivedConversations { archived: bool },
        SearchConversations { text: String },
        FindConversation { conversation_id: String },
        ResolveAgentUri {
            uri: String,
            runtime_id: Option<String>,
        },
        ManageProjectLibrary { operation: ProjectLibraryOperation },
        DismissConversationFailure { runtime_id: String, conversation_id: String, failure_id: String },
    }

    Runtimes {
        ListAgentRuntimes,
        ReadAgentRuntime { runtime_id: String },
        UpsertAgentRuntime { runtime: crate::AgentRuntime },
        DeleteAgentRuntime { runtime_id: String },
        IdentifyAgentRuntime { runtime_id: String, change: Option<EnvironmentIdentityChange> },
        ProbeAgentRuntime { runtime_id: String },
        ProbeAgentRuntimeDraft { runtime: crate::AgentRuntime },
        ControlAgentRuntime {
            runtime_id: String,
            action: crate::RuntimeLifecycleAction,
        },
        ConfigureAgentRuntime {
            runtime_id: String,
            settings: crate::RuntimeEnvironmentSettings,
        },
        ReconcileAgentRuntimeConfiguration { runtime_id: String },
        SetAgentRuntimeCredential {
            runtime_id: String,
            token: std::sync::Arc<crate::AgentRuntimeCredential>,
        },
        ClearAgentRuntimeCredential { runtime_id: String },
        ListAgentHarnesses,
        UpsertAgentHarness { harness: crate::AgentHarnessInput },
        DeleteAgentHarness { harness_id: String },
        UpsertRuntime { runtime: RuntimeInstance },
        UpsertRuntimeWithExecution {
            runtime: RuntimeInstance,
            execution: crate::RuntimeExecution,
        },
        UpsertAcpRuntime {
            runtime: RuntimeInstance,
            execution: crate::RuntimeExecution,
            launch: crate::AcpLaunch,
        },
        SetRuntimeModelAutoCompaction {
            runtime_id: String,
            model: ModelSelection,
            setting: Option<crate::AutoCompactionSetting>,
        },
        ReadAcpLaunch { runtime_id: String },
        ReadAcpRuntimeInfo { runtime_id: String },
        ReadAcpSessionConfig {
            runtime_id: String,
            conversation_id: String,
        },
        SetAcpSessionConfig {
            runtime_id: String,
            conversation_id: String,
            config_id: String,
            value: crate::AcpConfigValue,
        },
        DeleteRuntime { id: String },
        SelectRuntime { id: String },
        ReadRuntimeExecution { runtime_id: String },
        ReadRuntimeHomeDirectory { runtime_id: String },
    }

    Conversations {
        CreateConversation {
            runtime_id: String,
            cwd: Option<String>,
            #[serde(default, skip_serializing_if = "std::ops::Not::not")]
            temporary: bool,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            project: Option<String>,
            selection: Option<ModelSelection>,
        },
        CreateConversationWithTurn {
            runtime_id: String,
            cwd: Option<String>,
            #[serde(default, skip_serializing_if = "std::ops::Not::not")]
            temporary: bool,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            project: Option<String>,
            selection: Option<ModelSelection>,
            first_turn: crate::FirstTurn,
        },
        ReadRuntimeModels {
            runtime_id: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            conversation_id: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            project: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            model_id: Option<String>,
            #[serde(default, skip_serializing_if = "crate::RuntimeModelReadMode::is_automatic")]
            mode: crate::RuntimeModelReadMode,
        },
        ReadComposerQuota {
            context: ComposerQuotaContext,
            refresh: bool,
        },
        OpenConversation {
            runtime_id: String,
            conversation_id: String,
        },
        ReadConversation {
            runtime_id: String,
            conversation_id: String,
        },
        RenameConversation {
            runtime_id: String,
            conversation_id: String,
            title: String,
        },
        DeleteConversation {
            runtime_id: String,
            conversation_id: String,
        },
        ReadConversationHistoryPage {
            runtime_id: String,
            conversation_id: String,
            before: Option<String>,
            #[serde(default, skip_serializing_if = "std::ops::Not::not")]
            retain: bool,
        },
        ReadConversationHistoryPayloads {
            runtime_id: String,
            conversation_id: String,
            messages: Vec<crate::HistoryPageMessageReference>,
        },
        ReadSnapshot {
            runtime_id: String,
            conversation_id: String,
        },
        ReadSnapshotUpdate {
            runtime_id: String,
            conversation_id: String,
            since: crate::TranscriptCursor,
        },
        AwaitChanges {
            list: Option<u64>,
            composer: Option<u64>,
            conversations: Vec<crate::ConversationWatch>,
            #[serde(default, skip_serializing_if = "Vec::is_empty")]
            topics: Vec<crate::DataCursor>,
            wait_ms: u32,
        },
        ReadMessagePayloads {
            runtime_id: String,
            conversation_id: String,
            message_ids: Vec<String>,
        },
    }

    Turns {
        SendTurn {
            #[serde(
                default,
                rename = "submissionId",
                skip_serializing_if = "Option::is_none"
            )]
            #[uniffi(default = None)]
            submission_id: Option<String>,
            source_runtime_id: String,
            conversation_id: String,
            target_runtime_id: String,
            selection: Option<ModelSelection>,
            turn: ComposedTurn,
        },
        ReadHandoffRequirements {
            source_runtime_id: String,
            conversation_id: String,
            target_runtime_id: String,
            request_id: Option<String>,
        },
        BeginHandoffSummary {
            source_runtime_id: String,
            conversation_id: String,
            target_runtime_id: String,
            summary_model: Option<ModelSelection>,
            effort: Option<String>,
        },
        QueueHandoffSummary {
            #[serde(
                default,
                rename = "submissionId",
                skip_serializing_if = "Option::is_none"
            )]
            #[uniffi(default = None)]
            submission_id: Option<String>,
            source_runtime_id: String,
            conversation_id: String,
            target_runtime_id: String,
            selection: Option<ModelSelection>,
            turn: ComposedTurn,
            summary_model: Option<ModelSelection>,
            effort: Option<String>,
        },
        RetryQueuedHandoffSummary {
            source_runtime_id: String,
            conversation_id: String,
            queued_message_id: String,
            summary_model: Option<ModelSelection>,
            effort: Option<String>,
        },
        ReadHandoffSummary { work_id: String },
        CancelHandoffSummary { work_id: String },
        SendPreparedHandoff {
            source_runtime_id: String,
            conversation_id: String,
            target_runtime_id: String,
            selection: Option<ModelSelection>,
            turn: ComposedTurn,
            prepared_token: String,
        },
        SendCurrentTurn {
            source_runtime_id: String,
            conversation_id: String,
            turn: ComposedTurn,
        },
        ReadReasoningEfforts {
            runtime_id: String,
            model_record_key: String,
        },
        EditSendQueue {
            #[serde(
                default,
                rename = "submissionId",
                skip_serializing_if = "Option::is_none"
            )]
            #[uniffi(default = None)]
            submission_id: Option<String>,
            runtime_id: String,
            conversation_id: String,
            operation: crate::SendQueueOperation,
        },
        SteerTurn {
            #[serde(default, rename = "submissionId", skip_serializing_if = "Option::is_none")]
            #[uniffi(default = None)]
            submission_id: Option<String>,
            runtime_id: String,
            conversation_id: String,
            turn: ComposedTurn,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[uniffi(default = None)]
            target_runtime_id: Option<String>,
        },
        CompactConversation {
            runtime_id: String,
            conversation_id: String,
            selection: Option<ModelSelection>,
        },
        ResumeTurn {
            runtime_id: String,
            conversation_id: String,
            selection: Option<ModelSelection>,
            effort: Option<String>,
            permission_mode: Option<String>,
        },
        DeleteUserMessage {
            runtime_id: String,
            conversation_id: String,
            message_id: String,
            truncate: bool,
            expected_revision: String,
        },
        EditMessage {
            #[serde(default, skip_serializing_if = "Option::is_none")]
            submission_id: Option<String>,
            runtime_id: String,
            conversation_id: String,
            message_id: String,
            placement: crate::conversation::EditPlacement,
            #[serde(default)]
            target_runtime_id: Option<String>,
            #[serde(default)]
            expected_revision: Option<String>,
            selection: Option<ModelSelection>,
            turn: ComposedTurn,
        },
        ForkConversation {
            runtime_id: String,
            conversation_id: String,
            message_id: String,
        },
        Cancel {
            runtime_id: String,
            conversation_id: String,
        },
        StopSubAgents {
            runtime_id: String,
            conversation_id: String,
        },
    }

    Activity {
        /// Where the runtime keeps its own record of one conversation, for the session info panel.
        ReadNativeStore {
            runtime_id: String,
            conversation_id: String,
        },
        /// The whole session info, assembled by the host that owns the conversation.
        ReadSessionInfo {
            runtime_id: String,
            conversation_id: String,
        },
        /// Sub-agents and collaborators of one conversation as display rows.
        ReadAgentRows {
            runtime_id: String,
            conversation_id: String,
        },
        ReadBackgroundTasks {
            runtime_id: String,
            conversation_id: String,
            #[serde(default, skip_serializing_if = "std::ops::Not::not")]
            #[uniffi(default = false)]
            manual: bool,
        },
        ReadBackgroundTaskOutput {
            runtime_id: String,
            conversation_id: String,
            task_id: String,
            request_id: Option<String>,
        },
        StopBackgroundTask {
            runtime_id: String,
            conversation_id: String,
            task_id: String,
        },
        RecoverContinuationAssociation {
            runtime_id: String,
            conversation_id: String,
            recovery_id: String,
        },
        TakeoverConversation {
            runtime_id: String,
            conversation_id: String,
            owner_token: String,
            method: velune_conversation::TakeoverMethod,
        },
        SetConversationHandoff {
            runtime_id: String,
            conversation_id: String,
            release: bool,
        },
        OpenSideChat {
            runtime_id: String,
            conversation_id: String,
            selection: Option<ModelSelection>,
            effort: Option<String>,
            permission_mode: Option<String>,
        },
        SendSideChat {
            #[serde(
                default,
                rename = "submissionId",
                skip_serializing_if = "Option::is_none"
            )]
            #[uniffi(default = None)]
            submission_id: Option<String>,
            side_chat_id: String,
            target_runtime_id: String,
            selection: Option<ModelSelection>,
            turn: ComposedTurn,
        },
        CloseSideChat { side_chat_id: String },
        ReadConversationActivity { since: u64 },
        ReadWorkingChanges {
            runtime_id: String,
            conversation_id: String,
        },
        ReadWorkingBranch {
            runtime_id: String,
            conversation_id: String,
        },
        ReadFileDiff {
            runtime_id: String,
            conversation_id: String,
            path: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            context: Option<crate::DiffContextRange>,
        },
    }

    Providers {
        PreviewProviderImport {
            gateway_id: String,
            runtime_id: String,
        },
        ApplyProviderImport {
            gateway_id: String,
            runtime_id: String,
            preview_token: String,
            selections: Vec<ImportSelection>,
            replace_existing: bool,
        },
        ReadProviderBilling {
            gateway_id: String,
            provider_id: String,
            refresh: bool,
        },
        ReadProviderAccount {
            gateway_id: String,
            provider_id: String,
            refresh: bool,
        },
        SaveProviderBilling {
            gateway_id: String,
            provider_id: String,
            configuration: Option<crate::BillingConfiguration>,
            authentication_edit: crate::BillingAuthenticationEdit,
            confirmed: bool,
        },
        ReadProviderQuota {
            gateway_id: String,
            provider_id: String,
        },
        RefreshProviderQuota {
            gateway_id: String,
            provider_id: String,
        },
        ReadProviderQuotaHistory {
            gateway_id: String,
            provider_id: String,
            since_ms: i64,
        },
        ClearProviderQuotaHistory {
            gateway_id: String,
            provider_id: String,
        },
        ReadQuotaAlerts { since: u64 },
        SaveProvider {
            gateway_id: String,
            provider: ProviderDraft,
            authentication_edit: crate::AuthenticationEdit,
            #[serde(default)]
            quota_authentication_edit: Option<crate::QuotaAuthenticationEdit>,
        },
        DeleteProvider {
            gateway_id: String,
            provider_id: String,
        },
        PreviewModelRoute {
            gateway_id: String,
            route: crate::config::ModelRoute,
        },
        SaveModelRoute {
            gateway_id: String,
            route: crate::config::ModelRoute,
        },
        MoveQuotaLimit {
            gateway_id: String,
            provider_id: String,
            route_id: String,
            window_id: String,
            to_route: bool,
        },
        DeleteModelRoute {
            gateway_id: String,
            route_record_key: String,
        },
        ReadProviderApiKey {
            gateway_id: String,
            provider_id: String,
        },
        SaveModelTemplate { template: ModelTemplate },
        DeleteModelTemplate { id: String },
    }

    Authentication {
        ReplyRuntimeInteraction {
            runtime_id: String,
            conversation_id: String,
            interaction_id: String,
            reply: velune_conversation::RuntimeInteractionReply,
        },
        InspectAuthentication {
            gateway_id: String,
            provider_id: String,
        },
        StartAuthentication {
            gateway_id: String,
            provider_id: String,
        },
        LogoutAuthentication {
            gateway_id: String,
            provider_id: String,
        },
        PollAuthentication,
        ReplyAuthentication {
            prompt_id: String,
            value: String,
        },
        CancelAuthentication,
        InspectRuntimeAuthentication { runtime_id: String },
        StartRuntimeAuthentication { runtime_id: String },
        PollRuntimeAuthentication { runtime_id: String },
        CancelRuntimeAuthentication { runtime_id: String },
        LogoutRuntimeAuthentication { runtime_id: String },
        FetchPublicModelCatalog,
    }

    Files {
        UploadAttachment {
            name: String,
            #[serde(with = "crate::bytes")]
            bytes: Vec<u8>,
        },
        ReadAttachment {
            runtime_id: String,
            conversation_id: String,
            message_id: String,
            block_index: u32,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            message_stamp: Option<u64>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            range: Option<AttachmentRange>,
        },
        ReadTranscriptFile {
            runtime_id: String,
            conversation_id: String,
            message: crate::HistoryPageMessageReference,
            source: TranscriptFileSource,
            range: Option<AttachmentRange>,
        },
        CompleteAgentFiles {
            runtime_id: String,
            conversation_id: Option<String>,
            directory: Option<String>,
        },
    }

    Reports {
        QueryExecutionAnalytics { query: ExecutionAnalyticsQuery },
        ReadExecutionTurnDetail { turn_id: String },
        QuerySessionAnalytics { query: SessionAnalyticsQuery },
        CompareSessions {
            left_conversation_id: String,
            right_conversation_id: String,
            from_ms: i64,
            to_ms: i64,
        },
        ExportConversationTrajectory {
            runtime_id: String,
            conversation_id: String,
            options: TrajectoryExportOptions,
        },
        ExportExecutionDiagnostic {
            from_ms: i64,
            to_ms: i64,
            #[uniffi(default = None)]
            conversation_id: Option<String>,
        },
        ReadIndexedConversationDirectory,
        CancelObservedTurn {
            runtime_id: String,
            conversation_id: String,
            turn_id: String,
        },
    }

    Workspaces {
        ListRuntimeWorkspaces { runtime_id: String },
        ProvisionRuntimeWorkspace {
            runtime_id: String,
            request: crate::WorkspaceProvisionRequest,
        },
        RemoveRuntimeWorkspace {
            runtime_id: String,
            workspace_id: String,
        },
        RefreshRuntimeWorkspace {
            runtime_id: String,
            workspace_id: Option<String>,
        },
        ProbeAgentRuntimeDraftWithCredential {
            runtime: crate::AgentRuntime,
            auth_token: Option<std::sync::Arc<crate::AgentRuntimeCredential>>,
        },
        InspectCloudflareDeployEnvironment,
        ListCloudflareSandboxes {
            endpoint_url: String,
            auth_token: Option<std::sync::Arc<crate::AgentRuntimeCredential>>,
            runtime_id: Option<String>,
        },
        DeployCloudflareSandbox { request: crate::CloudflareDeployRequest },
        ListWorkspaces,
        UpsertWorkspace { workspace: crate::LogicalWorkspaceInput },
        DeleteWorkspace { workspace_id: String },
        AttachWorkspaceProjection {
            workspace_id: String,
            runtime_id: String,
            runtime_workspace_id: Option<String>,
            provision: Option<crate::WorkspaceProvisionRequest>,
            branch: Option<String>,
            read_only: bool,
        },
        DetachWorkspaceProjection {
            workspace_id: String,
            projection_id: String,
            remove_runtime_workspace: bool,
            recovery: Option<crate::WorkspaceDetachmentRecovery>,
        },
        RunRuntimeCommand { request: crate::WorkspaceCommandRequest },
    }

    Observation {
        ReadObservedAnalytics { query: ObservedAnalyticsQuery },
        ListSubscriptionModels { source: crate::SubscriptionModelSource },
    }
}
