use super::*;

pub(crate) enum SourceRefreshOutcome {
    Succeeded,
    Postponed,
    Failed,
}

impl CoreRuntime {
    pub(in crate::local) fn session_store(
        &self,
        runtime: &RuntimeInstance,
    ) -> Option<SessionStore> {
        let format = SessionFormat::for_runtime(runtime.type_id)?;
        let execution = self.resolve_runtime_execution(runtime).ok()?;
        if !execution.target.is_local()
            || !execution
                .target
                .capabilities()
                .external_activity_observation
        {
            return None;
        }
        let (target, home) = self.runtime_location_from(runtime, &execution).ok()?;
        let agent_dir =
            Self::native_agent_directory_from(runtime, &target, &execution.home, home.as_deref())
                .ok()??;
        let sessions = match format {
            SessionFormat::Codex => agent_dir.join("sessions"),
            SessionFormat::ClaudeCode => agent_dir.join("projects"),
            SessionFormat::Pi => setting_path_optional(runtime, "sessionDir")
                .unwrap_or_else(|| agent_dir.join("sessions")),
        };
        Some(SessionStore {
            format,
            agent_dir,
            sessions,
        })
    }

    pub(in crate::local) fn follow_source(&mut self) {
        if let Err(error) = self.try_follow_source() {
            tracing::warn!(target: "velune_application", event = "native_source_follow_failed", detail = %error);
        }
    }

    pub(super) fn try_follow_source(&mut self) -> Result<(), RuntimeError> {
        let now = Instant::now();
        if self.session.owns_native_control()
            || self.session.retains_claude_connection()
            || self.session.native_controls.enabled
            || self.session.native_controls.cleanup_required
            || self.session.logical_projection.is_some()
            || self.session.unsubmitted_draft.is_some()
            || self.session.side.is_some()
            || self.session.history_window.is_some()
        {
            return Ok(());
        }
        let Some(view) = self.session.projected() else {
            return Ok(());
        };
        if self.detached_turns.contains(&view.conversation.id) {
            return Ok(());
        }
        let (id, runtime_id) = (
            view.conversation.id.clone(),
            view.conversation.runtime_id.clone(),
        );
        let finished_child = view
            .conversation
            .parent_conversation_id
            .as_deref()
            .and_then(|parent| {
                self.parked
                    .iter()
                    .find(|session| session.conversation_id() == Some(parent))
            })
            .is_some_and(|parent| self.parent_finished_child(parent, &id));
        if finished_child {
            self.clear_finished_child_activity();
        }
        SourceWatch::for_session(&mut self.session, &id, now);
        let is_cohub = self
            .resolve_runtime_address(&runtime_id)
            .configured_instance()
            .is_ok_and(|runtime| runtime.type_id == RuntimeKind::Cohub);
        if is_cohub {
            if self.session.cohub_observation.is_live()
                || !matches!(self.session.active_state, ActiveState::History(_))
            {
                return Ok(());
            }
            let running = self.cohub_conversation_listed_active(&id);
            let transitioned = running != self.session.history_turn_running();
            if transitioned && let Some(history) = self.session.history_mut() {
                history.run_state = if running {
                    RunState::Running
                } else {
                    RunState::Idle
                };
                history.actions.can_cancel = running;
                if !running {
                    history.follow_up.queue.clear();
                }
                history.revision = history.revision.saturating_add(1);
            }
            let details_pending = self
                .session
                .cohub_details_pending
                .is_some_and(|since| now < since + COHUB_DETAILS_PATIENCE);
            let watch = self.session.source.as_mut().expect("watch");
            let idle = !watch.refresh_requested
                && watch.refresh_pending.is_none()
                && now >= watch.next_check;
            if transitioned || (running && idle) {
                watch.request_refresh(now);
                watch.next_check = now + COHUB_LIVENESS_INTERVAL;
            } else if details_pending && idle {
                watch.request_refresh(now + COHUB_DETAILS_INTERVAL);
                watch.next_check = now + COHUB_DETAILS_INTERVAL;
            }
            return Ok(());
        }
        let busy = self.session.executing();
        let watch = self.session.source.as_ref().expect("watch");
        if now < watch.next_check && !busy {
            return Ok(());
        }
        let path = match watch.path.clone() {
            Some(path) => path,
            None => {
                let located = self
                    .resolve_runtime_address(&runtime_id)
                    .configured_instance()
                    .ok()
                    .and_then(|runtime| self.session_store(runtime))
                    .and_then(|store| store.locate(id.strip_prefix(&format!("{runtime_id}:"))?));
                let watch = self.session.source.as_mut().expect("watch");
                let Some(path) = located else {
                    watch.next_check = now + SOURCE_LOCATE_INTERVAL;
                    return Ok(());
                };
                watch.signature = activity::signature(&path);
                watch.path = Some(path.clone());
                path
            }
        };
        let signature = activity::signature(&path);
        let relocated_pi = signature.is_none()
            && id
                .strip_prefix(&format!("{runtime_id}:"))
                .and_then(history::pi_session_id)
                .is_some();
        let watch = self.session.source.as_mut().expect("watch");
        watch.next_check = now + SOURCE_CHECK_INTERVAL;
        if relocated_pi {
            watch.path = None;
        }
        if busy || now < watch.settle_until {
            watch.signature = signature;
            if busy {
                watch.settle_until = now + OWN_WRITES_SETTLE;
            }
            return Ok(());
        }
        if signature == watch.signature {
            return Ok(());
        }
        watch.signature = signature;
        watch.request_refresh(now + SOURCE_CHECK_INTERVAL);
        Ok(())
    }

