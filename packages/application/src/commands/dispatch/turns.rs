use super::*;
use command_groups::Turns;

impl Application {
    pub(super) fn dispatch_turns(
        &mut self,
        command: Turns,
        files: Option<StagedAttachments>,
    ) -> Result<Response, Error> {
        Ok(match command {
            Turns::SendTurn {
                submission_id,
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                selection,
                turn,
            } => Response::SendTurn(self.runtime.serve_live_control(
                Focus::Conversation(conversation_id.clone()),
                |core| {
                    core.send_turn_with_files(
                        TurnRequest {
                            question_id: None,
                            submission_id,
                            cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
                            source_runtime_id,
                            conversation_id,
                            runtime_id: target_runtime_id,
                            selection,
                            turn,
                        },
                        files.as_ref(),
                    )
                },
            )?),
            Turns::ReadHandoffRequirements { .. }
            | Turns::BeginHandoffSummary { .. }
            | Turns::QueueHandoffSummary { .. }
            | Turns::RetryQueuedHandoffSummary { .. }
            | Turns::ReadHandoffSummary { .. }
            | Turns::CancelHandoffSummary { .. }
            | Turns::SendPreparedHandoff { .. } => {
                return Err(Error::invalid(
                    "handoff work must be handled by the application owner",
                ));
            }
            Turns::SendCurrentTurn {
                source_runtime_id,
                conversation_id,
                turn,
            } => Response::SendTurn(self.runtime.serve_live_control(
                Focus::Conversation(conversation_id.clone()),
                |core| {
                    core.send_current_turn(source_runtime_id, conversation_id, turn, files.as_ref())
                },
            )?),
            Turns::ReadReasoningEfforts {
                runtime_id,
                model_record_key,
            } => {
                Response::ReadReasoningEfforts(self.standard(|core| {
                    core.runtime_reasoning_efforts(runtime_id, model_record_key)
                })?)
            }
            Turns::EditSendQueue {
                submission_id,
                runtime_id,
                conversation_id,
                operation,
            } => Response::EditSendQueue(self.edit_send_queue(
                &runtime_id,
                &conversation_id,
                operation,
                submission_id,
                files.as_ref(),
            )?),
            Turns::SteerTurn {
                submission_id: _,
                runtime_id,
                conversation_id,
                turn,
                target_runtime_id,
            } => Response::SteerTurn(self.runtime.with_live_conversation(
                &runtime_id,
                &conversation_id,
                |core, _| core.steer_turn(&turn, target_runtime_id.as_deref(), files.as_ref()),
            )?),
            Turns::CompactConversation {
                runtime_id,
                conversation_id,
                selection,
            } => Response::CompactConversation(self.runtime.serve(
                Focus::Conversation(conversation_id.clone()),
                Login::Blocks,
                |core| {
                    let runtime_id =
                        core.conversation_operation_runtime_id(&runtime_id, &conversation_id)?;
                    core.compact_conversation(&runtime_id, selection)
                },
            )?),
            Turns::ResumeTurn {
                runtime_id,
                conversation_id,
                selection,
                effort,
                permission_mode,
            } => Response::ResumeTurn(self.runtime.with_live_conversation(
                &runtime_id,
                &conversation_id,
                |core, id| core.resume_turn(id, selection, effort, permission_mode),
            )?),
            Turns::DeleteUserMessage {
                runtime_id,
                conversation_id,
                message_id,
                truncate,
                expected_revision,
            } => Response::DeleteUserMessage(self.runtime.serve_live_control(
                Focus::Conversation(conversation_id.clone()),
                |core| {
                    core.delete_user_message(
                        &runtime_id,
                        &conversation_id,
                        &message_id,
                        truncate,
                        &expected_revision,
                    )
                },
            )?),
            Turns::EditMessage {
                runtime_id,
                conversation_id,
                message_id,
                placement,
                target_runtime_id,
                expected_revision,
                selection,
                turn,
                ..
            } => Response::EditMessage(self.runtime.serve_live_control(
                Focus::Conversation(conversation_id.clone()),
                |core| {
                    core.edit_message_with_revision(
                        &runtime_id,
                        &conversation_id,
                        &message_id,
                        placement,
                        target_runtime_id.as_deref(),
                        expected_revision.as_deref(),
                        selection,
                        turn,
                        files,
                    )
                },
            )?),
            Turns::ForkConversation {
                runtime_id,
                conversation_id,
                message_id,
            } => Response::ForkConversation(self.runtime.serve(
                Focus::Conversation(conversation_id.clone()),
                Login::Blocks,
                |core| core.fork_message(&runtime_id, &conversation_id, &message_id),
            )?),
            Turns::Cancel {
                runtime_id,
                conversation_id,
            } => Response::Cancel(self.runtime.with_live_conversation(
                &runtime_id,
                &conversation_id,
                CoreRuntime::cancel,
            )?),
            Turns::StopSubAgents {
                runtime_id,
                conversation_id,
            } => Response::StopSubAgents(self.runtime.with_live_conversation(
                &runtime_id,
                &conversation_id,
                CoreRuntime::stop_sub_agents,
            )?),
        })
    }
}
