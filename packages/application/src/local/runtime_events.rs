use super::*;

impl CoreRuntime {
    pub(super) fn poll_runtime_events(&mut self) -> Result<(), RuntimeError> {
        fn latest_user_id(snapshot: &crate::conversation::ConversationSnapshot) -> Option<&str> {
            snapshot.messages.iter().rev().find_map(|message| {
                (message.role == crate::conversation::MessageRole::User)
                    .then_some(message.id.as_str())
            })
        }

        let Some(live) = self.session.active_state.live_mut() else {
            return Ok(());
        };
        let wakes = self
            .native_user_messages
            .as_ref()
            .filter(|sender| sender.receiver_count() != 0);
        let previous_user = wakes
            .and_then(|_| live.snapshot())
            .and_then(latest_user_id)
            .map(str::to_owned);
        let (result, releases) = velune_agent_runtime::reaping::collect(|| live.poll());
        let result = result.map_err(|error| RuntimeError::context("运行时事件读取失败", error));

        if let Some(wakes) = wakes
            && let Some(snapshot) = live.snapshot()
            && let Some(user) = latest_user_id(snapshot)
            && previous_user.as_deref() != Some(user)
            && !snapshot
                .message_identity_confirmations
                .iter()
                .any(|confirmation| {
                    Some(confirmation.previous_id.as_str()) == previous_user.as_deref()
                        && confirmation.current_id == user
                })
            && let Some(conversation_id) = self.session.conversation_id()
        {
            let _ = wakes.send(conversation_id.to_owned());
        }
        if !releases.is_empty() {
            self.reap_polled_resources(self.active_close_key(), releases);
        }
        result
    }

    /// A pending worker owns the live connection until it returns its state.
    /// Only then can we poll the runtime, settle a turn and admit another send.
    pub(super) fn drain_runtime(&mut self) -> Result<(), RuntimeError> {
        if self.advance_runtime_cleanup() {
            return Ok(());
        }
        let compacting = self.session.compacting;
        let was_executing = self.session.executing();
        let mut released_observation = None;
        if let ActiveState::Pending(pending) = &self.session.active_state
            && pending
                .initialization_source()
                .is_some_and(|source| !source.is_current(self))
        {
            let (ticket, error) = pending.discard_changed_initialization();
            self.session.active_state = ActiveState::Empty;
            self.session.clear_execution();
            self.session.model_selection = None;
            self.execution_results.insert(ticket, Err(error));
            self.settle_mcp_without_native_terminal();
            return Ok(());
        }
        if let ActiveState::Pending(pending) = &mut self.session.active_state {
            let initializing = pending.initialization_source().is_some();
            let Some((ticket, state, mut outcome)) = pending.complete() else {
                return Ok(());
            };

            released_observation = self.restore_worker_session(initializing, state, &mut outcome);
            let result = self.apply_execution_outcome(ticket, outcome);
            if let Some(result) = result.transpose() {
                self.execution_results.insert(ticket, result);
            }
        }
        if was_executing {
            self.session.last_execution = Some(std::time::Instant::now());
        }
        self.register_session_waker(&self.session.active_state);
        let result = self.poll_runtime_events();
        self.advance_runtime_submissions();
        if matches!(&self.session.active_state, ActiveState::Native(native) if native.claude_yielded_to_external())
        {
            self.invalidate_execution()?;
            self.session.history_requires_reload = true;
            if let Some(id) = self.session.conversation_id().map(str::to_owned) {
                self.observed_source_changed(&id);
            }
            return result;
        }
        if self.session.close_side_chat_requested
            && !matches!(self.session.active_state, ActiveState::Pending(_))
            && !self.session.native_controls.pending()
            && let Some(side) = self.session.side.as_ref().map(|side| side.id.clone())
        {
            return self.close_side_chat(&side);
        }

        if self.schedule_failed_runtime_cleanup(&result) {
            return result;
        }
        self.settle_runtime_turn(compacting, was_executing, released_observation, result)
    }