    pub(crate) fn take_source_refresh(&mut self) -> Option<(String, String, u64)> {
        if self.session.owns_native_control()
            || self.session.retains_claude_connection()
            || self.session.native_controls.enabled
            || self.session.native_controls.cleanup_required
            || self.session.cohub_observation.is_live()
        {
            return None;
        }
        let runtime_id = self
            .session
            .logical_projection
            .as_ref()
            .map(|projection| &projection.origin)
            .or_else(|| {
                self.session
                    .projected()
                    .map(|snapshot| &snapshot.conversation)
            })?
            .runtime_id
            .clone();
        if self.cage_history_blocked(&runtime_id)
            || self
                .session
                .conversation_id()
                .is_some_and(|id| self.detached_turns.contains(id))
        {
            return None;
        }
        let watch = self.session.source.as_mut()?;
        if !watch.refresh_requested
            || watch.refresh_pending.is_some()
            || Instant::now() < watch.refresh_due
        {
            return None;
        }
        watch.refresh_requested = false;
        watch.refresh_pending = Some(watch.refresh_generation);
        Some((
            watch.conversation_id.clone(),
            runtime_id,
            watch.refresh_generation,
        ))
    }

    #[cfg(test)]
    pub(crate) fn finish_source_refresh(
        &mut self,
        loaded: LoadedConversationHistory,
        generation: u64,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.finish_source_refresh_with_intent(loaded, generation, false)
    }

