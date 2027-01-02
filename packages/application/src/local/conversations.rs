use super::*;
use crate::local::continuation::LogicalProjection;
use crate::{ComposedTurn, ConfigurationSnapshot, ModelSelection, SnapshotResult};

mod control;
mod management;
mod sending;
mod trajectory;

pub(super) use management::{
    ConversationChange, NativeManagement, deletion_confirmation_error, native_management_error,
    rename_effect, segment_effect,
};
#[cfg(test)]
mod trajectory_tests;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TurnRequest {
    pub submission_id: Option<String>,
    /// An asynchronous question answered by this ordinary message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_id: Option<String>,
    #[serde(default)]
    pub cohub_source: velune_agent_runtime::cohub::CohubPromptSource,
    pub source_runtime_id: String,
    pub conversation_id: String,
    pub runtime_id: String,
    pub selection: Option<ModelSelection>,
    pub turn: ComposedTurn,
}

use super::model_selection::TurnOptions;

pub(super) struct Prompt {
    pub message: Option<super::attachments::PreparedMessage>,
    pub options: TurnOptions,
    pub cohub_source: velune_agent_runtime::cohub::CohubPromptSource,
    pub codex_mode: Option<velune_agent_runtime::native::CodexCollaborationMode>,
    pub submission_id: Option<String>,
}

