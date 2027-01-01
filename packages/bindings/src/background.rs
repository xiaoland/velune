use super::*;

#[uniffi::export]
impl VeluneApplication {
    /// Path and size of the runtime's own record of a conversation; absent when it has no local file.
    pub fn native_store(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<Option<NativeStore>, BindingError> {
        request!(
            self,
            "native_store",
            ReadNativeStore {
                runtime_id,
                conversation_id
            }
        )
    }

    /// The host's own assembled session info; a paired device gets the host's facts.
    pub fn session_info(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<SessionInfo, BindingError> {
        request!(
            self,
            "session_info",
            ReadSessionInfo {
                runtime_id,
                conversation_id
            }
        )
    }

    /// Sub-agents and collaborators of one conversation, projected by the host.
    pub fn agent_rows(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<AgentRows, BindingError> {
        request!(
            self,
            "agent_rows",
            ReadAgentRows {
                runtime_id,
                conversation_id
            }
        )
    }

    #[uniffi::method(default(manual = false))]
    pub fn background_tasks(
        &self,
        runtime_id: String,
        conversation_id: String,
        manual: bool,
    ) -> Result<BackgroundTaskList, BindingError> {
        request!(
            self,
            "background_tasks",
            ReadBackgroundTasks {
                runtime_id,
                conversation_id,
                manual
            }
        )
    }
    pub fn background_task_output(
        &self,
        runtime_id: String,
        conversation_id: String,
        task_id: String,
        request_id: Option<String>,
    ) -> Result<BackgroundTaskOutput, BindingError> {
        request!(
            self,
            "background_task_output",
            ReadBackgroundTaskOutput {
                runtime_id,
                conversation_id,
                task_id,
                request_id
            }
        )
    }
    pub fn stop_background_task(
        &self,
        runtime_id: String,
        conversation_id: String,
        task_id: String,
    ) -> Result<BackgroundTaskList, BindingError> {
        request!(
            self,
            "stop_background_task",
            StopBackgroundTask {
                runtime_id,
                conversation_id,
                task_id
            }
        )
    }

    pub fn stop_sub_agents(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "stop_sub_agents",
            StopSubAgents {
                runtime_id,
                conversation_id
            }
        )
    }
}
