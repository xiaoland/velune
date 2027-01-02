use super::*;
use command_groups::Activity;

impl Application {
    pub(super) fn dispatch_activity(&mut self, command: Activity) -> Result<Response, Error> {
        Ok(match command {
            Activity::ReadWorkingBranch { .. }
            | Activity::ReadWorkingChanges { .. }
            | Activity::ReadFileDiff { .. } => {
                return Err(Failure::invalid("工作区命令需要后台执行").into());
            }
            Activity::OpenSideChat {
                runtime_id,
                conversation_id,
                selection,
                effort,
                permission_mode,
            } => Response::OpenSideChat(self.runtime.serve(
                Focus::Conversation(conversation_id.clone()),
                Login::Blocks,
                |core| {
                    core.open_side_chat(
                        &runtime_id,
                        &conversation_id,
                        selection,
                        effort,
                        permission_mode,
                    )
                },
            )?),
            Activity::SendSideChat {
                submission_id: _,
                side_chat_id,
                target_runtime_id,
                selection,
                turn,
            } => Response::SendSideChat(self.runtime.serve(
                Focus::Existing(side_chat_id.clone()),
                Login::Blocks,
                |core| core.send_side_chat(&side_chat_id, &target_runtime_id, selection, turn),
            )?),
            Activity::CloseSideChat { side_chat_id } => {
                self.runtime.serve(
                    Focus::Existing(side_chat_id.clone()),
                    Login::Allows,
                    |core| core.close_side_chat(&side_chat_id),
                )?;
                Response::CloseSideChat
            }
            Activity::ReadNativeStore {
                runtime_id,
                conversation_id,
            } => Response::ReadNativeStore(
                self.standard(|core| Ok(core.native_store(&runtime_id, &conversation_id)))?,
            ),
            Activity::ReadSessionInfo {
                runtime_id,
                conversation_id,
            } => Response::ReadSessionInfo(self.runtime.serve(
                Focus::Conversation(conversation_id.clone()),
                Login::Allows,
                |core| core.session_info(&runtime_id, &conversation_id),
            )?),
            Activity::ReadAgentRows {
                runtime_id,
                conversation_id,
            } => Response::ReadAgentRows(self.runtime.serve(
                Focus::Conversation(conversation_id.clone()),
                Login::Allows,
                |core| core.agent_rows(&runtime_id, &conversation_id),
            )?),
            Activity::ReadBackgroundTasks {
                runtime_id,
                conversation_id,
                manual,
            } => Response::ReadBackgroundTasks(self.runtime.background_tasks(
                &runtime_id,
                &conversation_id,
                manual,
            )?),
            Activity::ReadBackgroundTaskOutput {
                runtime_id,
                conversation_id,
                task_id,
                request_id,
            } => Response::ReadBackgroundTaskOutput(self.runtime.read_background_task_output(
                &runtime_id,
                &conversation_id,
                &task_id,
                request_id.as_deref(),
            )?),
            Activity::StopBackgroundTask {
                runtime_id,
                conversation_id,
                task_id,
            } => Response::StopBackgroundTask(self.runtime.stop_background_task(
                &runtime_id,
                &conversation_id,
                &task_id,
            )?),
            Activity::RecoverContinuationAssociation {
                runtime_id,
                conversation_id,
                recovery_id,
            } => Response::RecoverContinuationAssociation(self.standard(|core| {
                core.recover_continuation_association(&runtime_id, &conversation_id, &recovery_id)
            })?),
            Activity::TakeoverConversation {
                runtime_id,
                conversation_id,
                owner_token,
                method,
            } => Response::TakeoverConversation(self.runtime.takeover_conversation(
                &runtime_id,
                &conversation_id,
                &owner_token,
                method,
            )?),
            Activity::SetConversationHandoff {
                runtime_id,
                conversation_id,
                release,
            } => Response::SetConversationHandoff(self.runtime.set_conversation_handoff(
                &runtime_id,
                &conversation_id,
                release,
            )?),
            Activity::ReadConversationActivity { since } => Response::ReadConversationActivity(
                self.standard(|core| Ok(core.conversation_activity(since)))?,
            ),
        })
    }
}
