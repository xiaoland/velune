use super::*;

#[uniffi::export]
impl VeluneApplication {
    pub fn open_side_chat(
        &self,
        runtime_id: String,
        conversation_id: String,
        selection: Option<ModelSelection>,
        effort: Option<String>,
        permission_mode: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "open_side_chat",
            OpenSideChat {
                runtime_id,
                conversation_id,
                selection,
                effort,
                permission_mode
            }
        )
    }

    #[uniffi::method(default(submission_id = None))]
    pub fn send_side_chat(
        &self,
        side_chat_id: String,
        target_runtime_id: String,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        submission_id: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "send_side_chat",
            SendSideChat {
                submission_id,
                side_chat_id,
                target_runtime_id,
                selection,
                turn
            }
        )
    }

    pub fn close_side_chat(&self, side_chat_id: String) -> Result<(), BindingError> {
        request!(self, "close_side_chat", CloseSideChat { side_chat_id }; unit)
    }

    pub fn conversation_activity(&self, since: u64) -> Result<ConversationActivity, BindingError> {
        request!(
            self,
            "conversation_activity",
            ReadConversationActivity { since }
        )
    }

    pub fn reply_runtime_interaction(
        &self,
        runtime_id: String,
        conversation_id: String,
        interaction_id: String,
        reply: RuntimeInteractionReply,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "reply_runtime_interaction",
            ReplyRuntimeInteraction {
                runtime_id,
                conversation_id,
                interaction_id,
                reply
            }
        )
    }
}
