use super::*;

#[derive(uniffi::Record)]
pub struct BindingMessageReference {
    pub runtime_id: String,
    pub conversation_id: String,
    pub message_id: String,
}

#[uniffi::export]
impl VeluneApplication {
    pub fn open_native_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<Option<String>, BindingError> {
        #[cfg(not(feature = "local-runtime"))]
        let _ = (runtime_id, conversation_id);
        let state = self.lock()?;
        let backend = state.as_ref().cloned().ok_or_else(BindingError::closed)?;
        drop(state);
        self.diagnostics.run_context(
            "bindings.open_native_conversation",
            self.trace_carrier.as_ref(),
            || match backend {
                #[cfg(feature = "local-runtime")]
                Backend::Local(service) => {
                    Ok(service.open_native_conversation(runtime_id, conversation_id)?)
                }
                #[allow(
                    unreachable_patterns,
                    reason = "The wildcard covers additional app variants in local-runtime builds"
                )]
                _ => Err(BindingError::unsupported("请在原生会话所在的机器上打开")),
            },
        )
    }

    pub fn export_conversation_trajectory(
        &self,
        runtime_id: String,
        conversation_id: String,
        options: TrajectoryExportOptions,
    ) -> Result<TrajectoryExportResult, BindingError> {
        request!(
            self,
            "export_conversation_trajectory",
            ExportConversationTrajectory {
                runtime_id,
                conversation_id,
                options
            }
        )
    }

    pub fn open_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "open_conversation",
            OpenConversation {
                runtime_id,
                conversation_id
            }
        )
    }
    pub fn read_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "read_conversation",
            ReadConversation {
                runtime_id,
                conversation_id
            }
        )
    }

    pub fn read_conversation_history_page(
        &self,
        runtime_id: String,
        conversation_id: String,
        before: Option<String>,
    ) -> Result<Option<ConversationHistoryPage>, BindingError> {
        self.read_history_interval(runtime_id, conversation_id, before, false)
    }

    pub fn read_conversation_transcript_window(
        &self,
        runtime_id: String,
        conversation_id: String,
        before: Option<String>,
    ) -> Result<Option<ConversationHistoryPage>, BindingError> {
        self.read_history_interval(runtime_id, conversation_id, before, true)
    }

    fn read_history_interval(
        &self,
        runtime_id: String,
        conversation_id: String,
        before: Option<String>,
        retain: bool,
    ) -> Result<Option<ConversationHistoryPage>, BindingError> {
        let result = self.request(
            "bindings.read_conversation_history_page",
            Command::ReadConversationHistoryPage {
                runtime_id,
                conversation_id,
                before,
                retain,
            },
        );
        match result {
            Ok(Response::ReadConversationHistoryPage(page)) => Ok(page),
            Err(BindingError::Diagnostic {
                failure_class: FailureClass::Unsupported,
                ..
            }) => Ok(None),
            Err(error) => Err(error),
            _ => Err(BindingError::contract("应用返回了不匹配的历史页")),
        }
    }

    pub fn read_conversation_history_payloads(
        &self,
        runtime_id: String,
        conversation_id: String,
        messages: Vec<HistoryPageMessageReference>,
    ) -> Result<Vec<DeliveredMessage>, BindingError> {
        request!(self, "read_conversation_history_payloads",
            ReadConversationHistoryPayloads { runtime_id, conversation_id, messages } => ReadMessagePayloads)
    }
}