    fn advance_runtime_cleanup(&mut self) -> bool {
        if self
            .session
            .pi_io_cleanup
            .as_ref()
            .is_some_and(|pending| pending.abandoned_cleanup_complete())
        {
            self.session.pi_io_cleanup = None;
        }
        if (self.session.native_controls.cleanup_required
            && matches!(self.session.active_state, ActiveState::Native(_)))
            || (self.session.pi_cleanup_required
                && matches!(self.session.active_state, ActiveState::Pi(_)))
        {
            if self.session.pi_cleanup_required {
                if let ActiveState::Pi(pi) = &mut self.session.active_state {
                    pi.poll();
                }
                self.observe_restart_shutdown();
                self.advance_pi_control();
                self.advance_pi_submission(false);
                self.advance_queued_submission();
                self.advance_pi_edit();
                if matches!(self.session.active_state, ActiveState::Pi(_)) {
                    let _ = self.start_native_cleanup_worker();
                }
            } else {
                let _ = self.schedule_native_cleanup();
            }
            return true;
        }
        false
    }

    fn restore_worker_session(
        &mut self,
        initializing: bool,
        mut state: ActiveState,
        outcome: &mut execution_workers::OperationOutcome,
    ) -> Option<velune_telemetry::Outcome> {
        let mut released_observation = None;
        if let Some(reaped) = outcome.reaped.take() {
            if matches!(reaped, reaping::CloseOutcome::Unknown(_))
                && let Some(key) = self.active_close_key()
                && let Some(reaper) = &mut self.execution_workers.reaper
            {
                reaper.retain_unknown(key);
            }
            outcome.result = reaped.into_result().map(|()| OperationCompletion::Done);
        }
        if outcome.cleanup
            && let ActiveState::History(history) = &mut state
        {
            let recreatable_draft = self
                .session
                .unsubmitted_draft
                .as_ref()
                .is_some_and(|draft| {
                    self.resolve_runtime_address(&draft.runtime_id)
                        .configured_instance()
                        .is_ok_and(|runtime| {
                            velune_agent_runtime::version::variant(runtime.type_id)
                                .persists_on_first_turn
                        })
                });
            let can_continue = self.session.side.is_some()
                || ((self.session.can_reopen_execution() || recreatable_draft)
                    && self.execution_source_is_current());
            history.detach_execution(can_continue && self.session.saved_detached_turn.is_none());
        }
        if outcome.cleanup && self.session.gateway().is_some() {
            released_observation =
                Some(if self.session.cancel_requested && outcome.result.is_ok() {
                    velune_telemetry::Outcome::Cancelled
                } else {
                    velune_telemetry::Outcome::Unknown
                });
        }
        self.session.active_state = state;
        if outcome.cleanup
            && self.session.active_state.live().is_none()
            && self.session.saved_detached_turn.take().is_some()
        {
            self.signal_owner(OwnerEvent::Detached);
        }
        if initializing && self.session.active_state.live().is_none() && !outcome.cleanup {
            self.session.clear_execution();
        }

        released_observation
    }

    fn advance_runtime_submissions(&mut self) {
        if let ActiveState::Cohub(bridge) = &self.session.active_state
            && let Some(view) = bridge.snapshot()
            && self
                .session
                .cohub_bridge_activity
                .is_none_or(|(revision, _)| revision != view.revision)
        {
            self.elsewhere.note_cohub_conversation_running(
                &view.conversation.runtime_id,
                &view.conversation.id,
                bridge.turn_running(),
            );
            self.session.cohub_bridge_activity = Some((view.revision, std::time::Instant::now()));
        }
        self.observe_restart_shutdown();
        if let Err(error) = self.sync_detached_record() {
            tracing::warn!(target: "velune_application", event = "detached_turn_registry_write_failed", detail = %error);
        }
        self.sample_turn_analytics();
        self.harvest_native_controls(false);
        self.advance_native_submissions(false);
        self.advance_claude_submission(false);
        self.take_claude_returned_inputs();
        self.take_native_later_facts();
        self.advance_rpc_submission(false);
        self.advance_cohub_submissions(false);
        self.advance_acp_config_write(false);
        self.advance_pi_control();
        self.advance_pi_submission(false);
        self.advance_scheduled_submission();
        self.advance_queued_submission();
        self.advance_pi_edit();
        self.refresh_native_accepted_settings();
        self.observe_mcp_turn();
    }

