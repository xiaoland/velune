use super::*;

impl<'a> borrowed::Providers<'a> {
    pub(in crate::command::traits) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::PreviewProviderImport { .. }
            | Self::ReadProviderBilling { .. }
            | Self::ReadProviderAccount { .. }
            | Self::ReadProviderQuota { .. }
            | Self::PreviewModelRoute { .. }
            | Self::ReadProviderQuotaHistory { .. }
            | Self::ReadQuotaAlerts { .. }
            | Self::ReadProviderApiKey { .. } => Traits::OBSERVATION,
            Self::RefreshProviderQuota { .. } | Self::ClearProviderQuotaHistory { .. } => {
                Traits::EFFECT
            }
            Self::ApplyProviderImport { .. }
            | Self::SaveProviderBilling { .. }
            | Self::SaveProvider { .. }
            | Self::DeleteProvider { .. }
            | Self::SaveModelRoute { .. }
            | Self::MoveQuotaLimit { .. }
            | Self::DeleteModelRoute { .. }
            | Self::SaveModelTemplate { .. }
            | Self::DeleteModelTemplate { .. } => Traits::REVISION_CHECKED,
        }
    }
}

impl<'a> borrowed::Authentication<'a> {
    pub(in crate::command::traits) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::ReplyRuntimeInteraction {
                runtime_id,
                conversation_id,
                ..
            } => {
                let address = CommandTarget::conversation(runtime_id, conversation_id);
                Traits {
                    operation_target: Some(address),
                    history_invalidation: Conversation(conversation_id),
                    trace_owner_queue: true,
                    ..Traits::MUTATION.live(Live::Reply, address, LiveStart::ReadHistory)
                }
            }
            Self::FetchPublicModelCatalog => Traits::OBSERVATION,
            Self::InspectAuthentication { .. }
            | Self::PollAuthentication
            | Self::CancelAuthentication
            | Self::InspectRuntimeAuthentication { .. }
            | Self::PollRuntimeAuthentication { .. }
            | Self::CancelRuntimeAuthentication { .. } => Traits::EFFECT,
            Self::StartAuthentication { .. }
            | Self::ReplyAuthentication { .. }
            | Self::StartRuntimeAuthentication { .. }
            | Self::LogoutRuntimeAuthentication { .. } => Traits::MUTATION,
            Self::LogoutAuthentication { .. } => Traits::REVISION_CHECKED,
        }
    }
}

impl<'a> borrowed::Files<'a> {
    pub(in crate::command::traits) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::UploadAttachment { .. } => Traits::EFFECT,
            Self::ReadAttachment { .. }
            | Self::ReadTranscriptFile { .. }
            | Self::CompleteAgentFiles { .. } => Traits {
                route: CommandRoute::WorkspaceExecution,
                ..Traits::OBSERVATION
            },
        }
    }
}

impl<'a> borrowed::Reports<'a> {
    pub(in crate::command::traits) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::CancelObservedTurn {
                runtime_id,
                conversation_id,
                ..
            } => {
                let address = CommandTarget::conversation(runtime_id, conversation_id);
                Traits {
                    operation_target: Some(address),
                    history_invalidation: Conversation(conversation_id),
                    trace_owner_queue: true,
                    ..Traits::MUTATION.live(Live::Cancel, address, LiveStart::Direct)
                }
            }
            Self::ExportConversationTrajectory { .. } => Traits {
                touch_view: false,
                ..Traits::OBSERVATION
            },
            Self::ReadIndexedConversationDirectory
            | Self::QueryExecutionAnalytics { .. }
            | Self::ReadExecutionTurnDetail { .. }
            | Self::QuerySessionAnalytics { .. }
            | Self::CompareSessions { .. }
            | Self::ExportExecutionDiagnostic { .. } => Traits::OBSERVATION,
        }
    }
}

impl<'a> borrowed::Workspaces<'a> {
    pub(in crate::command::traits) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::ListWorkspaces => Traits::OBSERVATION,
            Self::ProbeAgentRuntimeDraftWithCredential { runtime, .. } => {
                let delivery = if matches!(
                    runtime.spec,
                    crate::RuntimeEnvironmentSpec::CloudflareSandbox { .. }
                ) {
                    Traits::OBSERVATION
                } else {
                    Traits::EFFECT
                };
                Traits {
                    route: CommandRoute::CloudflareProvisioning,
                    ..delivery
                }
            }
            Self::InspectCloudflareDeployEnvironment | Self::ListCloudflareSandboxes { .. } => {
                Traits {
                    route: CommandRoute::CloudflareProvisioning,
                    ..Traits::OBSERVATION
                }
            }
            Self::DeployCloudflareSandbox { request } => Traits {
                route: CommandRoute::CloudflareProvisioning,
                operation_target: request
                    .runtime_id
                    .as_deref()
                    .map(|runtime_id| CommandTarget {
                        runtime_id,
                        conversation_id: None,
                    }),
                ..Traits::MUTATION
            },
            Self::UpsertWorkspace { .. } | Self::DeleteWorkspace { .. } => Traits::MUTATION,
            Self::ListRuntimeWorkspaces { .. } => Traits {
                route: CommandRoute::WorkspaceExecution,
                ..Traits::OBSERVATION
            },
            Self::AttachWorkspaceProjection { runtime_id, .. } => Traits {
                route: CommandRoute::WorkspaceExecution,
                operation_target: Some(CommandTarget {
                    runtime_id,
                    conversation_id: None,
                }),
                ..Traits::MUTATION
            },
            Self::DetachWorkspaceProjection { .. } => Traits {
                route: CommandRoute::WorkspaceExecution,
                ..Traits::MUTATION
            },
            Self::RunRuntimeCommand { request } => Traits {
                route: CommandRoute::WorkspaceExecution,
                operation_target: Some(CommandTarget {
                    runtime_id: &request.runtime_id,
                    conversation_id: None,
                }),
                ..Traits::EFFECT
            },
            Self::ProvisionRuntimeWorkspace { .. }
            | Self::RemoveRuntimeWorkspace { .. }
            | Self::RefreshRuntimeWorkspace { .. } => Traits::EFFECT,
        }
    }
}

impl<'a> borrowed::Observation<'a> {
    pub(in crate::command::traits) fn traits(self) -> CommandTraits<'a> {
        match self {
            Self::ReadObservedAnalytics { .. } | Self::ListSubscriptionModels { .. } => {
                Traits::OBSERVATION
            }
        }
    }
}
