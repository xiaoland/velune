use super::*;
use crate::conversation::{ConversationSnapshot, InputAccess};
use velune_agent_runtime::control::{Probe, Target};

mod external_queue;
mod observations;
mod takeover;
pub(super) use observations::ControlObservations;

impl CoreRuntime {
    pub(super) fn control_target(&self) -> Result<Option<Target>, RuntimeError> {
        if self.session.side.is_some() || self.session.unsubmitted_draft.is_some() {
            return Ok(None);
        }
        let Some(view) = self.session.projected() else {
            return Ok(None);
        };
        self.read_control_target(view, self.session.logical_projection.as_ref())
    }
    pub(super) fn read_control_target(
        &self,
        view: &ConversationSnapshot,
        projection: Option<&continuation::LogicalProjection>,
    ) -> Result<Option<Target>, RuntimeError> {
        let (runtime_id, id) = projection
            .and_then(|p| p.link.segments.last())
            .map(|s| {
                (
                    s.runtime_instance_id.as_str(),
                    s.native_conversation_id.as_str(),
                )
            })
            .unwrap_or((&view.context_runtime_id, &view.conversation.id));
        self.read_address_control_target(runtime_id, id)
    }

    pub(super) fn read_address_control_target(
        &self,
        runtime_id: &str,
        id: &str,
    ) -> Result<Option<Target>, RuntimeError> {
        let saved = self
            .session
            .execution()
            .filter(|configuration| configuration.runtime.id == runtime_id);
        let runtime = saved.map_or_else(
            || {
                self.resolve_runtime_address(runtime_id)
                    .configured_instance()
            },
            |saved| Ok(&saved.runtime),
        )?;
        if !velune_agent_runtime::control::reports_control(runtime.type_id) {
            return Ok(None);
        }
        let captured = saved.and_then(|saved| saved.captured.as_ref());
        let configured;
        let execution = match captured {
            Some(captured) => &captured.execution,
            None => {
                configured = self.resolve_runtime_execution(runtime)?;
                &configured
            }
        };
        let (target, os_home) = self.runtime_location_from(runtime, execution)?;
        let agent_dir = Self::native_agent_directory_from(
            runtime,
            &target,
            &execution.home,
            os_home.as_deref(),
        )?
        .ok_or_else(|| RuntimeError::invalid("此运行时没有原生配置目录"))?;
        let probe = match runtime.type_id {
            RuntimeKind::Codex166 => Probe::CodexQueue,
            RuntimeKind::DeepSeek => {
                let node_binary = match captured {
                    Some(captured) => captured.control_node.clone(),
                    None => {
                        setting_path_optional(self.checked_runtime(runtime)?.as_ref(), "nodeBinary")
                    }
                }
                .unwrap_or_default();
                let resources = if target.is_local() {
                    self.options.resources_directory.clone()
                } else {
                    self.resolve_effective_remote_resources(
                        &target,
                        execution.remote_resources_directory.as_deref(),
                    )?
                };
                Probe::DeepSeek {
                    node_binary,
                    resources,
                }
            }
            _ => unreachable!("control support was checked"),
        };
        let native_id = id
            .strip_prefix(&format!("{runtime_id}:"))
            .unwrap_or(id)
            .to_owned();
        Ok(Some(Target {
            execution: target,
            os_home,
            agent_dir,
            native_id,
            probe,
        }))
    }
    pub(super) fn observed_input_access(&mut self) -> InputAccess {
        let Some(view) = self.session.projected() else {
            return InputAccess::Editable;
        };
        let runtime = view.context_runtime_id.clone();
        let id = view.conversation.id.clone();
        self.observe_control_target(&runtime, &id, self.control_target())
    }
    pub(super) fn observe_control_target(
        &mut self,
        runtime: &str,
        id: &str,
        target: Result<Option<Target>, RuntimeError>,
    ) -> InputAccess {
        let target = match target {
            Ok(None) => return InputAccess::Editable,
            Err(_) => return InputAccess::ControlUnavailable,
            Ok(Some(target)) => target,
        };
        // A lock held by a writer that we are reconnecting to or closing is
        // not evidence of an external controller. Suspend probes until the
        // owner's operation settles, including parked sessions.
        let transition = self.control_connection_transition(runtime, id);
        match transition {
            Ok(false) => {}
            result => {
                self.control_observations.suspend(&target);
                return if result.is_ok() {
                    InputAccess::CheckingControl
                } else {
                    InputAccess::ControlUnavailable
                };
            }
        }
        let sessions = std::iter::once(&self.session).chain(&self.parked);
        for session in sessions {
            match &session.active_state {
                ActiveState::Native(native) if native.owns_control(&target) => {
                    self.control_observations.suspend(&target);
                    return InputAccess::Editable;
                }
                ActiveState::Pending(pending) if pending.owns_control(&target) => {
                    self.control_observations.suspend(&target);
                    return InputAccess::Editable;
                }
                ActiveState::Pending(_) if session.presents(id) => {
                    self.control_observations.suspend(&target);
                    return InputAccess::CheckingControl;
                }
                _ => {}
            }
        }
        self.control_observations
            .access(self.control_observation_target(runtime, id, target))
    }

