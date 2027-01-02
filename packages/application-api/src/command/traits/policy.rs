use super::super::borrowed;
use super::*;
use crate::ProjectLibraryOperation;
use CommandRoute::{Handoff, HistoryWithSourceRefresh, Owner, ReadHistory, ReadHistoryPage};
use CommandTraits as Traits;
use ExecutionCommandKind as Live;
use HistoryInvalidation::{Conversation, Conversations};
use HistoryLookup::{Refresh, Retry};

mod catalog;

impl<'a> borrowed::Composer<'a> {
    pub(super) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::ManageComposerInputs { operation } => match operation {
                ComposerInputOperation::Read { .. } => Traits::OBSERVATION,
                ComposerInputOperation::Ensure { .. }
                | ComposerInputOperation::Save { .. }
                | ComposerInputOperation::RetainDraft { .. }
                | ComposerInputOperation::EnsureTarget { .. }
                | ComposerInputOperation::SaveTarget { .. }
                | ComposerInputOperation::Bind { .. }
                | ComposerInputOperation::SelectDraft { .. }
                | ComposerInputOperation::Promote { .. }
                | ComposerInputOperation::PromoteWithTarget { .. }
                | ComposerInputOperation::DiscardDraft { .. }
                | ComposerInputOperation::Forget { .. }
                | ComposerInputOperation::RegisterSubmission { .. }
                | ComposerInputOperation::RegisterEditSubmission { .. }
                | ComposerInputOperation::RegisterSideChatSubmission { .. }
                | ComposerInputOperation::BeginSubmission { .. }
                | ComposerInputOperation::ResolveSubmission { .. }
                | ComposerInputOperation::QuerySubmission { .. }
                | ComposerInputOperation::DiscardSubmission { .. } => Traits::EFFECT,
            },
            Self::ReadComposerTargetIdentity { request }
            | Self::ReadComposerTargetBasis { request, .. } => {
                let address = request
                    .conversation_id
                    .as_deref()
                    .filter(|id| crate::LocalConversation::of(id).is_none())
                    .map(|conversation_id| ConversationAddress {
                        runtime_id: &request.runtime_id,
                        conversation_id,
                    });
                Traits {
                    route: HistoryWithSourceRefresh(Retry(address)),
                    ..Traits::OBSERVATION
                }
            }
            Self::ReadComposerOwner
            | Self::ReadComposerTarget { .. }
            | Self::ReadComposerAttachment { .. } => Traits::OBSERVATION,
            Self::UploadComposerAttachment { .. }
            | Self::DeclareOversizedComposerAttachment { .. } => Traits::EFFECT,
        }
    }
}

impl<'a> borrowed::Lifecycle<'a> {
    pub(super) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::ManageScheduledTasks { operation } => match operation {
                ScheduledTasksOperation::List
                | ScheduledTasksOperation::PreviewImport { .. }
                | ScheduledTasksOperation::PreviewSchedule { .. } => Traits::OBSERVATION,
                ScheduledTasksOperation::Save { .. }
                | ScheduledTasksOperation::SetEnabled { .. }
                | ScheduledTasksOperation::Delete { .. }
                | ScheduledTasksOperation::RunNow { .. }
                | ScheduledTasksOperation::Import { .. }
                | ScheduledTasksOperation::ConfirmHandover { .. } => Traits::MUTATION,
            },
            Self::ReleaseView => Traits {
                touch_view: false,
                ..Traits::EFFECT
            },
            Self::SetObservedConversations { .. } | Self::ListDetachedRecoveryProblems => {
                Traits::OBSERVATION
            }
            Self::DiscardDetachedRecovery { .. } => Traits::EFFECT,
        }
    }
}

impl<'a> borrowed::Resources<'a> {
    pub(super) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::AdoptRuntimeResource { runtime_id, .. }
            | Self::ResolveResourceBinding { runtime_id, .. } => Traits {
                operation_target: Some(CommandTarget {
                    runtime_id,
                    conversation_id: None,
                }),
                ..Traits::REVISION_CHECKED
            },
            Self::ListResourceTemplates
            | Self::ReadResourceTemplate { .. }
            | Self::ImportRuntimeResource { .. }
            | Self::ReadResourceSyncStatus
            | Self::ReadResourceDrift { .. }
            | Self::ReadResourceCatalog
            | Self::ReadAssemblyRules
            | Self::PreviewAssembly { .. }
            | Self::ReadLoadedResources
            | Self::ReadResourceNativeImport { .. } => Traits::OBSERVATION,
            Self::SaveResourceTemplate { .. }
            | Self::ImportGitResource { .. }
            | Self::DeleteResourceTemplate { .. }
            | Self::SaveAssemblyRule { .. }
            | Self::DeleteAssemblyRule { .. }
            | Self::SetAssemblyOverride { .. }
            | Self::DistributeResourceTemplate { .. }
            | Self::ApplyResourceTemplate { .. } => Traits::REVISION_CHECKED,
        }
    }
}

