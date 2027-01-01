use super::*;
use velune_agent_runtime::history::ClaudeTasks;
use velune_application_api::DataTopic;
use velune_conversation::{BackgroundTaskList, BackgroundTaskOutput, BackgroundTaskOutputStatus};

#[derive(Default)]
pub(super) struct Observations {
    lists: BTreeMap<String, BackgroundTaskList>,
    outputs: BTreeMap<String, u64>,
    claude: BTreeMap<String, ClaudeObservation>,
}

struct ClaudeObservation {
    config: HistoryConfig,
    native_id: String,
    tasks: ClaudeTasks,
    used_at: std::time::Instant,
}

impl CoreRuntime {
    pub(super) fn publish_background_observations(&mut self) {
        let mut next = Observations::default();
        for session in std::iter::once(&self.session).chain(&self.parked) {
            let Some(id) = session.conversation_id() else {
                continue;
            };
            let Some(live) = session.active_state.live() else {
                if let Some(snapshot) = session.projected()
                    && self.external_turn_is_active(&snapshot.conversation.runtime_id, id)
                    && self.is_claude_background_runtime(&snapshot.conversation.runtime_id)
                {
                    next.lists
                        .insert(id.into(), Self::externally_managed_background_tasks());
                }
                continue;
            };
            if let Ok(list) = Self::read_background_observation(live)
                && list != BackgroundTaskList::default()
            {
                next.lists.insert(id.into(), list);
            }
            let output_revision = live.background_output_revision();
            if output_revision != 0 {
                next.outputs.insert(id.into(), output_revision);
            }
        }
        if next.lists != self.background_observations.lists {
            self.data_changes.publish(DataTopic::BackgroundTasks);
        }
        if next.outputs != self.background_observations.outputs {
            self.data_changes.publish(DataTopic::BackgroundOutput);
        }
        self.background_observations.lists = next.lists;
        self.background_observations.outputs = next.outputs;
    }

    pub(crate) fn background_tasks(
        &mut self,
        runtime: &str,
        conversation: &str,
        manual: bool,
    ) -> Result<BackgroundTaskList, RuntimeError> {
        let runtime = self.conversation_operation_runtime_id(runtime, conversation)?;
        let mut observed = BackgroundTaskList::default();
        let mut connected = false;
        if let Some(session) =
            Self::observed_session(&mut self.session, &mut self.parked, &runtime, conversation)?
        {
            if let Some(live) = session.active_state.live_mut() {
                connected = true;
                live.refresh_background_tasks(manual)
                    .map_err(|error| RuntimeError::context("刷新后台任务", error))?;
                observed = Self::read_background_observation(live)?;
            }
        }
        if !self.is_claude_background_runtime(&runtime) {
            return Ok(observed);
        }
        if !connected && manual {
            self.request_detached_turn_connection(conversation);
        }
        let external = self.external_turn_is_active(&runtime, conversation);
        match self.refresh_claude_task_history(&runtime, conversation) {
            Some(source) => Ok(source.tasks.merge(observed, external)),
            None => Ok(ClaudeTasks::default().merge(observed, external)),
        }
    }

    fn claude_task_source(
        &self,
        runtime: &str,
        conversation: &str,
    ) -> Option<(HistoryConfig, String)> {
        let address = self.conversation_read_address(runtime, conversation).ok()?;
        let source = self.resolve_runtime_address(&address.context_runtime_id);
        let runtime = source.configured_instance().ok()?;
        if runtime.type_id != RuntimeKind::ClaudeCode {
            return None;
        }
        let source = self.runtime_source_key(runtime).ok()?;
        let runtime_source::Reader::Native(config) = source.reader() else {
            return None;
        };
        let prefix = format!("{}:", address.context_runtime_id);
        let native = address.native_id.strip_prefix(&prefix)?;
        Some((config.clone(), native.into()))
    }

    fn refresh_claude_task_history(
        &mut self,
        runtime: &str,
        conversation: &str,
    ) -> Option<&ClaudeObservation> {
        let (config, native_id) = self.claude_task_source(runtime, conversation)?;
        if !self
            .background_observations
            .claude
            .contains_key(conversation)
            && self.background_observations.claude.len() >= 12
            && let Some(old) = self
                .background_observations
                .claude
                .iter()
                .min_by_key(|(_, entry)| entry.used_at)
                .map(|(id, _)| id.clone())
        {
            self.background_observations.claude.remove(&old);
        }
        let entry = self
            .background_observations
            .claude
            .entry(conversation.into())
            .or_insert_with(|| ClaudeObservation {
                config: config.clone(),
                native_id: native_id.clone(),
                tasks: Default::default(),
                used_at: std::time::Instant::now(),
            });
        if entry.config != config || entry.native_id != native_id {
            *entry = ClaudeObservation {
                config,
                native_id,
                tasks: Default::default(),
                used_at: std::time::Instant::now(),
            };
        }
        entry.used_at = std::time::Instant::now();
        let _ = entry.tasks.refresh(&entry.config, &entry.native_id);
        Some(entry)
    }
    fn is_claude_background_runtime(&self, runtime: &str) -> bool {
        self.resolve_runtime_address(runtime)
            .configured_instance()
            .is_ok_and(|runtime| runtime.type_id == RuntimeKind::ClaudeCode)
    }

    fn externally_managed_background_tasks() -> BackgroundTaskList {
        BackgroundTaskList {
            managed_elsewhere: true,
            ..BackgroundTaskList::default()
        }
    }

