use super::*;
use crate::conversation::ConversationSnapshot;

impl CoreRuntime {
    pub(crate) fn cancel_observed_turn(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        turn_id: &str,
    ) -> Result<SnapshotResult, RuntimeError> {
        let scoped = turn_id.starts_with("observed:");
        let current = self.current_snapshot().filter(|snapshot| {
            (snapshot.conversation.runtime_id == runtime_id
                || snapshot.context_runtime_id == runtime_id)
                && snapshot.conversation.id == conversation_id
                && snapshot.actions.can_cancel
                && if scoped {
                    snapshot.stop_target().as_deref() == Some(turn_id)
                } else {
                    snapshot
                        .transcript_turns
                        .iter()
                        .rfind(|turn| turn.is_running)
                        .is_some_and(|turn| turn.id == turn_id)
                }
        });
        let current = current.ok_or_else(Self::stale_stop_target)?;
        self.cancel_with_scope(&current.context_runtime_id, scoped.then_some(&current))
    }

    pub(crate) fn cancel(&mut self, runtime_id: &str) -> Result<SnapshotResult, RuntimeError> {
        self.cancel_with_scope(runtime_id, None)
    }

    fn cancel_with_scope(
        &mut self,
        runtime_id: &str,
        observed: Option<&ConversationSnapshot>,
    ) -> Result<SnapshotResult, RuntimeError> {
        let scoped = observed.is_some();
        if matches!(&self.session.active_state, ActiveState::Pi(pi)
            if pi.snapshot().is_some_and(|snapshot| snapshot.run_state == RunState::Stopping))
        {
            self.ensure_active(runtime_id)?;
            return self.snapshot_result();
        }
        if self.cancel_pi_edit(runtime_id, scoped)? {
            return self.snapshot_result();
        }
        if self.session.pi_cleanup_required {
            return Err(RuntimeError::operation_indeterminate(
                "Pi 正在等待真实进程清理；停止结果未确认",
            ));
        }
        self.ensure_active(runtime_id)?;
        if let ActiveState::Pi(pi) = &self.session.active_state
            && pi.requires_failure_cleanup()
        {
            self.session.pi_cleanup_required = true;
            let _ = self.start_native_cleanup_worker();
            return Err(RuntimeError::operation_indeterminate(
                "Pi 连接已失败；停止未派发，真实进程清理尚未完成",
            ));
        }
        if self.cancel_queued_preparation() {
            return self.snapshot_result();
        }
        if self.is_cohub_context()
            && (self.turn_running() || !self.session.cohub_submissions.is_empty())
        {
            if matches!(self.session.active_state, ActiveState::Pending(_)) {
                return Err(RuntimeError::busy());
            }
            self.cohub_control()?;
            if let Some(snapshot) = observed {
                let target = snapshot
                    .executions
                    .current
                    .as_ref()
                    .filter(|activity| !activity.ended)
                    .and_then(|activity| activity.execution_id.strip_prefix("cohub-turn:"))
                    .ok_or_else(Self::stale_stop_target)?
                    .to_owned();
                self.start_live_operation(LiveOperation::Cancel, move |state| {
                    let ActiveState::Cohub(bridge) = state else {
                        return Err(Self::stale_stop_target());
                    };
                    bridge.cancel_observed_turn(&target).map_err(|error| {
                        if error.code() == "stop_target_changed" {
                            Self::stale_stop_target()
                        } else {
                            RuntimeError::runtime_operation("Cohub 停止轮次", Box::new(error))
                        }
                    })
                })?;
                return self.snapshot_result();
            }
            self.start_live_operation(LiveOperation::Cancel, |state| {
                state
                    .live_mut()
                    .expect("Cohub execution")
                    .cancel()
                    .map_err(|error| RuntimeError::runtime_operation("Cohub 停止轮次", error))
            })?;
            return self.snapshot_result();
        }
        if let Some(view) = self.session.projected()
            && let Some(parent_id) = view.conversation.parent_conversation_id.clone()
        {
            let child_id = view.conversation.id.clone();
            let previous = self.session.key;
            if !self.focus_existing(&parent_id) {
                return Err(RuntimeError::invalid(
                    "此子 Agent 没有本机可用的独立停止接口",
                ));
            }
            let native =
                self.start_native_control(velune_agent_runtime::native::CodexCommand::StopChild {
                    conversation_id: child_id.clone(),
                });
            if !matches!(native, Ok(false)) {
                self.focus_key(previous);
                native?;
                return self.snapshot_result();
            }
            let result = self.start_live_operation(LiveOperation::StopChild, move |state| {
                state
                    .live_mut()
                    .filter(|parent| parent.can_stop_child(&child_id))
                    .ok_or_else(|| RuntimeError::invalid("此子 Agent 没有本机可用的独立停止接口"))?
                    .stop_child(&child_id)
                    .map_err(|error| RuntimeError::runtime_operation("子 Agent 停止", error))
            });
            self.focus_key(previous);
            result?;
            return self.snapshot_result();
        }
        if self.try_start_pi_control(None, scoped)? {
            return self.snapshot_result();
        }
        if self.start_native_control(velune_agent_runtime::native::CodexCommand::Cancel)? {
            return self.snapshot_result();
        }
        if matches!(&self.session.active_state, ActiveState::Native(native) if native.claude_later_pending())
        {
            self.session.send_queue.pause_after_stop();
        }
        self.start_live_operation_with_outcome(LiveOperation::Cancel, Self::cancel_live_turn)?;
        if !matches!(self.session.active_state, ActiveState::Pending(_)) {
            self.sync_projection()?;
        }
        self.snapshot_result()
    }

