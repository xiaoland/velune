use super::*;

impl CoreRuntime {
    pub(crate) fn compact_conversation(
        &mut self,
        runtime_id: &str,
        selection: Option<crate::ModelSelection>,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        self.ensure_active(runtime_id)?;
        let snapshot = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("请选择会话"))?;
        self.check_handoff_input(&snapshot)?;
        Self::check_input_access(snapshot.actions.input_access)?;
        if !snapshot.follow_up.can_compact {
            return Err(RuntimeError::invalid("当前会话不能压缩上下文"));
        }
        if self.compaction_blocked(&self.session) {
            return Err(RuntimeError::busy());
        }
        let runtime = self
            .resolve_runtime_address(&snapshot.context_runtime_id)
            .configured_instance()?
            .clone();
        self.validate_model_selection(&runtime, selection.as_ref())?;
        if matches!(self.session.active_state, ActiveState::History(_))
            || self.session.model_selection.as_ref() != Some(&selection)
        {
            let native = self.native_snapshot().expect("loaded context");
            self.prepare_with_selection(native, selection.as_ref(), false)?;
        }
        let result = (|| {
            self.begin_turn_observation_with_kind(
                velune_conversation::ExecutionKind::ContextMaintenance,
            );
            if let Some(gateway) = self.session.gateway() {
                gateway
                    .begin_user_turn()
                    .map_err(|error| RuntimeError::context("上下文压缩准备", error))?;
            }
            if matches!(self.session.active_state, ActiveState::Pi(_))
                && matches!(
                    self.session.model_selection,
                    Some(Some(crate::ModelSelection::Managed { .. }))
                )
            {
                self.bind_gateway_model()?;
            }
            match self.session.active_state.live_mut() {
                Some(live) if live.can_compact() => live
                    .compact()
                    .map_err(|error| RuntimeError::context("上下文压缩", error))?,
                _ => return Err(RuntimeError::invalid("此运行时不支持主动压缩上下文")),
            }
            Ok::<_, RuntimeError>(())
        })();
        if result.is_err() {
            self.abort_turn_analytics();
            self.complete_turn_observation(velune_telemetry::Outcome::Failure);
            if self.session.gateway().is_some() && !self.session.executing() {
                self.finish_managed_turn()?;
            }
        }
        result?;
        self.started_turn_observation();
        self.session.compacting = true;
        self.session.cancel_requested = false;
        self.drain_runtime()?;
        self.snapshot_result()
    }
}
