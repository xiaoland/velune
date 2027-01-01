use super::*;

#[uniffi::export]
impl VeluneApplication {
    pub fn scheduled_tasks(
        &self,
        operation: ScheduledTasksOperation,
    ) -> Result<ScheduledTasksState, BindingError> {
        request!(self, "scheduled_tasks", ManageScheduledTasks { operation })
    }
    pub fn snapshot(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "snapshot",
            ReadSnapshot {
                runtime_id,
                conversation_id
            }
        )
    }
    pub fn snapshot_update(
        &self,
        runtime_id: String,
        conversation_id: String,
        since: TranscriptCursor,
    ) -> Result<SnapshotUpdate, BindingError> {
        request!(
            self,
            "snapshot_update",
            ReadSnapshotUpdate {
                runtime_id,
                conversation_id,
                since
            }
        )
    }
    pub fn await_changes(
        &self,
        list: Option<u64>,
        composer: Option<u64>,
        conversations: Vec<ConversationWatch>,
        wait_ms: u32,
    ) -> Result<ChangeNotice, BindingError> {
        self.await_changes_with_data(list, composer, conversations, Vec::new(), wait_ms)
    }

    pub fn await_changes_with_data(
        &self,
        list: Option<u64>,
        composer: Option<u64>,
        conversations: Vec<ConversationWatch>,
        topics: Vec<DataCursor>,
        wait_ms: u32,
    ) -> Result<ChangeNotice, BindingError> {
        request!(
            self,
            "await_changes",
            AwaitChanges {
                list,
                composer,
                conversations,
                topics,
                wait_ms
            }
        )
    }
    pub fn message_payloads(
        &self,
        runtime_id: String,
        conversation_id: String,
        message_ids: Vec<String>,
    ) -> Result<Vec<DeliveredMessage>, BindingError> {
        request!(
            self,
            "message_payloads",
            ReadMessagePayloads {
                runtime_id,
                conversation_id,
                message_ids
            }
        )
    }
}