    fn read_background_observation(
        live: &dyn LiveConversation,
    ) -> Result<BackgroundTaskList, RuntimeError> {
        live.background_tasks()
            .map(|result| result.into_parts().0)
            .map_err(|error| RuntimeError::context("读取后台任务", error))
    }
    fn background_runtime_matches(session: &session::Session, runtime: &str) -> bool {
        session.projected().is_some_and(|snapshot| {
            snapshot.conversation.runtime_id == runtime || snapshot.context_runtime_id == runtime
        })
    }
    fn observed_session<'a>(
        focused: &'a mut session::Session,
        parked: &'a mut [session::Session],
        runtime: &str,
        conversation: &str,
    ) -> Result<Option<&'a mut session::Session>, RuntimeError> {
        let session = std::iter::once(focused)
            .chain(parked)
            .find(|session| session.conversation_id() == Some(conversation));
        if session
            .as_ref()
            .is_some_and(|session| !Self::background_runtime_matches(session, runtime))
        {
            return Err(RuntimeError::invalid("后台任务来源运行时不匹配"));
        }
        Ok(session)
    }
    pub(crate) fn read_background_task_output(
        &mut self,
        runtime: &str,
        conversation: &str,
        task: &str,
        request: Option<&str>,
    ) -> Result<BackgroundTaskOutput, RuntimeError> {
        let runtime = self.conversation_operation_runtime_id(runtime, conversation)?;
        let historical = if request.is_none() && self.is_claude_background_runtime(&runtime) {
            self.refresh_claude_task_history(&runtime, conversation)
                .and_then(|source| source.tasks.output(&source.config, &source.native_id, task))
        } else {
            None
        };
        if let Some(output) = &historical
            && output.status == BackgroundTaskOutputStatus::Ready
        {
            return Ok(output.clone());
        }
        let result =
            Self::observed_session(&mut self.session, &mut self.parked, &runtime, conversation)?
                .and_then(|session| session.active_state.live_mut())
                .map(|live| {
                    live.read_background_task_output(task, request)
                        .map(|result| result.into_parts().0)
                        .map_err(|error| RuntimeError::context("读取后台任务输出", error))
                });
        let result = match (result, historical) {
            (Some(Ok(output)), _) | (_, Some(output)) => Ok(output),
            (Some(Err(error)), None) => Err(error),
            (None, None) => Err(RuntimeError::invalid("此历史任务没有可用的输出读取连接")),
        };
        if result.as_ref().is_ok_and(|output| {
            output.status == velune_conversation::BackgroundTaskOutputStatus::Checking
        }) {
            self.signal_owner(OwnerEvent::Sessions);
        }
        result
    }
    pub(crate) fn stop_background_task(
        &mut self,
        runtime: &str,
        conversation: &str,
        task: &str,
    ) -> Result<BackgroundTaskList, RuntimeError> {
        let runtime = self.conversation_operation_runtime_id(runtime, conversation)?;
        let live =
            Self::observed_session(&mut self.session, &mut self.parked, &runtime, conversation)?
                .and_then(|session| session.active_state.live_mut())
                .ok_or_else(|| RuntimeError::invalid("此历史任务不能独立停止"))?;
        live.stop_background_task(task)
            .map_err(|error| RuntimeError::context("停止后台任务", error))?;
        self.publish_background_observations();
        self.background_tasks(&runtime, conversation, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn background_tasks_observations_do_not_focus_prepare_or_scan_cold_history() {
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).unwrap();
        let root = std::env::temp_dir().join(format!(
            "velune-background-owner-{:x}",
            u64::from_le_bytes(nonce)
        ));
        std::fs::create_dir(&root).unwrap();
        let mut app = crate::Application::open(crate::Options {
            home_directory: root.clone(),
            resources_directory: root.clone(),
        })
        .unwrap();
        fn history(id: &str) -> session::Session {
            let snapshot: crate::conversation::ConversationSnapshot = serde_json::from_value(serde_json::json!({
                "revision":1,"conversation":{"id":id,"title":{"source":"untitled"},"runtimeId":"synthetic"},
                "contextRuntimeId":"synthetic","resourceId":null,"modelRecordKey":null,"runState":"idle",
                "messages":[{"id":"launch","role":"tool","completed":true,"blocks":[{"kind":"tool","toolID":"receipt","title":"bg_delegate","state":"completed","output":"x".repeat(2*1024*1024)}]}],
                "transcriptTurns":[],"transcriptItems":[],"transcriptOutline":[],"transcriptMessageIdentities":[],
                "actions":{"canSend":true,"canCancel":false,"canSwitch":true}
            })).unwrap();
            let mut session = session::Session::default();
            session.set_history(snapshot);
            session
        }
        app.runtime.session = history("focused");
        app.runtime.parked.push(history("parked"));
        let key = app.runtime.session.key;
        let view = crate::ClientViewId("background-test".into());
        for _ in 0..8 {
            let response = app
                .execute_command(
                    crate::Command::ReadBackgroundTasks {
                        runtime_id: "synthetic".into(),
                        conversation_id: "parked".into(),
                        manual: true,
                    },
                    false,
                    &view,
                )
                .unwrap();
            let crate::Response::ReadBackgroundTasks(list) = response else {
                panic!("expected task list")
            };
            assert!(
                !list.live && list.tasks.is_empty() && list.issue.is_none(),
                "cold launch receipts must not be parsed on owner or treated as live tasks"
            );
            assert!(app.runtime.session.key == key);
        }
        assert!(
            app.execute_command(
                crate::Command::StopBackgroundTask {
                    runtime_id: "synthetic".into(),
                    conversation_id: "parked".into(),
                    task_id: "receipt".into()
                },
                false,
                &view
            )
            .is_err()
        );
        assert!(
            app.runtime.session.key == key,
            "task control must not change focus"
        );
        assert!(
            app.runtime.parked[0].active_state.live().is_none(),
            "observing history never prepares a runtime"
        );
        app.close().unwrap();
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }
}
