use super::*;
use crate::ModelSelection;
use crate::conversation::{ControlHandoff, ConversationSnapshot, InputAccess};
use serde::{Deserialize, Serialize};
use velune_agent_runtime::execution::ExecutionTarget;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Identity {
    location: Location,
    kind: RuntimeKind,
    source: PathBuf,
    native_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
enum Location {
    Local,
    Ssh {
        destination: String,
        port: Option<u16>,
    },
    CloudflareSandbox {
        key: String,
    },
    ClaudeCage {
        key: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Hold {
    identity: Identity,
    phase: Phase,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Requested,
    HandleClosed,
    Released,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Disk {
    schema_version: u32,
    holds: Vec<Hold>,
}

pub(super) struct Handoffs {
    path: PathBuf,
    holds: Result<Vec<Hold>, String>,
}

impl Handoffs {
    pub(super) fn open(home: &Path) -> Self {
        let path = home.join("conversation-handoffs.json");
        let holds = Self::load(&path).map_err(|error| {
            tracing::warn!(target: "velune_application", event = "conversation_handoffs_unavailable", detail = %error);
            error.to_string()
        });
        Self { path, holds }
    }

    fn load(path: &Path) -> Result<Vec<Hold>, RuntimeError> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let disk: Disk = serde_json::from_slice(&bytes)?;
        if disk.schema_version != 1 {
            return Err(RuntimeError::invalid(
                "会话交接记录格式不受支持，原文件已保留",
            ));
        }
        for (index, hold) in disk.holds.iter().enumerate() {
            if hold.identity.native_id.is_empty()
                || hold.identity.source.as_os_str().is_empty()
                || disk.holds[..index]
                    .iter()
                    .any(|prior| prior.identity == hold.identity)
            {
                return Err(RuntimeError::invalid(
                    "会话交接记录的身份无效，原文件已保留",
                ));
            }
        }
        Ok(disk.holds)
    }

    fn get(&self, identity: &Identity) -> Option<Phase> {
        self.holds
            .as_ref()
            .ok()?
            .iter()
            .find(|hold| hold.identity == *identity)
            .map(|hold| hold.phase)
    }

    fn set(&mut self, identity: &Identity, phase: Option<Phase>) -> Result<(), RuntimeError> {
        let old = self.holds.as_ref().map_err(|detail| {
            RuntimeError::invalid_message(format!("无法读取会话交接记录：{detail}"))
        })?;
        if self.get(identity) == phase {
            return Ok(());
        }
        let mut holds = old.clone();
        holds.retain(|hold| hold.identity != *identity);
        if let Some(phase) = phase {
            holds.push(Hold {
                identity: identity.clone(),
                phase,
            });
        }
        let disk = Disk {
            schema_version: 1,
            holds,
        };
        crate::repository::commit(&self.path, &serde_json::to_vec_pretty(&disk)?)?;
        self.holds = Ok(disk.holds);
        Ok(())
    }
}

impl CoreRuntime {
    fn handoff_identity(
        &self,
        runtime: &RuntimeInstance,
        conversation_id: &str,
    ) -> Result<Identity, RuntimeError> {
        let resolved = self.resolve_runtime_execution(runtime)?;
        self.handoff_identity_from(runtime, conversation_id, &resolved)
    }

    fn handoff_identity_from(
        &self,
        runtime: &RuntimeInstance,
        conversation_id: &str,
        resolved: &runtime_execution::ResolvedExecution,
    ) -> Result<Identity, RuntimeError> {
        let (execution, os_home) = self.runtime_location_from(runtime, resolved)?;
        let local = execution.is_local();
        let location = match &execution {
            ExecutionTarget::Local => Location::Local,
            ExecutionTarget::Ssh(ssh) => Location::Ssh {
                destination: ssh.destination.clone(),
                port: ssh.port,
            },
            ExecutionTarget::CloudflareSandbox(_) => Location::CloudflareSandbox {
                key: execution.target_identity_key(),
            },
            ExecutionTarget::ClaudeCage(_) | ExecutionTarget::ClaudeCageLocal(_) => {
                Location::ClaudeCage {
                    key: execution.target_identity_key(),
                }
            }
        };
        let mut native_id = conversation_id
            .strip_prefix(&format!("{}:", runtime.id))
            .unwrap_or(conversation_id)
            .to_owned();
        let source = if runtime.type_id == RuntimeKind::Pi
            && execution.validate_path(Path::new(&native_id)).is_ok()
        {
            if local && let Ok(path) = std::fs::canonicalize(&native_id) {
                native_id = path.to_string_lossy().into_owned();
            }
            PathBuf::from(&native_id)
        } else {
            let session_root = if runtime.type_id == RuntimeKind::Pi {
                setting_path_optional(runtime, "sessionDir")
            } else {
                None
            };
            let path = match session_root {
                Some(path) => path,
                None => Self::native_agent_directory_from(
                    runtime,
                    &execution,
                    &resolved.home,
                    os_home.as_deref(),
                )?
                .unwrap_or_else(|| PathBuf::from(&runtime.id)),
            };
            if local {
                std::fs::canonicalize(&path).unwrap_or(path)
            } else {
                path
            }
        };
        Ok(Identity {
            location,
            kind: runtime.type_id,
            source,
            native_id,
        })
    }

    fn handoff_identity_for_snapshot(
        &self,
        snapshot: &ConversationSnapshot,
        session: &session::Session,
    ) -> Result<Identity, RuntimeError> {
        self.handoff_identity_for_address(
            &snapshot.context_runtime_id,
            &snapshot.conversation.id,
            session,
        )
    }

    fn handoff_identity_for_address(
        &self,
        runtime_id: &str,
        id: &str,
        session: &session::Session,
    ) -> Result<Identity, RuntimeError> {
        let (runtime_id, native_id) = self.linked_handoff_source(id).unwrap_or((runtime_id, id));
        if let Some(execution) = session
            .execution()
            .filter(|configuration| configuration.runtime.id == runtime_id)
        {
            if let Some(captured) = &execution.captured {
                return self.handoff_identity_from(
                    &execution.runtime,
                    native_id,
                    &captured.execution,
                );
            }
            return self.handoff_identity(&execution.runtime, native_id);
        }
        self.handoff_identity(
            self.resolve_runtime_address(runtime_id)
                .configured_instance()?,
            native_id,
        )
    }

    fn linked_handoff_source(&self, id: &str) -> Option<(&str, &str)> {
        let segment = self
            .conversation_links
            .iter()
            .find(|link| link.id == id)?
            .segments
            .last()?;
        Some((
            &segment.runtime_instance_id,
            &segment.native_conversation_id,
        ))
    }

    fn is_cohub_handoff_runtime(&self, runtime_id: &str) -> bool {
        self.resolve_runtime_address(runtime_id)
            .configured_instance()
            .is_ok_and(|runtime| runtime.type_id == RuntimeKind::Cohub)
    }

    fn is_cohub_handoff(&self, snapshot: &ConversationSnapshot) -> bool {
        self.address_is_cohub(&snapshot.conversation.id, &snapshot.context_runtime_id)
    }

    fn address_is_cohub(&self, id: &str, context_runtime_id: &str) -> bool {
        let runtime_id = self
            .linked_handoff_source(id)
            .map_or(context_runtime_id, |(runtime, _)| runtime);
        self.is_cohub_handoff_runtime(runtime_id)
    }

    fn can_release_conversation(&self, identity: &Identity) -> bool {
        if self.handoffs.holds.is_err()
            || !self.session.can_reopen_execution()
            || self.session.gateway().is_some()
            || matches!(
                self.session.model_selection,
                Some(Some(ModelSelection::Managed { .. }))
            )
        {
            return false;
        }
        let supported = match &self.session.active_state {
            ActiveState::Native(native) => self
                .control_target()
                .is_ok_and(|target| native.can_handoff_control(target.as_ref())),
            ActiveState::Pi(_) | ActiveState::Acp(_) => true,
            ActiveState::Empty
            | ActiveState::History(_)
            | ActiveState::Pending(_)
            | ActiveState::Cohub(_) => false,
        };
        supported && !self.other_handle_owns(identity)
    }

    fn other_handle_owns(&self, identity: &Identity) -> bool {
        self.parked.iter().any(|session| {
            session.active_state.live().is_some()
                && session.projected().is_some_and(|snapshot| {
                    self.handoff_identity_for_snapshot(snapshot, session)
                        .is_ok_and(|other| other == *identity)
                })
        })
    }

    pub(super) fn conversation_handoff(
        &self,
        snapshot: &ConversationSnapshot,
    ) -> Option<ControlHandoff> {
        self.handoff_for_address(&snapshot.conversation, &snapshot.context_runtime_id)
    }

    pub(super) fn handoff_for_address(
        &self,
        conversation: &ConversationSummary,
        context_runtime_id: &str,
    ) -> Option<ControlHandoff> {
        if self.address_is_cohub(&conversation.id, context_runtime_id)
            || conversation.parent_conversation_id.is_some()
            || self.session.side.is_some()
            || self.session.unsubmitted_draft.is_some()
        {
            return None;
        }
        let holds = self.handoffs.holds.as_ref().ok()?;
        let live = self.session.active_state.live().is_some();
        if holds.is_empty() && !live {
            return None;
        }
        let identity = self
            .handoff_identity_for_address(context_runtime_id, &conversation.id, &self.session)
            .ok()?;
        match self.handoffs.get(&identity) {
            Some(Phase::Requested | Phase::HandleClosed) => Some(ControlHandoff::Releasing),
            Some(Phase::Released) => Some(ControlHandoff::Released),
            None if live && self.can_release_conversation(&identity) => {
                Some(ControlHandoff::CanRelease)
            }
            None => None,
        }
    }

    pub(super) fn check_handoff_input(
        &self,
        snapshot: &ConversationSnapshot,
    ) -> Result<(), RuntimeError> {
        self.check_handoff_address(
            &snapshot.conversation.id,
            &snapshot.context_runtime_id,
            snapshot.follow_up.control_handoff,
        )
    }

    pub(super) fn check_head_handoff(&self, head: &ConversationHead) -> Result<(), RuntimeError> {
        self.check_handoff_address(
            &head.conversation.id,
            &head.context_runtime_id,
            head.control_handoff,
        )
    }

    fn check_handoff_address(
        &self,
        id: &str,
        context_runtime_id: &str,
        handoff: Option<ControlHandoff>,
    ) -> Result<(), RuntimeError> {
        if self.address_is_cohub(id, context_runtime_id) {
            return Ok(());
        }
        if self.handoffs.holds.is_err() {
            return Err(RuntimeError::invalid("会话交接记录不可用，暂不能提交输入"));
        }
        if matches!(
            handoff,
            Some(ControlHandoff::Releasing | ControlHandoff::Released)
        ) {
            return Err(RuntimeError::invalid(
                "会话已申请交还，请先恢复 Velune 控制",
            ));
        }
        Ok(())
    }

    pub(super) fn current_handoff_blocks_dispatch(&self) -> bool {
        if self
            .session
            .projected()
            .is_some_and(|snapshot| self.is_cohub_handoff(snapshot))
        {
            return false;
        }
        self.handoffs.holds.is_err() || self.current_handoff_phase().is_some()
    }

    fn current_handoff_phase(&self) -> Option<Phase> {
        let holds = self.handoffs.holds.as_ref().ok()?;
        if holds.is_empty() {
            return None;
        }
        let snapshot = self.session.projected()?;
        if self.is_cohub_handoff(snapshot) {
            return None;
        }
        let identity = self
            .handoff_identity_for_snapshot(snapshot, &self.session)
            .ok()?;
        self.handoffs.get(&identity)
    }

    pub(super) fn scheduled_handoff_blocks_dispatch(&self, id: &str) -> bool {
        if self.handoffs.holds.as_ref().is_ok_and(Vec::is_empty) {
            return false;
        }
        let source = self.linked_handoff_source(id).or_else(|| {
            self.runtime_instances
                .iter()
                .filter(|runtime| {
                    id.strip_prefix(&runtime.id)
                        .is_some_and(|rest| rest.starts_with(':'))
                })
                .max_by_key(|runtime| runtime.id.len())
                .map(|runtime| (runtime.id.as_str(), id))
        });
        if source.is_some_and(|(runtime_id, _)| self.is_cohub_handoff_runtime(runtime_id)) {
            return false;
        }
        if self.handoffs.holds.is_err() {
            return true;
        }
        source.is_some_and(|(runtime_id, native_id)| {
            self.resolve_runtime_address(runtime_id)
                .configured_instance()
                .and_then(|runtime| self.handoff_identity(runtime, native_id))
                .is_ok_and(|identity| self.handoffs.get(&identity).is_some())
        })
    }

    #[cfg(test)]
    pub(super) fn fixture_released_handoff(&mut self) {
        let snapshot = self.current_snapshot().unwrap();
        let identity = self
            .handoff_identity_for_snapshot(&snapshot, &self.session)
            .unwrap();
        self.handoffs.set(&identity, Some(Phase::Released)).unwrap();
    }

    pub(crate) fn set_conversation_handoff(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        release: bool,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        self.focus_conversation(conversation_id);
        let snapshot = self
            .queried_snapshot(runtime_id, conversation_id)?
            .ok_or_else(|| RuntimeError::invalid("要交接的会话已变化，请刷新后重试"))?;
        if self.is_cohub_handoff(&snapshot) {
            return Err(RuntimeError::invalid(
                "Cohub 云端会话支持多端同时使用，无需交还控制权",
            ));
        }
        if snapshot.conversation.parent_conversation_id.is_some()
            || self.session.side.is_some()
            || self.session.unsubmitted_draft.is_some()
        {
            return Err(RuntimeError::invalid("此会话不能交还控制权"));
        }
        let identity = self.handoff_identity_for_snapshot(&snapshot, &self.session)?;
        if release {
            if self.handoffs.get(&identity).is_none() {
                if !self.can_release_conversation(&identity) {
                    return Err(RuntimeError::invalid("此运行时当前没有可交还的原生会话"));
                }
                self.handoffs.set(&identity, Some(Phase::Requested))?;
            }
            self.advance_conversation_handoff()?;
        } else {
            self.handoffs.set(&identity, None)?;
            if let Ok(Some(target)) = self.control_target() {
                self.control_observations.invalidate(&target);
            }
        }
        self.snapshot_result()
    }

    pub(super) fn advance_conversation_handoff(&mut self) -> Result<(), RuntimeError> {
        let Ok(holds) = &self.handoffs.holds else {
            return Ok(());
        };
        if !holds.iter().any(|hold| hold.phase != Phase::Released) || self.session.executing() {
            return Ok(());
        }
        let Some(snapshot) = self.session.projected() else {
            return Ok(());
        };
        if self.is_cohub_handoff(snapshot)
            || snapshot
                .pending_interactions
                .iter()
                .any(|interaction| interaction.blocks_turn())
            || self.session.compacting
        {
            return Ok(());
        }
        let identity = self.handoff_identity_for_snapshot(snapshot, &self.session)?;
        let Some(phase @ (Phase::Requested | Phase::HandleClosed)) = self.handoffs.get(&identity)
        else {
            return Ok(());
        };
        if self.other_handle_owns(&identity) {
            return Ok(());
        }
        let runtime = snapshot.context_runtime_id.clone();
        let id = snapshot.conversation.id.clone();
        let target = self.control_target()?;
        let had_handle = self.session.active_state.live().is_some();
        if had_handle {
            self.invalidate_execution()?;
            if let Ok(Some(target)) = self.control_target() {
                self.control_observations.invalidate(&target);
            }
            self.handoffs.set(&identity, Some(Phase::HandleClosed))?;
        }
        let released = match target {
            Some(target) => match self.observe_control_target(&runtime, &id, Ok(Some(target))) {
                InputAccess::Editable => true,
                InputAccess::ExternalController | InputAccess::ExternalQueue => {
                    had_handle || phase == Phase::HandleClosed
                }
                _ => false,
            },
            None => had_handle || phase == Phase::HandleClosed,
        };
        if released {
            self.handoffs.set(&identity, Some(Phase::Released))?;
            if let Ok(Some(target)) = self.control_target() {
                self.control_observations.invalidate(&target);
            }
        }
        Ok(())
    }
}
