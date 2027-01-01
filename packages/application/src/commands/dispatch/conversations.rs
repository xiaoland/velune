use super::*;
use command_groups::Conversations;

impl Application {
    pub(super) fn dispatch_conversations(
        &mut self,
        command: Conversations,
    ) -> Result<Response, Error> {
        Ok(match command {
            Conversations::CreateConversationWithTurn { .. } => {
                return Err(Error::invalid("新会话与首轮由应用所有者分步执行"));
            }
            Conversations::AwaitChanges { .. } => {
                return Err(Error::from(crate::Failure::new(
                    crate::FailureClass::Unsupported,
                    "等待变化只能经应用所有者发出",
                )));
            }
            Conversations::CreateConversation {
                runtime_id,
                cwd,
                temporary,
                project,
                selection,
            } => {
                if temporary && (cwd.is_some() || project.is_some()) {
                    return Err(Error::invalid("临时工作目录与现有目录或项目不能同时选择"));
                }
                Response::CreateConversation(self.runtime.serve_live_control(
                    Focus::New,
                    |core| {
                        let result = if temporary {
                            core.create_conversation_in_temporary_directory(&runtime_id, selection)?
                        } else {
                            core.create_conversation_target(&runtime_id, cwd, project, selection)?
                        };
                        // The Composer is the user's own creation action; the native
                        // record may later look programmatic (exec, app-server).
                        // A failed mark leaves the conversation without origin evidence
                        // (shown under "全部"); it must not fail an already-made creation.
                        if let Err(error) = core.record_new_conversation_initiator(
                            velune_conversation::ConversationInitiator::Human,
                        ) {
                            tracing::warn!(target: "velune_application", event = "conversation_initiator_store_failed", detail = %error);
                        }
                        Ok(result)
                    },
                )?)
            }
            Conversations::ReadComposerQuota { context, refresh } => Response::ReadComposerQuota(
                self.standard(|core| core.composer_quota(context, refresh))?,
            ),
            Conversations::ReadRuntimeModels {
                runtime_id,
                conversation_id,
                project,
                model_id,
            } => Response::ReadRuntimeModels(self.standard(|core| {
                core.runtime_models_for(
                    &runtime_id,
                    conversation_id.as_deref(),
                    project.as_deref(),
                    model_id.as_deref(),
                )
                .map(|models| velune_application_api::RuntimeModelCatalog {
                    models: models.into_parts().0,
                    ..Default::default()
                })
            })?),
            Conversations::OpenConversation { .. } => {
                return Err(Error::invalid("会话刷新由历史线程执行"));
            }
            Conversations::ReadConversation {
                runtime_id,
                conversation_id,
            } => Response::ReadConversation(self.runtime.serve(
                Focus::Existing(conversation_id.clone()),
                Login::Blocks,
                |core| core.read_conversation(&runtime_id, &conversation_id),
            )?),
            Conversations::RenameConversation {
                runtime_id,
                conversation_id,
                title,
            } => Response::RenameConversation(self.runtime.serve(
                Focus::Conversation(conversation_id.clone()),
                Login::Blocks,
                |core| core.rename_conversation(&runtime_id, &conversation_id, &title),
            )?),
            Conversations::DeleteConversation {
                runtime_id,
                conversation_id,
            } => Response::DeleteConversation(
                self.delete_conversation(&runtime_id, &conversation_id)?,
            ),
            Conversations::ReadSnapshot {
                runtime_id,
                conversation_id,
            } => Response::ReadSnapshot(self.runtime.serve(
                Focus::Conversation(conversation_id.clone()),
                Login::Allows,
                |core| core.snapshot(&runtime_id, &conversation_id),
            )?),
            Conversations::ReadConversationHistoryPage { .. } => {
                Response::ReadConversationHistoryPage(None)
            }
            Conversations::ReadSnapshotUpdate {
                runtime_id,
                conversation_id,
                since,
            } => Response::ReadSnapshotUpdate(self.runtime.serve(
                Focus::Conversation(conversation_id.clone()),
                Login::Allows,
                |core| core.snapshot_update(&runtime_id, &conversation_id, since),
            )?),
            Conversations::ReadConversationHistoryPayloads {
                runtime_id,
                conversation_id,
                messages,
            } => Response::ReadMessagePayloads(self.allowed_during_login(|core| {
                let runtime =
                    core.conversation_operation_runtime_id(&runtime_id, &conversation_id)?;
                Ok(core.history_page_payloads(&runtime, &conversation_id, &messages))
            })?),
            Conversations::ReadMessagePayloads {
                runtime_id,
                conversation_id,
                message_ids,
            } => Response::ReadMessagePayloads(self.allowed_during_login(|core| {
                let runtime =
                    core.conversation_operation_runtime_id(&runtime_id, &conversation_id)?;
                Ok(core.message_payloads(&runtime, &conversation_id, &message_ids))
            })?),
        })
    }
}
