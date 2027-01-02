use crate::local::attachments::StagedAttachments;
use crate::local::{
    CoreRuntime, Focus, Login, TurnRequest, cloudflare_provisioning::CloudflareWork,
};
use crate::*;
use velune_application_api::{
    ComposerTargetRequest, ConversationDeletionReceipt, FailureClass, SnapshotResult,
};

mod attachment_delivery;
pub(crate) use attachment_delivery::publish_upload;
mod dispatch;

pub(crate) use attachment_delivery::{TranscriptRead, publish_attachment, read_content};

pub(crate) struct PreparedHandoff<'a> {
    pub(crate) context: &'a crate::local::continuation_io::PreparedContext,
    pub(crate) work_id: &'a str,
    pub(crate) queued_message_id: Option<&'a str>,
    pub(crate) files: Option<&'a StagedAttachments>,
}

impl Application {
    pub(crate) fn prepare_cloudflare_command(
        &mut self,
        command: Command,
    ) -> Result<CloudflareWork, Failure> {
        let login = if matches!(command, Command::DeployCloudflareSandbox { .. }) {
            Login::Blocks
        } else {
            Login::Allows
        };
        self.runtime
            .serve(Focus::None, login, |core| match command {
                Command::ProbeAgentRuntimeDraftWithCredential {
                    runtime,
                    auth_token,
                } => core.prepare_cloudflare_probe(runtime, auth_token.as_deref()),
                Command::InspectCloudflareDeployEnvironment => Ok(CloudflareWork::Inspect),
                Command::ListCloudflareSandboxes {
                    endpoint_url,
                    auth_token,
                    runtime_id,
                } => core.prepare_cloudflare_list(
                    endpoint_url,
                    auth_token.as_deref(),
                    runtime_id.as_deref(),
                ),
                Command::DeployCloudflareSandbox { request } => {
                    core.prepare_cloudflare_deploy(request)
                }
                _ => Err(Failure::invalid("Cloudflare 命令不匹配").into()),
            })
            .map_err(Failure::from)
    }

    pub(crate) fn export_conversation_trajectory(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        options: &velune_application_api::TrajectoryExportOptions,
    ) -> Result<Response, Error> {
        Ok(Response::ExportConversationTrajectory(
            self.runtime
                .export_conversation_trajectory(runtime_id, conversation_id, options)?,
        ))
    }

    #[cfg(test)]
    pub(crate) fn execute_command(
        &mut self,
        command: Command,
        remote: bool,
        view: &ClientViewId,
    ) -> Result<Response, Failure> {
        self.execute_command_with_files(command, remote, view, None)
    }

    pub(crate) fn execute_command_with_files(
        &mut self,
        mut command: Command,
        remote: bool,
        view: &ClientViewId,
        files: Option<StagedAttachments>,
    ) -> Result<Response, Failure> {
        self.resolve_input_attachments(&mut command, view, remote)?;
        self.runtime.supersede_restart_for_command(command.traits());
        if let Command::ReplyRuntimeInteraction {
            runtime_id,
            conversation_id,
            interaction_id,
            ..
        } = &command
        {
            let snapshot = self
                .runtime
                .serve(
                    Focus::Conversation(conversation_id.clone()),
                    Login::Allows,
                    |core| core.snapshot(runtime_id, conversation_id),
                )
                .map_err(Failure::from)?;
            if !snapshot.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot
                    .pending_interactions
                    .iter()
                    .any(|interaction| interaction.id == *interaction_id)
            }) {
                return Err({
                    Failure::new(FailureClass::Stale, "此审批已被处理或已失效")
                        .with_code("stale_interaction")
                });
            }
        }
        let response = self
            .dispatch_command(command, view, files)
            .map_err(Failure::from)?;
        if remote {
            self.remote_response(response)
        } else {
            Ok(response)
        }
    }

    pub(crate) fn execute_prepared_handoff(
        &mut self,
        mut command: Command,
        remote: bool,
        view: &ClientViewId,
        handoff: PreparedHandoff<'_>,
    ) -> Result<Response, Failure> {
        self.resolve_input_attachments(&mut command, view, remote)?;
        let Command::SendPreparedHandoff {
            source_runtime_id,
            conversation_id,
            target_runtime_id,
            selection,
            turn,
            ..
        } = command
        else {
            return Err(Failure::invalid("prepared handoff command did not match"));
        };
        let result = self
            .runtime
            .serve_live_control(Focus::Conversation(conversation_id.clone()), |core| {
                core.send_prepared_handoff(
                    TurnRequest {
                        question_id: None,
                        submission_id: None,
                        cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
                        source_runtime_id,
                        conversation_id,
                        runtime_id: target_runtime_id,
                        selection,
                        turn,
                    },
                    handoff.context,
                    handoff.work_id,
                    handoff.queued_message_id,
                    handoff.files,
                )
            })
            .map_err(Failure::from)?;
        if remote {
            self.remote_response(Response::SendPreparedHandoff(result))
        } else {
            Ok(Response::SendPreparedHandoff(result))
        }
    }

    // Commands without a conversation keep the current focus. Only commands
    // that explicitly opt in may run while an interactive login is in progress.
    fn standard<T>(
        &mut self,
        run: impl FnOnce(&mut CoreRuntime) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.runtime.serve(Focus::None, Login::Blocks, run)
    }

    fn allowed_during_login<T>(
        &mut self,
        run: impl FnOnce(&mut CoreRuntime) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.runtime.serve(Focus::None, Login::Allows, run)
    }

    fn with_composer_target<T>(
        &mut self,
        request: ComposerTargetRequest,
        read: impl FnOnce(&mut CoreRuntime, ComposerTargetRequest, String) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let owner = self.composer.owner_id();
        let focus = request
            .conversation_id
            .clone()
            .map(Focus::Conversation)
            .unwrap_or(Focus::None);
        self.runtime
            .serve(focus, Login::Allows, |core| read(core, request, owner))
    }

    fn delete_conversation(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> Result<ConversationDeletionReceipt, Error> {
        self.runtime.serve(
            Focus::Conversation(conversation_id.into()),
            Login::Blocks,
            |core| core.delete_conversation(runtime_id, conversation_id),
        )
    }

    fn edit_send_queue(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        operation: SendQueueOperation,
        submission_id: Option<String>,
        files: Option<&StagedAttachments>,
    ) -> Result<SnapshotResult, Error> {
        let composer = &mut self.composer;
        self.runtime.with_live_conversation(
            runtime_id,
            conversation_id,
            |core, _| match operation {
                SendQueueOperation::Withdraw {
                    id,
                    expected_revision,
                } => core.withdraw_queued_turn(conversation_id, id, expected_revision, composer),
                _ => core.send_queue_submission(conversation_id, operation, submission_id, files),
            },
        )
    }
}

impl CoreRuntime {
    // Validate the addressed runtime after focusing. A linked conversation
    // can be addressed through either its first or its current segment.
    fn with_live_conversation<T>(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        run: impl FnOnce(&mut Self, &str) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.serve_live_control(Focus::Conversation(conversation_id.to_owned()), |core| {
            let addressed = core.conversation_operation_runtime_id(runtime_id, conversation_id)?;
            run(core, &addressed)
        })
    }
}