impl CoreRuntime {
    pub(crate) fn create_conversation_in_temporary_directory(
        &mut self,
        runtime_id: &str,
        selection: Option<ModelSelection>,
    ) -> Result<SnapshotResult, RuntimeError> {
        if self.turn_running() {
            return Err(RuntimeError::invalid("runtime is busy"));
        }
        let (configuration, _) = self
            .resolve_runtime_address(runtime_id)
            .require_available()?
            .into_execution();
        let runtime = configuration.instance();
        if runtime.type_id == RuntimeKind::Cohub {
            return Err(RuntimeError::invalid("Cohub 会话需要 Space"));
        }
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce)
            .map_err(|_| RuntimeError::invalid("无法生成临时工作目录标识"))?;
        let name = format!("{:032x}", u128::from_ne_bytes(nonce));
        let directory = self
            .user_home(runtime)
            .ok_or_else(|| RuntimeError::invalid("无法确定执行机器的用户目录"))?
            .join("Documents/Velune/Temporary")
            .join(name);
        self.prepare_runtime_location(runtime)?
            .0
            .create_dir_all(&directory)
            .map_err(|error| RuntimeError::context("创建临时工作目录失败", error))?;
        self.create_conversation_target(
            runtime_id,
            Some(directory.to_string_lossy().into_owned()),
            None,
            selection,
        )
    }

    pub(crate) fn create_conversation(
        &mut self,
        runtime_id: &str,
        cwd: Option<String>,
        selection: Option<ModelSelection>,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.create_conversation_target(runtime_id, cwd, None, selection)
    }
    pub(crate) fn create_conversation_target(
        &mut self,
        runtime_id: &str,
        cwd: Option<String>,
        project_key: Option<String>,
        selection: Option<ModelSelection>,
    ) -> Result<SnapshotResult, RuntimeError> {
        if self.turn_running() {
            return Err(RuntimeError::invalid("runtime is busy"));
        }
        let (configuration, agent) = self
            .resolve_runtime_address(runtime_id)
            .require_available()?
            .into_execution();
        let runtime = configuration.instance().clone();
        let runtime_id = runtime.id.as_str();
        let library_id = project_key.clone();
        let mut project_key = project_key;
        let mut cwd = cwd;
        if let Some(id) = project_key.take() {
            let revision = self.project_library().revision;
            match self.resolve_project_launch(&id, &runtime.id, revision)? {
                velune_application_api::ProjectLaunchLocation::Directory { path } => {
                    if cwd.is_some() {
                        return Err(RuntimeError::invalid("项目与单个工作目录不能同时选择"));
                    }
                    cwd = Some(path);
                }
                velune_application_api::ProjectLaunchLocation::NativeSpace { space_id } => {
                    project_key = Some(self.cohub_space_key(&runtime, &space_id));
                }
                velune_application_api::ProjectLaunchLocation::MissingLocation => {
                    return Err(RuntimeError::invalid("项目在此执行目标上没有位置"));
                }
            }
        }

        if let Some(agent) = &agent {
            let space =
                self.resolve_cohub_agent_space(&runtime, agent, None, library_id.as_deref())?;
            project_key = Some(self.cohub_space_key(&runtime, &space));
        }
        if self.dispatches_native_creation()
            && matches!(
                runtime.type_id,
                RuntimeKind::Codex166 | RuntimeKind::DeepSeek
            )
            && project_key.is_none()
            && !matches!(&selection, Some(ModelSelection::Managed { .. }))
        {
            return self.initialize_native_conversation(runtime, cwd, selection);
        }
        if self.dispatches_native_creation()
            && runtime.type_id == RuntimeKind::Pi
            && project_key.is_none()
            && !matches!(&selection, Some(ModelSelection::Managed { .. }))
        {
            return self.initialize_pi_conversation(runtime, cwd, selection);
        }
        if self.dispatches_native_creation()
            && runtime.type_id.uses_acp_client()
            && project_key.is_none()
            && !self.runtime_is_local(runtime_id)?
        {
            return self.initialize_remote_acp_conversation(runtime, cwd, selection);
        }
        let project = project_key
            .map(|key| self.creation_project(&runtime, &key))
            .transpose()?;
        let cwd = match &project {
            Some(project) => {
                if cwd.is_some() {
                    return Err(RuntimeError::invalid("项目与单个工作目录不能同时选择"));
                }
                project.roots.first().map(|root| root.path.clone())
            }
            None => (runtime.type_id != RuntimeKind::Cohub)
                .then_some(cwd)
                .flatten(),
        };
        let cwd = if cwd.is_none()
            && matches!(
                runtime.type_id,
                RuntimeKind::Pi | RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::DeepSeek
            ) {
            let directory = self
                .user_home(&runtime)
                .ok_or_else(|| RuntimeError::invalid("无法确定执行机器的用户目录"))?
                .join("Documents/Velune");
            self.prepare_runtime_location(&runtime)?
                .0
                .create_dir_all(&directory)
                .map_err(|error| RuntimeError::context("创建无工作区目录失败", error))?;
            Some(directory)
        } else {
            cwd.map(PathBuf::from)
        };
        if let Some(cwd) = &cwd {
            self.validate_runtime_cwd(&runtime, cwd)?;
        }
        self.validate_model_selection(&runtime, selection.as_ref())?;
        let snapshot = PiProjection::new(ConversationSummary {
            initiator: None,
            native_read_state: None,
            native_activity: None,
            content_version: None,
            can_rename: false,
            can_delete: false,
            id: "new".into(),
            title: velune_conversation::ConversationTitle::Untitled,
            updated_at_unix_ms: None,
            created_at_unix_ms: Some(organization::unix_ms_now()),
            runtime_id: runtime_id.into(),
            cwd: cwd.map(|path| path.to_string_lossy().into_owned()),
            parent_conversation_id: None,
            fork_parent_id: None,
        })
        .snapshot
        .expect("new projection");
        self.prepare_with_project(snapshot, selection.as_ref(), true, project.as_deref())?;
        self.session.logical_projection = None;
        let native = self
            .native_snapshot()
            .expect("created conversation")
            .conversation;
        if runtime.type_id != RuntimeKind::Cohub {
            self.record_active_file_origin(&native.id)?;
        }
        self.session.unsubmitted_draft = Some(UnsubmittedDraft {
            public_id: native.id.clone(),
            original_runtime_id: native.runtime_id.clone(),
            runtime_id: native.runtime_id,
            native_id: native.id,
            creation_token: None,
        });
        self.snapshot_result()
    }
    #[cfg(test)]
    pub(crate) fn open_conversation(
        &mut self,
        runtime_id: &str,
        id: &str,
    ) -> Result<SnapshotResult, RuntimeError> {
        use super::conversation_history::ConversationRead;
        match self.prepare_conversation_refresh(runtime_id, id)? {
            ConversationRead::Ready(result) => Ok(*result),
            ConversationRead::Load(read) => self.finish_conversation_refresh(read.load()),
            ConversationRead::Present | ConversationRead::PageUnavailable => {
                unreachable!("refresh result")
            }
        }
    }

    pub(super) fn present_history(
        &mut self,
        snapshot: impl Into<browsing::HistorySnapshot>,
        projection: Option<LogicalProjection>,
    ) {
        let snapshot = snapshot.into();
        self.session.cohub_details_pending = snapshot.details_pending.then(|| {
            self.session
                .cohub_details_pending
                .unwrap_or_else(std::time::Instant::now)
        });
        self.session.logical_projection = projection;
        self.session.unsubmitted_draft = None;
        self.session.pending_native_fork = None;
        self.session.model_record_key = snapshot.model_record_key.clone();
        self.session.model_selection = snapshot
            .model_record_key
            .clone()
            .map(|model_record_key| Some(crate::ModelSelection::Managed { model_record_key }));
        if self.session.side.is_none()
            && self
                .resolve_runtime_address(&snapshot.conversation.runtime_id)
                .configured_instance()
                .is_ok_and(|runtime| {
                    self.runtime_execution_enabled(runtime) && runtime.type_id == RuntimeKind::Cohub
                })
        {
            self.signal_owner(OwnerEvent::Cohub);
            self.elsewhere.note_cohub_conversation_running(
                &snapshot.conversation.runtime_id,
                &snapshot.conversation.id,
                matches!(snapshot.run_state, RunState::Running | RunState::Stopping),
            );
        }
        self.session.set_history(snapshot);
        self.session.source = None;
    }

    pub(crate) fn read_conversation(
        &mut self,
        runtime_id: &str,
        id: &str,
    ) -> Result<SnapshotResult, RuntimeError> {
        match self.prepare_conversation_read(runtime_id, id)? {
            super::conversation_history::ConversationRead::Ready(snapshot) => Ok(*snapshot),
            super::conversation_history::ConversationRead::Present
            | super::conversation_history::ConversationRead::PageUnavailable => {
                unreachable!("prepare_conversation_read returns Ready or Load")
            }
            super::conversation_history::ConversationRead::Load(request) => {
                self.finish_conversation_read(request.load())
            }
        }
    }

    pub(super) fn ensure_active(&self, requested: &str) -> Result<(), RuntimeError> {
        let active_runtime = self
            .native_snapshot()
            .map(|snapshot| snapshot.conversation.runtime_id)
            .or_else(|| self.session.execution_runtime_id().map(str::to_owned));
        if active_runtime.as_deref() != Some(requested) {
            self.resolve_runtime_address(requested)
                .require_available()?;
            return Err(RuntimeError::invalid(
                "当前会话未连接到所选代理，请重新打开会话后重试",
            ));
        }
        Ok(())
    }

    pub(super) fn sync_projection(&mut self) -> Result<(), RuntimeError> {
        self.drain_runtime()?;
        let runtime_id = self.session.execution_runtime_id().map(str::to_owned);
        let model_record_key = self.session.model_record_key.clone();
        if let ActiveState::Pi(session) = &mut self.session.active_state
            && session
                .sync_history(
                    runtime_id
                        .as_deref()
                        .expect("a Pi session has an active runtime instance"),
                    model_record_key,
                )
                .map_err(|error| {
                    RuntimeError::pi_context("projection_sync", "runtime state", error)
                })?
        {
            self.drain_runtime()?;
        }
        Ok(())
    }
}
