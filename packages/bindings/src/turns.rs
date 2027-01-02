use super::*;

#[uniffi::export]
impl VeluneApplication {
    pub fn create_conversation(
        &self,
        runtime_id: String,
        cwd: Option<String>,
        selection: Option<ModelSelection>,
    ) -> Result<SnapshotResult, BindingError> {
        let project = None;
        let temporary = false;
        request!(
            self,
            "create_conversation",
            CreateConversation {
                runtime_id,
                cwd,
                temporary,
                project,
                selection
            }
        )
    }

    pub fn create_conversation_in_project(
        &self,
        runtime_id: String,
        project: String,
        selection: Option<ModelSelection>,
    ) -> Result<SnapshotResult, BindingError> {
        let cwd = None;
        let project = Some(project);
        let temporary = false;
        request!(
            self,
            "create_conversation_in_project",
            CreateConversation {
                runtime_id,
                cwd,
                temporary,
                project,
                selection
            }
        )
    }

    #[uniffi::method(default(submission_id = None))]
    pub fn send_turn(
        &self,
        source_runtime_id: String,
        conversation_id: String,
        target_runtime_id: String,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        submission_id: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "send_turn",
            SendTurn {
                submission_id,
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                selection,
                turn
            }
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the native callers’ existing submission signature"
    )]
    #[uniffi::method(default(submission_id = None))]
    pub fn send_turn_cancellable(
        &self,
        source_runtime_id: String,
        conversation_id: String,
        target_runtime_id: String,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        cancellation: Arc<VeluneSendCancellation>,
        submission_id: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "send_turn",
            SendTurn {
                submission_id,
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                selection,
                turn
            };
            cancellation = Some(cancellation), mismatch = "应用返回了不匹配的发送结果"
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Keep the native submission API positional"
    )]
    #[uniffi::method(default(cancellation = None, temporary = false))]
    pub fn create_conversation_with_turn(
        &self,
        runtime_id: String,
        cwd: Option<String>,
        project: Option<String>,
        selection: Option<ModelSelection>,
        first_turn: FirstTurn,
        cancellation: Option<Arc<VeluneSendCancellation>>,
        temporary: bool,
    ) -> Result<CreatedConversationTurn, BindingError> {
        request!(
            self,
            "create_conversation_with_turn",
            CreateConversationWithTurn {
                runtime_id,
                cwd,
                temporary,
                project,
                selection,
                first_turn
            };
            cancellation = cancellation, mismatch = "应用返回了不匹配的新会话结果"
        )
    }

    #[uniffi::method(default(submission_id = None))]
    pub fn send_side_chat_cancellable(
        &self,
        side_chat_id: String,
        target_runtime_id: String,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        cancellation: Arc<VeluneSendCancellation>,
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
            };
            cancellation = Some(cancellation), mismatch = "应用返回了不匹配的发送结果"
        )
    }

    #[uniffi::method(default(submission_id = None))]
    pub fn send_queue(
        &self,
        runtime_id: String,
        conversation_id: String,
        operation: SendQueueOperation,
        submission_id: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "send_queue",
            EditSendQueue {
                submission_id,
                runtime_id,
                conversation_id,
                operation
            }
        )
    }

    #[uniffi::method(default(submission_id = None))]
    pub fn steer_turn(
        &self,
        runtime_id: String,
        conversation_id: String,
        turn: ComposedTurn,
        target_runtime_id: Option<String>,
        submission_id: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "steer_turn",
            SteerTurn {
                submission_id,
                runtime_id,
                conversation_id,
                turn,
                target_runtime_id
            }
        )
    }

    pub fn compact_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
        selection: Option<ModelSelection>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "compact_conversation",
            CompactConversation {
                runtime_id,
                conversation_id,
                selection
            }
        )
    }

    pub fn resume_turn(
        &self,
        runtime_id: String,
        conversation_id: String,
        selection: Option<ModelSelection>,
        effort: Option<String>,
        permission_mode: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "resume_turn",
            ResumeTurn {
                runtime_id,
                conversation_id,
                selection,
                effort,
                permission_mode
            }
        )
    }

    pub fn delete_user_message(
        &self,
        runtime_id: String,
        conversation_id: String,
        message_id: String,
        truncate: bool,
        expected_revision: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "delete_user_message",
            DeleteUserMessage {
                runtime_id,
                conversation_id,
                message_id,
                truncate,
                expected_revision
            }
        )
    }

    pub fn fork_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
        message_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "fork_conversation",
            ForkConversation {
                runtime_id,
                conversation_id,
                message_id
            }
        )
    }

    pub fn cancel(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "cancel",
            Cancel {
                runtime_id,
                conversation_id
            }
        )
    }

    pub fn cancel_observed_turn(
        &self,
        runtime_id: String,
        conversation_id: String,
        turn_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "cancel",
            CancelObservedTurn {
                runtime_id,
                conversation_id,
                turn_id
            } => Cancel
        )
    }

    pub fn recover_continuation_association(
        &self,
        runtime_id: String,
        conversation_id: String,
        recovery_id: String,
    ) -> Result<ContinuationReceipt, BindingError> {
        request!(
            self,
            "recover_continuation_association",
            RecoverContinuationAssociation {
                runtime_id,
                conversation_id,
                recovery_id
            }
        )
    }

    pub fn takeover_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
        owner_token: String,
        method: velune_application_api::conversation::TakeoverMethod,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "takeover_conversation",
            TakeoverConversation {
                runtime_id,
                conversation_id,
                owner_token,
                method
            }
        )
    }

    pub fn set_conversation_handoff(
        &self,
        runtime_id: String,
        conversation_id: String,
        release: bool,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "set_conversation_handoff",
            SetConversationHandoff {
                runtime_id,
                conversation_id,
                release
            }
        )
    }
}
