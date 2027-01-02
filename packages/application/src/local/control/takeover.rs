use super::*;
use crate::conversation::TakeoverMethod;

impl CoreRuntime {
    pub(crate) fn takeover_conversation(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        owner_token: &str,
        method: TakeoverMethod,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        self.focus_conversation(conversation_id);
        if owner_token.is_empty() || !self.addresses_source(runtime_id, conversation_id) {
            return Err(RuntimeError::invalid("会话持有方已变化，请刷新后重试"));
        }
        let snapshot = self
            .owned_native_snapshot()?
            .ok_or_else(|| RuntimeError::invalid("会话不可用"))?;
        if snapshot.conversation.parent_conversation_id.is_some()
            || self.session.side.is_some()
            || self.session.unsubmitted_draft.is_some()
            || self.session.active_state.live().is_some()
            || self.session.has_pending_execution()
            || self.session.compacting
        {
            return Err(RuntimeError::invalid("此会话当前不能接管"));
        }
        let target = self
            .control_target()?
            .ok_or_else(|| RuntimeError::invalid("此运行时不支持接管"))?;
        let access =
            self.observe_control_target(runtime_id, conversation_id, Ok(Some(target.clone())));
        if !matches!(
            access,
            InputAccess::ExternalController | InputAccess::ExternalQueue
        ) {
            return Err(RuntimeError::invalid("另一进程已不再持有此会话"));
        }
        let info = self
            .control_observations
            .external_controller(&target)
            .ok_or_else(|| RuntimeError::invalid("持有方状态已变化，请刷新后重试"))?;
        if info.takeover.owner_token != owner_token {
            return Err(RuntimeError::invalid(
                "持有方或受影响会话已变化，请重新确认",
            ));
        }
        // Recheck attached native writers as well as the cached display state.
        if std::iter::once(&self.session)
            .chain(&self.parked)
            .any(|session| match &session.active_state {
                ActiveState::Native(native) => native.owns_control(&target),
                ActiveState::Pending(pending) => pending.owns_control(&target),
                _ => false,
            })
        {
            return Err(RuntimeError::invalid("Velune 已控制此会话"));
        }
        let release =
            velune_agent_runtime::native::release_external_control(&target, owner_token, method);
        // Refresh even on failure: archive recovery may still be pending and
        // the holder or its loaded threads may have changed.
        self.control_observations.invalidate(&target);
        release.map_err(|error| RuntimeError::invalid_message(error.to_string()))?;
        // Reuse native preparation so a successful response owns the same
        // execution handle used for subsequent turns, including remote targets.
        self.prepare_with_selection(snapshot, None, false)?;
        if !matches!(&self.session.active_state, ActiveState::Native(native) if native.owns_control(&target))
        {
            return Err(RuntimeError::invalid(
                "持有方已释放，但 Velune 未取得控制权",
            ));
        }
        self.set_conversation_handoff(runtime_id, conversation_id, false)
    }
}