impl<'a> borrowed::Analytics<'a> {
    pub(super) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::QueryAnalytics { .. } | Self::ReadProviderAnalytics { .. } => Traits::OBSERVATION,
        }
    }
}

impl<'a> borrowed::Discovery<'a> {
    pub(super) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::ReadRuntimeDiscoveryHints { .. }
            | Self::DiscoverAgentHarnesses { .. }
            | Self::RedetectRuntimeExecutable { .. }
            | Self::ReadHarnessExecutableHealth => Traits::OBSERVATION,
            Self::DiscoverRuntimes { .. } => Traits {
                route: CommandRoute::WorkspaceExecution,
                ..Traits::OBSERVATION
            },
        }
    }
}

impl<'a> borrowed::Preferences<'a> {
    pub(super) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::ReadConfiguration => Traits {
                route: CommandRoute::ListRefresh,
                ..Traits::OBSERVATION
            },
            Self::ReadComposerDrafts | Self::ReadComposerChoices => Traits::OBSERVATION,
            Self::SetConversationBrowserPreferences { .. } => Traits {
                route: CommandRoute::ViewRead,
                ..Traits::EFFECT
            },
            Self::SetComposerDraft { .. }
            | Self::SetNextTurnIntent { .. }
            | Self::SetRuntimeComposerChoices { .. } => Traits::EFFECT,
            Self::SetOutlinePresentation { .. }
            | Self::SetLinkedConversationOpening { .. }
            | Self::SetUsageDisplay { .. }
            | Self::SetContextUsageDisplay { .. }
            | Self::SetStatusLine { .. } => Traits::MUTATION,
        }
    }
}

impl<'a> borrowed::Browser<'a> {
    pub(super) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::OrganizeConversations {
                conversations,
                change: ConversationOrganizationChange::MoveToProject { .. },
            } => Traits {
                history_invalidation: Conversations(conversations),
                ..Traits::REVISION_CHECKED
            },
            Self::OrganizeConversations { conversations, .. } => Traits {
                history_invalidation: Conversations(conversations),
                ..Traits::MUTATION
            },
            Self::DismissConversationFailure {
                conversation_id, ..
            } => Traits {
                history_invalidation: Conversation(conversation_id),
                ..Traits::MUTATION
            },
            Self::SearchConversations { .. } => Traits {
                route: CommandRoute::ViewRead,
                ..Traits::OBSERVATION
            },
            Self::ShowArchivedConversations { .. } => Traits {
                route: CommandRoute::ViewRead,
                ..Traits::EFFECT
            },
            Self::FindConversation { .. } | Self::ResolveAgentUri { .. } => Traits::OBSERVATION,
            Self::LoadMoreConversations { .. } => Traits {
                route: CommandRoute::ViewRead,
                ..Traits::EFFECT
            },
            Self::SetConversationBrowserLimits { .. } => Traits::EFFECT,
            Self::ManageProjectLibrary { operation } => match operation {
                ProjectLibraryOperation::Read
                | ProjectLibraryOperation::ReadChanges
                | ProjectLibraryOperation::ReadSuggestions
                | ProjectLibraryOperation::BrowseFolders { .. }
                | ProjectLibraryOperation::ConfirmLocation { .. }
                | ProjectLibraryOperation::ResolveLocation { .. } => Traits::OBSERVATION,

                ProjectLibraryOperation::Edit { .. }
                | ProjectLibraryOperation::MergeChanges { .. }
                | ProjectLibraryOperation::SetConversationOrder { .. }
                | ProjectLibraryOperation::MoveSessions { .. } => Traits::MUTATION,
            },
        }
    }
}