    fn schedule_failed_runtime_cleanup(&mut self, result: &Result<(), RuntimeError>) -> bool {
        let pi_failure = matches!(&self.session.active_state,
            ActiveState::Pi(pi) if pi.requires_failure_cleanup());
        if pi_failure {
            self.session.pi_cleanup_required = true;
        } else {
            let native_failure = matches!(&self.session.active_state,
            ActiveState::Native(native) if native.requires_failure_cleanup());
            let detached_disconnected = if let (Some(id), Err(error)) =
                (self.session.saved_detached_turn.as_ref(), result)
            {
                self.detached_turns.note_connection_failure(id, error);
                self.signal_owner(OwnerEvent::Detached);
                self.session.source = None;
                true
            } else {
                false
            };

            if !detached_disconnected
                && !native_failure
                && !(self.session.native_controls.enabled && result.is_err())
            {
                return false;
            }
            self.session.native_controls.cleanup_required = true;
        }
        self.session.send_queue.pause_after_stop();
        if let Some(outcome) = self.record_finished_turn() {
            self.follow_finished_turn(outcome);
        }
        self.settle_mcp_without_native_terminal();

        if pi_failure {
            let _ = self.start_native_cleanup_worker();
        } else {
            let _ = self.schedule_native_cleanup();
        }
        true
    }

    fn settle_runtime_turn(
        &mut self,
        compacting: bool,
        was_executing: bool,
        released_observation: Option<velune_telemetry::Outcome>,
        result: Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        if compacting && self.session.cancel_requested {
            self.session.send_queue.pause_after_stop();
        }
        let managed_pi = self.session.gateway().is_some()
            && self.session.side.is_none()
            && matches!(self.session.active_state, ActiveState::Pi(_));
        if managed_pi
            && self.session.projected().is_some_and(|view| {
                view.executions
                    .current
                    .as_ref()
                    .is_some_and(|activity| activity.ended)
            })
        {
            if !self.session.executing() {
                self.session.pi_cleanup_required = true;
                let _ = self.start_native_cleanup_worker();
                return result;
            }
            if self.session.work_status() != velune_agent_runtime::work::WorkStatus::Active {
                return result;
            }
        }
        let outcome = if !self.turn_running() || result.is_err() {
            self.record_finished_turn()
        } else {
            None
        };
        if result.is_err() || (!self.session.executing() && !self.session.has_pending_execution()) {
            self.settle_mcp_without_native_terminal();
        }
        if let Some(fallback) = released_observation {
            self.complete_turn_observation(fallback);
        }
        if !managed_pi
            && self.session.gateway().is_some()
            && ((was_executing && !self.session.executing()) || result.is_err())
        {
            self.finish_managed_turn()?;
        }
        if self.session.configuration_changed && !self.session.holds_host_runtime() {
            if self.preserves_connection_configuration() {
                self.session.configuration_changed = false;
            } else {
                self.invalidate_execution()?;
            }
        }
        if self.restart_shutdown.is_none() {
            self.poll_automatic_naming(outcome == Some(crate::TurnOutcome::Completed));
        }
        if let Some(outcome) = outcome {
            self.follow_finished_turn(outcome);
        }
        if !self.session.executing() {
            if compacting {
                self.session.compacting = false;
                self.follow_finished_compaction(result.is_err());
            } else {
                self.follow_ended_work();
            }
        }
        if result.is_ok()
            && self.session.projected().is_none_or(|view| {
                matches!(
                    self.conversation_reaping(&view.context_runtime_id, &view.conversation.id),
                    Ok(false)
                )
            })
        {
            self.send_next_queued();
        }
        result
    }

    pub(super) fn finish_managed_backend_turn(&self) {
        if let Some(gateway) = self.session.gateway() {
            gateway.finish_user_turn();
        }
    }

    pub(super) fn finish_managed_turn(&mut self) -> Result<(), RuntimeError> {
        if self.session.side.is_some() {
            self.finish_managed_backend_turn();
            return Ok(());
        }
        let synchronized = if matches!(&self.session.active_state, ActiveState::Pi(session) if !session.turn_running())
        {
            self.sync_projection()
        } else {
            Ok(())
        };
        let snapshot = self.owned_history_for_release();
        let selection = self.session.model_selection.clone();
        let result = self.finish_active_execution(reaping::CloseMode::ReleaseManaged);
        self.session.model_selection = selection;
        if let Some(snapshot) = snapshot? {
            self.session.model_record_key = snapshot.model_record_key.clone();
            self.session.set_retained_history(snapshot);
        }
        synchronized.and(result)
    }
}