    pub(super) fn control_observation_target(
        &self,
        runtime: &str,
        id: &str,
        mut target: Target,
    ) -> Target {
        if matches!(target.probe, Probe::CodexQueue)
            && !self
                .conversation_read_address(runtime, id)
                .is_ok_and(|address| {
                    self.observed_conversations
                        .contains(&(address.context_runtime_id, address.logical_id))
                })
        {
            target.probe = Probe::Codex;
        }
        target
    }

    pub(in crate::local) fn refresh_observed_control_targets(&mut self) {
        let targets: Vec<_> = self
            .observed_conversations
            .iter()
            .filter_map(|(runtime, id)| {
                let address = self.conversation_read_address(runtime, id).ok()?;
                let target = self
                    .read_address_control_target(&address.context_runtime_id, &address.native_id)
                    .ok()??;
                matches!(target.probe, Probe::CodexQueue).then_some((
                    runtime.clone(),
                    id.clone(),
                    target,
                ))
            })
            .collect();
        self.control_observations.retain_detail_targets(
            &targets
                .iter()
                .map(|(_, _, target)| target.clone())
                .collect(),
        );
        for (runtime, id, target) in targets {
            self.observe_control_target(&runtime, &id, Ok(Some(target)));
        }
    }

    pub(crate) fn take_observed_control_history_changes(&self) -> Vec<(String, String)> {
        let changed = self.control_observations.take_history_changes();
        if changed.is_empty() {
            return Vec::new();
        }
        self.observed_conversations
            .iter()
            .filter(|(runtime, id)| {
                self.conversation_read_address(runtime, id)
                    .ok()
                    .and_then(|address| {
                        self.read_address_control_target(
                            &address.context_runtime_id,
                            &address.native_id,
                        )
                        .ok()
                        .flatten()
                    })
                    .is_some_and(|target| changed.contains(&target))
            })
            .cloned()
            .collect()
    }

    pub(crate) fn observed_control_source_changed(&self, runtime: &str, id: &str) {
        if let Ok(Some(target)) = self.read_address_control_target(runtime, id) {
            self.control_observations.source_changed(&target);
        }
    }

    fn control_connection_transition(&self, runtime: &str, id: &str) -> Result<bool, RuntimeError> {
        if self.conversation_reaping(runtime, id)? {
            return Ok(true);
        }
        self.detached_turn_connection_pending(id)
    }