impl<'a> borrowed::Runtimes<'a> {
    pub(super) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::SetAcpSessionConfig {
                runtime_id,
                conversation_id,
                ..
            } => Traits {
                operation_target: Some(CommandTarget::conversation(runtime_id, conversation_id)),
                ..Traits::REVISION_CHECKED
            }
            .live(
                ExecutionCommandKind::AcpConfig,
                CommandTarget::conversation(runtime_id, conversation_id),
                LiveStart::Direct,
            ),
            Self::ReadAcpLaunch { .. }
            | Self::ReadAcpRuntimeInfo { .. }
            | Self::ReadAcpSessionConfig { .. }
            | Self::ListAgentHarnesses
            | Self::ReadRuntimeExecution { .. }
            | Self::ReadRuntimeHomeDirectory { .. } => Traits::OBSERVATION,
            Self::SelectRuntime { .. } => Traits::EFFECT,
            Self::SetRuntimeModelAutoCompaction { .. } => Traits::MUTATION,
            Self::IdentifyAgentRuntime { .. } | Self::ProbeAgentRuntimeDraft { .. } => Traits {
                route: CommandRoute::WorkspaceExecution,
                ..Traits::EFFECT
            },
            Self::ProbeAgentRuntime { .. }
            | Self::ListAgentRuntimes
            | Self::ReadAgentRuntime { .. } => Traits {
                route: CommandRoute::WorkspaceExecution,
                ..Traits::OBSERVATION
            },
            Self::UpsertAgentRuntime { .. }
            | Self::DeleteAgentRuntime { .. }
            | Self::ControlAgentRuntime { .. }
            | Self::ConfigureAgentRuntime { .. }
            | Self::ReconcileAgentRuntimeConfiguration { .. }
            | Self::SetAgentRuntimeCredential { .. }
            | Self::ClearAgentRuntimeCredential { .. }
            | Self::UpsertAgentHarness { .. }
            | Self::DeleteAgentHarness { .. }
            | Self::UpsertRuntime { .. }
            | Self::UpsertRuntimeWithExecution { .. }
            | Self::UpsertAcpRuntime { .. }
            | Self::DeleteRuntime { .. } => Traits::REVISION_CHECKED,
        }
    }
}

impl<'a> borrowed::Conversations<'a> {
    pub(super) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::CreateConversation { runtime_id, .. } => {
                let address = CommandTarget {
                    runtime_id,
                    conversation_id: None,
                };
                Traits {
                    operation_target: Some(address),
                    trace_owner_queue: true,
                    ..Traits::MUTATION.live(Live::Create, address, LiveStart::Direct)
                }
            }
            Self::CreateConversationWithTurn { runtime_id, .. } => Traits {
                operation_target: Some(CommandTarget {
                    runtime_id,
                    conversation_id: None,
                }),
                trace_owner_queue: true,
                ..Traits::MUTATION
            },
            Self::ReadConversation {
                runtime_id,
                conversation_id,
            } => Traits {
                route: ReadHistory(ConversationAddress {
                    runtime_id,
                    conversation_id,
                }),
                trace_owner_queue: true,
                ..Traits::OBSERVATION
            },
            Self::ReadConversationHistoryPage {
                runtime_id,
                conversation_id,
                before,
                retain,
            } => Traits {
                route: ReadHistoryPage {
                    address: ConversationAddress {
                        runtime_id,
                        conversation_id,
                    },
                    before: before.as_deref(),
                    retain: *retain,
                },
                trace_owner_queue: true,
                ..Traits::OBSERVATION
            },
            Self::ReadSnapshot {
                runtime_id,
                conversation_id,
            }
            | Self::ReadSnapshotUpdate {
                runtime_id,
                conversation_id,
                ..
            } => Traits {
                route: HistoryWithSourceRefresh(Retry(Some(ConversationAddress {
                    runtime_id,
                    conversation_id,
                }))),
                ..Traits::OBSERVATION
            },
            Self::OpenConversation {
                runtime_id,
                conversation_id,
            } => Traits {
                route: HistoryWithSourceRefresh(Refresh(ConversationAddress {
                    runtime_id,
                    conversation_id,
                })),
                operation_target: Some(CommandTarget::conversation(runtime_id, conversation_id)),
                trace_owner_queue: true,
                ..Traits::EFFECT
            },
            Self::RenameConversation {
                runtime_id,
                conversation_id,
                ..
            }
            | Self::DeleteConversation {
                runtime_id,
                conversation_id,
            } => Traits {
                operation_target: Some(CommandTarget::conversation(runtime_id, conversation_id)),
                history_invalidation: Conversation(conversation_id),
                ..Traits::REVISION_CHECKED
            },
            Self::ReadRuntimeModels {
                runtime_id,
                conversation_id,
                project,
                model_id,
                mode,
            } => Traits {
                route: CommandRoute::RuntimeCatalog(RuntimeCatalogTarget {
                    runtime_id,
                    conversation_id: conversation_id.as_deref(),
                    project: project.as_deref(),
                    model_id: model_id.as_deref(),
                    mode: *mode,
                }),
                ..Traits::OBSERVATION
            },
            Self::ReadComposerQuota { .. }
            | Self::ReadMessagePayloads { .. }
            | Self::ReadConversationHistoryPayloads { .. }
            | Self::AwaitChanges { .. } => Traits::OBSERVATION,
        }
    }
}