    pub(in crate::local) fn cancel_live_turn(
        state: &mut ActiveState,
    ) -> execution_workers::OperationOutcome {
        let Some(live) = state.live_mut() else {
            return Err(RuntimeError::invalid("会话执行尚未准备")).into();
        };
        if let Err(error) = live.cancel() {
            return Err(RuntimeError::runtime_operation("message cancel", error)).into();
        }
        let result = if live.can_stop_background() {
            live.stop_background().map_err(|error| {
                RuntimeError::operation_indeterminate(format!(
                    "当前 turn 的停止请求已受理，但后台工作的停止结果未确认：{error}"
                ))
            })
        } else {
            Ok(())
        };
        execution_workers::OperationOutcome::after_cancellation(result)
    }

    pub(crate) fn stop_sub_agents(
        &mut self,
        runtime_id: &str,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.ensure_active(runtime_id)?;
        self.require_input_access()?;
        if !self
            .session
            .active_state
            .live()
            .is_some_and(BackgroundWork::can_stop_background)
        {
            return Err(RuntimeError::invalid("当前没有可停止的后台工作"));
        }
        if self
            .active_instance()
            .is_ok_and(|runtime| runtime.type_id == RuntimeKind::ClaudeCode)
            && let ActiveState::Native(native) = &mut self.session.active_state
        {
            native
                .stop_background()
                .map_err(|error| RuntimeError::runtime_operation("后台工作停止", error.into()))?;
            return self.snapshot_result();
        }
        if self.start_native_control(velune_agent_runtime::native::CodexCommand::StopBackground)? {
            return self.snapshot_result();
        }
        let codex = self
            .active_instance()
            .is_ok_and(|runtime| runtime.type_id == RuntimeKind::Codex166);
        self.start_live_operation(LiveOperation::StopBackground, move |state| {
            if codex && let ActiveState::Native(native) = state {
                let receipts = native.stop_codex_background_compat().map_err(|error| {
                    RuntimeError::runtime_operation("后台工作停止", error.into())
                })?;
                let (children, _retention) = receipts.into_parts();
                return super::super::native_control::control_delivery(
                    &velune_agent_runtime::native::CodexDelivery::Interrupts { children },
                );
            }
            state
                .live_mut()
                .ok_or_else(|| RuntimeError::invalid("会话执行尚未准备"))?
                .stop_background()
                .map_err(|error| RuntimeError::runtime_operation("后台工作停止", error))
        })?;
        if !matches!(self.session.active_state, ActiveState::Pending(_)) {
            self.drain_runtime()?;
        }
        self.snapshot_result()
    }
    pub(in crate::local) fn stale_stop_target() -> RuntimeError {
        crate::Failure::new(
            crate::FailureClass::Stale,
            "指定的轮次已结束或无法停止，请检查当前会话",
        )
        .with_code("stop_target_changed")
        .into()
    }
}