    // A user intent can be accepted while our writer is changing hands. The
    // owner retains the command until it can execute against a settled session.
    pub(super) fn control_transition_pending(&self, runtime: &str, id: &str) -> bool {
        self.control_connection_transition(runtime, id)
            .is_ok_and(|pending| pending)
            || std::iter::once(&self.session)
                .chain(&self.parked)
                .any(|session| {
                    session.presents(id)
                        && matches!(session.active_state, ActiveState::Pending(_))
                        && session.projected().is_some_and(|view| {
                            self.read_control_target(view, session.logical_projection.as_ref())
                                .is_ok_and(|target| target.is_some())
                        })
                })
    }

    pub(super) fn apply_input_access(&mut self, snapshot: &mut ConversationSnapshot) {
        let access = self.observed_input_access();
        Self::decorate_input_access(
            snapshot,
            access,
            matches!(self.session.active_state, ActiveState::History(_)),
        );
        if matches!(
            snapshot.actions.input_access,
            InputAccess::ExternalQueue | InputAccess::ExternalController
        ) && let Ok(Some(target)) = self.control_target()
        {
            let target = self.control_observation_target(
                &snapshot.context_runtime_id,
                &snapshot.conversation.id,
                target,
            );
            snapshot.follow_up.external_controller =
                self.control_observations.external_controller(&target);
            if let Some((_, queue)) = self.control_observations.external_queue(&target) {
                snapshot.follow_up.queue = queue;
            }
        }
    }
    pub(super) fn decorate_input_access(
        snapshot: &mut ConversationSnapshot,
        access: InputAccess,
        history: bool,
    ) {
        snapshot.actions.input_access = Self::resolved_input_access(
            &snapshot.conversation,
            &snapshot.run_state,
            snapshot.actions.can_send,
            access,
            history,
        );
    }

    pub(super) fn resolved_input_access(
        conversation: &ConversationSummary,
        run_state: &RunState,
        native_can_send: bool,
        access: InputAccess,
        history: bool,
    ) -> InputAccess {
        if conversation.parent_conversation_id.is_some() {
            return InputAccess::ReadOnly;
        }
        // An observation is evidence for exclusion only when it confirms a
        // restriction. Unknown control stays unknown for handoff verification;
        // input remains available and native acquisition enforces ownership.
        let access = match access {
            InputAccess::CheckingControl | InputAccess::ControlUnavailable => InputAccess::Editable,
            access => access,
        };
        if access != InputAccess::Editable {
            return access;
        }
        if *run_state == RunState::Elsewhere {
            return InputAccess::ExternalExecution;
        }
        if history && !native_can_send {
            return InputAccess::ReadOnly;
        }
        access
    }
    pub(super) fn control_held_elsewhere(&mut self) {
        if let Ok(Some(target)) = self.control_target()
            && let Some(view) = self.session.projected()
        {
            let target = self.control_observation_target(
                &view.context_runtime_id,
                &view.conversation.id,
                target,
            );
            self.control_observations.held_elsewhere(target);
        }
    }
    pub(super) fn require_input_access(&mut self) -> Result<(), RuntimeError> {
        let Some(snapshot) = self.submission_context() else {
            return Ok(());
        };
        self.check_head_handoff(&snapshot)?;
        Self::check_input_access(snapshot.input_access)
    }
    pub(super) fn check_input_access(access: InputAccess) -> Result<(), RuntimeError> {
        Self::input_access_reason(access)
            .map_or(Ok(()), |message| Err(RuntimeError::invalid(message)))
    }
    pub(super) fn input_access_reason(access: InputAccess) -> Option<&'static str> {
        Some(match access {
            InputAccess::Editable => return None,
            InputAccess::CheckingControl => "正在检查会话控制权，请稍候",
            InputAccess::ExternalQueue => "此会话由其他客户端执行，当前操作需要 Velune 控制权",
            InputAccess::ExternalController => {
                "另一个客户端正在控制此会话；草稿已保留，释放后可继续"
            }
            InputAccess::ControlUnavailable => "暂时无法确认会话控制权，请检查运行时连接",
            InputAccess::ExternalExecution => "此会话正在其他客户端执行，请等待执行结束",
            InputAccess::ReadOnly => "此会话当前只可阅读",
        })
    }
}