impl<'a> borrowed::Turns<'a> {
    pub(super) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::SendTurn {
                source_runtime_id,
                conversation_id,
                turn,
                ..
            } => {
                let address = CommandTarget::conversation(source_runtime_id, conversation_id);
                Traits {
                    operation_target: Some(address),
                    history_invalidation: Conversation(conversation_id),
                    trace_owner_queue: true,
                    ..Traits::MUTATION.live(Live::Send, address, LiveStart::sending(turn))
                }
            }
            Self::SendCurrentTurn {
                source_runtime_id,
                conversation_id,
                turn,
                ..
            } => Traits {
                history_invalidation: Conversation(conversation_id),
                trace_owner_queue: true,
                ..Traits::MUTATION.live(
                    Live::Send,
                    CommandTarget::conversation(source_runtime_id, conversation_id),
                    LiveStart::sending(turn),
                )
            },
            Self::QueueHandoffSummary { .. } | Self::RetryQueuedHandoffSummary { .. } => Traits {
                route: Handoff(HandoffRoute::QueueSummary),
                ..Traits::MUTATION
            },
            Self::BeginHandoffSummary {
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                summary_model,
                effort,
            } => Traits {
                route: Handoff(HandoffRoute::BeginSummary {
                    source: ConversationAddress {
                        runtime_id: source_runtime_id,
                        conversation_id,
                    },
                    target_runtime_id,
                    summary_model: summary_model.as_ref(),
                    effort: effort.as_deref(),
                }),
                ..Traits::MUTATION
            },
            Self::ReadHandoffSummary { work_id } => Traits {
                route: Handoff(HandoffRoute::ReadSummary(work_id)),
                ..Traits::OBSERVATION
            },
            Self::CancelHandoffSummary { work_id } => Traits {
                route: Handoff(HandoffRoute::CancelSummary(work_id)),
                ..Traits::MUTATION
            },
            Self::SendPreparedHandoff { .. } => Traits {
                route: Handoff(HandoffRoute::SendPrepared),
                ..Traits::MUTATION
            },
            Self::ReadHandoffRequirements {
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                request_id,
            } => Traits {
                route: Handoff(HandoffRoute::ReadRequirements {
                    source: ConversationAddress {
                        runtime_id: source_runtime_id,
                        conversation_id,
                    },
                    target_runtime_id,
                    request_id: request_id.as_deref(),
                }),
                ..Traits::OBSERVATION
            },
            Self::EditSendQueue {
                runtime_id,
                conversation_id,
                operation: crate::SendQueueOperation::Add { .. },
                ..
            } => Traits {
                operation_target: Some(CommandTarget::conversation(runtime_id, conversation_id)),
                history_invalidation: Conversation(conversation_id),
                ..Traits::MUTATION
            }
            .live(
                ExecutionCommandKind::QueueAdd,
                CommandTarget::conversation(runtime_id, conversation_id),
                LiveStart::ReadHistory,
            ),
            Self::EditSendQueue {
                runtime_id,
                conversation_id,
                operation:
                    crate::SendQueueOperation::Steer { id, .. }
                    | crate::SendQueueOperation::Remove { id, .. },
                ..
            } if id.starts_with("cohub-queued:") => Traits {
                operation_target: Some(CommandTarget::conversation(runtime_id, conversation_id)),
                history_invalidation: Conversation(conversation_id),
                ..Traits::MUTATION
            }
            .live(
                ExecutionCommandKind::QueueControl,
                CommandTarget::conversation(runtime_id, conversation_id),
                LiveStart::Direct,
            ),
            Self::EditSendQueue {
                runtime_id,
                conversation_id,
                ..
            } => Traits {
                operation_target: Some(CommandTarget::conversation(runtime_id, conversation_id)),
                history_invalidation: Conversation(conversation_id),
                ..Traits::MUTATION
            },
            Self::ForkConversation {
                runtime_id,
                conversation_id,
                ..
            } => Traits {
                operation_target: Some(CommandTarget::conversation(runtime_id, conversation_id)),
                ..Traits::MUTATION
            },
            Self::CompactConversation {
                conversation_id, ..
            } => Traits {
                history_invalidation: Conversation(conversation_id),
                ..Traits::MUTATION
            },
            Self::Cancel {
                runtime_id,
                conversation_id,
            } => {
                let address = CommandTarget::conversation(runtime_id, conversation_id);
                Traits {
                    operation_target: Some(address),
                    history_invalidation: Conversation(conversation_id),
                    trace_owner_queue: true,
                    ..Traits::MUTATION.live(Live::Cancel, address, LiveStart::Direct)
                }
            }
            Self::StopSubAgents {
                runtime_id,
                conversation_id,
            } => {
                let address = CommandTarget::conversation(runtime_id, conversation_id);
                Traits {
                    operation_target: Some(address),
                    history_invalidation: Conversation(conversation_id),
                    ..Traits::MUTATION.live(Live::StopBackground, address, LiveStart::Direct)
                }
            }
            Self::ResumeTurn {
                runtime_id,
                conversation_id,
                ..
            } => {
                let address = CommandTarget::conversation(runtime_id, conversation_id);
                Traits {
                    operation_target: Some(address),
                    history_invalidation: Conversation(conversation_id),
                    ..Traits::MUTATION.live(
                        Live::Resume,
                        address,
                        LiveStart::SupersedeRestartThenReadHistory,
                    )
                }
            }
            Self::SteerTurn {
                runtime_id,
                conversation_id,
                ..
            } => {
                let address = CommandTarget::conversation(runtime_id, conversation_id);
                Traits {
                    operation_target: Some(address),
                    history_invalidation: Conversation(conversation_id),
                    ..Traits::MUTATION.live(Live::Steer, address, LiveStart::Direct)
                }
            }
            Self::EditMessage {
                runtime_id,
                conversation_id,
                ..
            } => {
                let address = CommandTarget::conversation(runtime_id, conversation_id);
                Traits {
                    operation_target: Some(address),
                    history_invalidation: Conversation(conversation_id),
                    ..Traits::REVISION_CHECKED.live(Live::Edit, address, LiveStart::Direct)
                }
            }
            Self::DeleteUserMessage {
                runtime_id,
                conversation_id,
                ..
            } => {
                let address = CommandTarget::conversation(runtime_id, conversation_id);
                Traits {
                    history_invalidation: Conversation(conversation_id),
                    ..Traits::REVISION_CHECKED.live(Live::Delete, address, LiveStart::Direct)
                }
            }
            Self::ReadReasoningEfforts { .. } => Traits::OBSERVATION,
        }
    }
}