    pub(crate) fn finish_source_refresh_with_intent(
        &mut self,
        loaded: LoadedConversationHistory,
        generation: u64,
        explicit: bool,
    ) -> Result<SnapshotResult, RuntimeError> {
        let Some(current_generation) = self
            .session
            .source
            .as_ref()
            .map(|watch| watch.refresh_generation)
        else {
            return if explicit {
                Err(browsing::history_read_changed())
            } else {
                self.snapshot_result()
            };
        };
        if let Some(watch) = self.session.source.as_mut()
            && watch.refresh_pending == Some(generation)
        {
            watch.refresh_pending = None;
        }
        if current_generation != generation
            || !self.session.presents(loaded.id())
            || self.session.cohub_observation.is_live()
            || loaded.verify_source(self).is_err()
        {
            return if explicit {
                Err(browsing::history_read_changed())
            } else {
                self.snapshot_result()
            };
        }
        let stale = self.session.owns_native_control()
            || self.session.native_controls.enabled
            || self.session.native_controls.cleanup_required;
        if stale
            || self.session.executing()
            || self.session.requires_live_connection()
            || self.session.retains_claude_connection()
            || (loaded.validates_external_source()
                && self.history_needs_full_view(loaded.runtime_id(), loaded.id())?)
            || self.detached_turns.contains(loaded.id())
        {
            if let Some(watch) = self.session.source.as_mut() {
                watch.postpone_refresh(Instant::now());
            }
            if explicit {
                if let Some(error) = loaded.read_failure() {
                    return Err(RuntimeError::from(error));
                }
                if self.session.history_validation_failure.is_some() {
                    return Err(crate::local::conversation_history::history_refresh_busy());
                }
            }
            return self.snapshot_result();
        }
        let Some(loaded) = self.finish_window_source_refresh(loaded)? else {
            return self.snapshot_result();
        };
        let previous = self.native_snapshot().expect("projected view");
        let (mut snapshot, projection, _) = self.finish_loaded_history(loaded)?;
        snapshot.revision = previous.revision;
        snapshot.model_record_key = snapshot
            .model_record_key
            .take()
            .or_else(|| previous.model_record_key.clone());
        let same_linked_history = match (&projection, &self.session.logical_projection) {
            (Some(next), Some(current)) => next.same_history(current),
            (None, None) => true,
            _ => false,
        };
        if *snapshot.snapshot == previous && same_linked_history {
            if let Some(history) = self.session.history_mut() {
                history.source_revision = snapshot.source_revision;
            }
            self.session.history_requires_reload = false;
            self.clear_history_validation();
            return self.snapshot_result();
        }
        snapshot.revision = previous.revision.saturating_add(1);
        let watch = self.session.source.take();
        let result = self.install_submission_history(snapshot, projection, None);
        self.session.source = watch;
        result?;
        self.clear_history_validation();
        self.snapshot_result()
    }

    pub(crate) fn source_refresh_generation(&self, id: &str) -> Option<u64> {
        self.session
            .source
            .as_ref()
            .filter(|watch| watch.conversation_id == id)
            .map(|watch| watch.refresh_generation)
    }

    #[cfg(test)]
    pub(crate) fn fail_source_refresh(&mut self, generation: u64) {
        if let Some(watch) = self.session.source.as_mut() {
            Self::settle_source_refresh(watch, generation, SourceRefreshOutcome::Failed);
        }
    }

    pub(crate) fn settle_source_refresh_for(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        generation: u64,
        outcome: SourceRefreshOutcome,
    ) {
        let session = std::iter::once(&mut self.session)
            .chain(&mut self.parked)
            .find(|session| {
                session.presents(conversation_id)
                    && session
                        .logical_projection
                        .as_ref()
                        .map(|projection| &projection.origin)
                        .or_else(|| session.projected().map(|snapshot| &snapshot.conversation))
                        .is_some_and(|origin| origin.runtime_id == runtime_id)
            });
        if let Some(watch) = session.and_then(|session| session.source.as_mut())
            && watch.conversation_id == conversation_id
        {
            Self::settle_source_refresh(watch, generation, outcome);
        }
    }

    fn settle_source_refresh(
        watch: &mut SourceWatch,
        generation: u64,
        outcome: SourceRefreshOutcome,
    ) {
        if watch.refresh_pending == Some(generation) {
            watch.refresh_pending = None;
        }
        if watch.refresh_generation == generation {
            match outcome {
                SourceRefreshOutcome::Succeeded => {}
                SourceRefreshOutcome::Postponed => watch.postpone_refresh(Instant::now()),
                SourceRefreshOutcome::Failed => watch.defer_refresh(Instant::now()),
            }
        }
    }

    pub(in crate::local) fn retry_history_validation(&mut self, id: &str) {
        let now = Instant::now();
        SourceWatch::for_session(&mut self.session, id, now).defer_refresh(now);
    }

    pub(in crate::local) fn clear_history_validation(&mut self) {
        self.session.history_validation_failure = None;
        if let Some(watch) = self.session.source.as_mut() {
            watch.reset_retry(Instant::now());
        }
    }

    fn clear_finished_child_activity(&mut self) {
        let should_update = matches!(
            &self.session.active_state,
            ActiveState::History(view) if view.run_state == RunState::Elsewhere
        );
        if should_update && let Some(view) = self.session.history_mut() {
            view.run_state = RunState::Idle;
            view.revision = view.revision.saturating_add(1);
        }
    }
}
