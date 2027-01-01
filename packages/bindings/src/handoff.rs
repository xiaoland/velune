use super::*;

#[derive(uniffi::Record)]
pub struct BindingQueuedHandoffSummary {
    pub source_runtime_id: String,
    pub conversation_id: String,
    pub target_runtime_id: String,
    pub selection: Option<ModelSelection>,
    pub turn: ComposedTurn,
    pub summary_model: Option<ModelSelection>,
    pub effort: Option<String>,
}

#[uniffi::export]
impl VeluneApplication {
    pub fn read_handoff_requirements(
        &self,
        source_runtime_id: String,
        conversation_id: String,
        target_runtime_id: String,
        request_id: Option<String>,
    ) -> Result<HandoffRequirements, BindingError> {
        request!(
            self,
            "read_handoff_requirements",
            ReadHandoffRequirements {
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                request_id
            }
        )
    }

    pub fn begin_handoff_summary(
        &self,
        source_runtime_id: String,
        conversation_id: String,
        target_runtime_id: String,
        summary_model: Option<ModelSelection>,
        effort: Option<String>,
    ) -> Result<HandoffSummaryStart, BindingError> {
        request!(
            self,
            "begin_handoff_summary",
            BeginHandoffSummary {
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                summary_model,
                effort
            }
        )
    }

    #[uniffi::method(default(submission_id = None))]
    pub fn queue_handoff_summary(
        &self,
        request: BindingQueuedHandoffSummary,
        submission_id: Option<String>,
    ) -> Result<QueuedHandoffSummaryStart, BindingError> {
        let BindingQueuedHandoffSummary {
            source_runtime_id,
            conversation_id,
            target_runtime_id,
            selection,
            turn,
            summary_model,
            effort,
        } = request;
        request!(
            self,
            "queue_handoff_summary",
            QueueHandoffSummary {
                submission_id,
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                selection,
                turn,
                summary_model,
                effort
            }
        )
    }

    pub fn retry_queued_handoff_summary(
        &self,
        source_runtime_id: String,
        conversation_id: String,
        queued_message_id: String,
        summary_model: Option<ModelSelection>,
        effort: Option<String>,
    ) -> Result<QueuedHandoffSummaryStart, BindingError> {
        request!(
            self,
            "retry_queued_handoff_summary",
            RetryQueuedHandoffSummary {
                source_runtime_id,
                conversation_id,
                queued_message_id,
                summary_model,
                effort
            }
        )
    }

    pub fn read_handoff_summary(
        &self,
        work_id: String,
    ) -> Result<HandoffSummaryStatus, BindingError> {
        request!(self, "read_handoff_summary", ReadHandoffSummary { work_id })
    }

    pub fn cancel_handoff_summary(
        &self,
        work_id: String,
    ) -> Result<HandoffSummaryStatus, BindingError> {
        request!(
            self,
            "cancel_handoff_summary",
            CancelHandoffSummary { work_id }
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the native callers’ existing handoff signature"
    )]
    pub fn send_prepared_handoff_cancellable(
        &self,
        source_runtime_id: String,
        conversation_id: String,
        target_runtime_id: String,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        prepared_token: String,
        cancellation: Arc<VeluneSendCancellation>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "send_prepared_handoff",
            SendPreparedHandoff {
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                selection,
                turn,
                prepared_token
            };
            cancellation = Some(cancellation), mismatch = "应用返回了不匹配的交接发送结果"
        )
    }
}