impl<'a> borrowed::Activity<'a> {
    pub(super) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::RecoverContinuationAssociation {
                runtime_id,
                conversation_id,
                ..
            } => Traits {
                operation_target: Some(CommandTarget::conversation(runtime_id, conversation_id)),
                history_invalidation: Conversation(conversation_id),
                trace_owner_queue: true,
                ..Traits::MUTATION
            },
            Self::TakeoverConversation {
                runtime_id,
                conversation_id,
                ..
            }
            | Self::SetConversationHandoff {
                runtime_id,
                conversation_id,
                ..
            } => Traits {
                route: HistoryWithSourceRefresh(Retry(Some(ConversationAddress {
                    runtime_id,
                    conversation_id,
                }))),
                operation_target: Some(CommandTarget::conversation(runtime_id, conversation_id)),
                history_invalidation: Conversation(conversation_id),
                trace_owner_queue: true,
                ..Traits::MUTATION
            },
            Self::OpenSideChat {
                runtime_id,
                conversation_id,
                ..
            } => Traits {
                route: HistoryWithSourceRefresh(Retry(Some(ConversationAddress {
                    runtime_id,
                    conversation_id,
                }))),
                operation_target: Some(CommandTarget::conversation(runtime_id, conversation_id)),
                ..Traits::MUTATION
            },
            Self::SendSideChat { side_chat_id, .. } => Traits {
                route: Owner {
                    submission_conversation_id: Some(side_chat_id),
                },
                ..Traits::MUTATION
            },
            Self::ReadNativeStore { .. }
            | Self::ReadSessionInfo { .. }
            | Self::ReadAgentRows { .. }
            | Self::ReadBackgroundTasks { .. }
            | Self::ReadBackgroundTaskOutput { .. }
            | Self::ReadConversationActivity { .. } => Traits::OBSERVATION,
            Self::StopBackgroundTask { .. } | Self::CloseSideChat { .. } => Traits::MUTATION,
            Self::ReadWorkingBranch { .. }
            | Self::ReadWorkingChanges { .. }
            | Self::ReadFileDiff { .. } => Traits {
                route: CommandRoute::WorkspaceExecution,
                ..Traits::OBSERVATION
            },
        }
    }
}
