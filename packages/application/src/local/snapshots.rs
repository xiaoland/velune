use super::*;

impl session::Session {
    pub(super) fn resume_history_for(
        &self,
        current: &crate::conversation::ConversationSnapshot,
    ) -> Option<&browsing::HistorySnapshot> {
        self.resumed_history
            .as_ref()
            .map(|retained| &retained.snapshot)
            .filter(|snapshot| snapshot.conversation.id == current.conversation.id)
    }

    fn native_snapshot(&self) -> Option<crate::conversation::ConversationSnapshot> {
        self.projected().cloned().map(|mut snapshot| {
            if let Some(base) = self.resume_history_for(&snapshot) {
                transcript_window::merge_history(&mut snapshot, std::iter::once(base));
            }
            if let ActiveState::Native(native) = &self.active_state {
                native.apply_retained_usage(&mut snapshot);
            }
            self.apply_legacy_inputs(&mut snapshot);
            snapshot.model_record_key = self.model_record_key.clone();
            snapshot
        })
    }
    /// The known native transcript combines retained history with the live projection.
    pub(super) fn native_transcript_snapshot(
        &self,
    ) -> Option<crate::conversation::ConversationSnapshot> {
        let mut native = self.native_snapshot()?;
        if let Some(window) = &self.history_window {
            window.merge_recent(&mut native);
        }
        if let ActiveState::Cohub(bridge) = &self.active_state {
            bridge.apply_retained_usage(&mut native);
        }
        Some(native)
    }
}

impl CoreRuntime {
    pub(super) fn owned_native_snapshot(
        &self,
    ) -> Result<Option<browsing::HistorySnapshot>, RuntimeError> {
        if self.session.projected().is_none() {
            return Ok(None);
        }
        let mut snapshot = match &self.session.active_state {
            ActiveState::History(snapshot) => snapshot.try_clone()?,
            ActiveState::Native(native) => browsing::HistorySnapshot::from_retained(
                native
                    .owned_snapshot()
                    .map_err(|error| RuntimeError::context("native retained snapshot", error))?,
            ),
            ActiveState::Acp(acp) => browsing::HistorySnapshot::from_retained(
                acp.owned_snapshot()
                    .map_err(|error| RuntimeError::context("ACP retained snapshot", error))?,
            ),
            ActiveState::Cohub(cohub) => {
                let Some(retained) = cohub
                    .owned_snapshot()
                    .map_err(|error| RuntimeError::context("Cohub retained snapshot", error))?
                else {
                    return Ok(None);
                };
                browsing::HistorySnapshot::from_retained(retained)
            }
            ActiveState::Pi(_) => self
                .session
                .projected()
                .expect("present Pi snapshot")
                .clone()
                .into(),
            ActiveState::Empty | ActiveState::Pending(_) => return Ok(None),
        };
        if let Some(base) = self.session.resume_history_for(&snapshot) {
            let credit = base
                .retention
                .try_clone()
                .map_err(|error| RuntimeError::context("retained transcript credit", error))?;
            transcript_window::merge_history(&mut snapshot.snapshot, std::iter::once(base));
            snapshot.retention = std::mem::take(&mut snapshot.retention).merge(credit);
            snapshot.cohub_resume = base.cohub_resume.clone();
        }
        if let ActiveState::Cohub(bridge) = &self.session.active_state {
            bridge.apply_retained_usage(&mut snapshot);
            let basis = snapshot.cohub_resume.get_or_insert_with(Default::default);
            bridge.update_resume_basis(Arc::make_mut(basis));
        }
        if let ActiveState::Native(native) = &self.session.active_state {
            native.apply_retained_usage(&mut snapshot);
        }
        self.session.apply_legacy_inputs(&mut snapshot);
        snapshot.model_record_key = self.session.model_record_key.clone();
        Ok(Some(snapshot))
    }
    pub(super) fn owned_history_for_release(
        &self,
    ) -> Result<Option<browsing::HistorySnapshot>, RuntimeError> {
        let mut source = self.owned_native_snapshot()?;
        if let Some(history) = &mut source {
            let can_continue = if self.session.active_state.live().is_some() {
                self.session.side.is_some()
                    || (!self.session.requires_live_connection()
                        && self.execution_source_is_current())
            } else {
                history.actions.can_send
            };
            history.detach_execution(can_continue);
        }
        Ok(source)
    }

    pub(super) fn execution_source_is_current(&self) -> bool {
        self.session.execution().is_none_or(|execution| {
            if let Some(captured) = &execution.captured {
                return captured
                    .source
                    .as_ref()
                    .is_some_and(|source| source.is_current(self));
            }
            self.resolve_runtime_address(&execution.runtime.id)
                .configured_instance()
                .is_ok_and(|runtime| {
                    self.runtime_execution_enabled(runtime)
                        && self.same_runtime_source(&execution.runtime, runtime)
                })
        })
    }
    pub(super) fn retain_resume_history(&mut self, snapshot: impl Into<browsing::HistorySnapshot>) {
        let snapshot = snapshot.into();
        let head = self.head_with_requests(&snapshot);
        if let Some(window) = &mut self.session.history_window
            && window.native_id == snapshot.conversation.id
        {
            window.seed = None;
        }
        self.session.resumed_history = Some(session::ResumedHistory { snapshot, head });
    }

    pub(super) fn adopt_native_mutation_transcript(&mut self) {
        self.session.resumed_history = None;
        if let ActiveState::Native(native) = &mut self.session.active_state
            && let Some(transcript) = native.take_mutation_transcript()
        {
            self.retain_resume_history(transcript);
        }
    }

    pub(super) fn native_snapshot(&self) -> Option<crate::conversation::ConversationSnapshot> {
        self.session.native_snapshot()
    }
    pub(super) fn refresh_transcript(
        &mut self,
    ) -> Option<crate::conversation::ConversationSnapshot> {
        use velune_agent_runtime::transcript::{TranscriptEvent, TranscriptProjection};
        self.retry_async_question_marks();
        let external_turn = self.current_external_turn_is_active();
        let Some(native) = self.session.native_transcript_snapshot() else {
            self.session.transcript_projection = TranscriptProjection::default();
            self.session.transcript_conversation_id = None;
            return None;
        };
        let physical_id = native.conversation.id.clone();
        let physical_anchor = native.messages.last().map(|message| message.id.clone());
        let mut snapshot = match &self.session.side {
            Some(side) => side_chat::shown(side, native),
            None => self.decorate_snapshot(native),
        };
        self.retry_pending_unarchive(&snapshot.conversation.id);
        if self.session.side.is_none() {
            self.apply_handoff_compaction_events(
                &mut snapshot,
                &physical_id,
                physical_anchor.as_deref(),
            );
        }
        // The native directory may learn the journal position after a live
        // projection has rendered the corresponding message. Only attach an
        // observation for a message already present in this transcript.
        if let Some(version) = self
            .listed_sources()
            .get(&snapshot.conversation.id)
            .and_then(|source| source.summary.content_version.as_ref())
            && snapshot
                .messages
                .iter()
                .any(|message| message.id == version.message_id)
            && snapshot
                .conversation
                .content_version
                .as_ref()
                .is_none_or(|seen| seen.order() < version.order())
        {
            snapshot.conversation.content_version = Some(version.clone());
        }
        snapshot.pending_interactions.retain(|interaction| {
            self.interaction_is_visible(&snapshot.conversation.id, interaction)
        });
        snapshot
            .pending_interactions
            .sort_by_key(|interaction| !interaction.blocks_turn());
        self.apply_generated_title(&mut snapshot.conversation);
        let child_run_state = self.child_run_state(&snapshot);
        if let Some(state) = &child_run_state {
            snapshot.run_state = state.clone();
        } else if external_turn
            && matches!(
                snapshot.run_state,
                RunState::Idle | RunState::Elsewhere | RunState::Failed
            )
        {
            snapshot.run_state = RunState::Elsewhere;
        }
        continuation::stamp_turn_runtime(&mut snapshot.messages, &snapshot.context_runtime_id);
        if self.session.transcript_conversation_id.as_deref() != Some(&snapshot.conversation.id) {
            self.session.transcript_projection = TranscriptProjection::default();
            self.session.transcript_conversation_id = Some(snapshot.conversation.id.clone());
        }
        self.refresh_native_accepted_settings();
        self.session
            .transcript_projection
            .apply(TranscriptEvent::ConfirmIdentities(
                &snapshot.message_identity_confirmations,
            ));
        self.session
            .transcript_projection
            .apply(TranscriptEvent::ReplaceSnapshot(&snapshot));
        self.session
            .transcript_projection
            .retain_reply_boundaries(&snapshot.retained_reply_ids);
        self.recall_turn_requests(&snapshot);
        self.session
            .transcript_projection
            .apply(TranscriptEvent::ExecutionState(
                if self.session.compacting {
                    RunState::Idle
                } else if child_run_state.is_some() {
                    RunState::Elsewhere
                } else {
                    snapshot.run_state.clone()
                },
            ));
        self.keep_turn_requests(&snapshot);
        Some(snapshot)
    }

    fn project_delivery_context(&mut self) -> Option<crate::conversation::ConversationSnapshot> {
        let mut snapshot = self.refresh_transcript()?;
        self.apply_input_access(&mut snapshot);
        if self.session.side.is_none() {
            snapshot.follow_up.control_handoff = self.conversation_handoff(&snapshot);
        }
        Some(snapshot)
    }

    pub(super) fn current_snapshot(&mut self) -> Option<crate::conversation::ConversationSnapshot> {
        self.observe_current_external_turn();
        let snapshot = self.project_delivery_context()?;
        Some(self.complete_snapshot(snapshot))
    }

    pub(super) fn delivery_snapshot(
        &mut self,
    ) -> Option<crate::conversation::ConversationSnapshot> {
        if self.can_observe_current_external_turn() {
            self.poll_external_turns();
        }
        self.project_delivered_snapshot()
    }

    fn project_delivered_snapshot(&mut self) -> Option<crate::conversation::ConversationSnapshot> {
        let snapshot = self.project_delivery_context()?;
        Some(self.complete_snapshot(snapshot))
    }

    pub(super) fn complete_snapshot(
        &self,
        mut snapshot: crate::conversation::ConversationSnapshot,
    ) -> crate::conversation::ConversationSnapshot {
        snapshot.conversation.initiator = self.conversation_initiator(&snapshot.conversation);
        snapshot.transcript_turns = self.session.transcript_projection.turns();
        let timestamps = Self::context_window_timestamps(&snapshot.messages);
        self.name_turn_models(
            &mut snapshot.transcript_turns,
            self.session.transcript_projection.requested(),
            &snapshot.context_runtime_id,
            &timestamps,
        );
        self.stamp_forkable_turns(&mut snapshot);
        snapshot.transcript_items = self
            .session
            .transcript_projection
            .items_with_turns(&snapshot.transcript_turns);
        snapshot.transcript_outline = self.session.transcript_projection.outline();
        snapshot.transcript_message_identities =
            self.session.transcript_projection.message_identities();
        if self.session.side.is_none() {
            snapshot.follow_up = self.follow_up(&snapshot);
            snapshot.sub_agents = self.sub_agents(&snapshot);
            snapshot.collaborators = self.collaborators(&snapshot);
        }
        snapshot.follow_up.edit_unavailable_reason = self.edit_unavailable_reason(&snapshot);
        snapshot.follow_up.failure_notice = self.project_failure_notice(&snapshot, "transcript");
        self.apply_submission_admission(&mut snapshot);
        self.apply_child_control(&mut snapshot);
        snapshot
    }
    pub(super) fn snapshot_result(&mut self) -> Result<crate::SnapshotResult, RuntimeError> {
        let snapshot = self.delivery_snapshot();
        Ok(crate::SnapshotResult {
            composer_target_basis: None,
            submission_receipt: None,
            continuation: None,
            snapshot: snapshot.map(|snapshot| {
                let window = self.delivery_window(&snapshot);
                self.delivery
                    .snapshot(snapshot, &self.observed_conversations, window)
            }),
            submitted_message_id: None,
        })
    }
    pub(super) fn accepted_submission_result(
        &mut self,
        receipt: crate::SubmissionReceipt,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        let mut result = self.snapshot_result().unwrap_or_else(|error| {
            tracing::warn!(target: "velune_application", event = "accepted_submission_projection_failed", detail = %error);
            crate::SnapshotResult {
                composer_target_basis: None,
                snapshot: None,
                submitted_message_id: None,
                submission_receipt: None,
                continuation: None,
            }
        });
        result.submission_receipt = Some(receipt);
        Ok(result)
    }
    pub(crate) fn snapshot(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        let snapshot = self.queried_snapshot(runtime_id, conversation_id)?;
        Ok(crate::SnapshotResult {
            composer_target_basis: None,
            submission_receipt: None,
            continuation: None,
            snapshot: snapshot.map(|snapshot| {
                let window = self.delivery_window(&snapshot);
                self.delivery
                    .snapshot(snapshot, &self.observed_conversations, window)
            }),
            submitted_message_id: None,
        })
    }

    pub(crate) fn has_published_snapshot(&self, runtime_id: &str, conversation_id: &str) -> bool {
        let Ok(address) = self.conversation_read_address(runtime_id, conversation_id) else {
            return false;
        };
        std::iter::once(&self.session)
            .chain(&self.parked)
            .any(|session| session.observes(&address.context_runtime_id, &address.logical_id))
    }

    pub(crate) fn retained_history_failure(
        &self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> Option<crate::Failure> {
        let address = self
            .conversation_read_address(runtime_id, conversation_id)
            .ok()?;
        let session = std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|session| session.observes(&address.context_runtime_id, &address.logical_id))?;
        session.history_validation_failure.clone().or_else(|| {
            self.cage_history_outage(runtime_id)
                .map(|outage| outage.failure.clone())
        })
    }

    /// Publish from the same projection as a direct read. A source-less watch is
    /// left to the history loader, which runs outside the owner.
    pub(crate) fn publish_retained_transcript(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> Result<Option<String>, RuntimeError> {
        let address = self.conversation_read_address(runtime_id, conversation_id)?;
        let conversation_id = address.logical_id.as_str();
        if !self.has_published_snapshot(&address.context_runtime_id, conversation_id) {
            return Ok(None);
        }
        self.serve(
            Focus::Existing(conversation_id.to_owned()),
            Login::Allows,
            |core| {
                // The owner has already collected external activity for this batch.
                let Some(snapshot) = core.queried_transcript(
                    runtime_id,
                    conversation_id,
                    Self::project_delivered_snapshot,
                )?
                else {
                    return Ok(None);
                };
                let window = core.delivery_window(&snapshot);
                core.delivery
                    .publish(snapshot, &core.observed_conversations, window);
                Ok(Some(address.context_runtime_id))
            },
        )
    }

    pub(crate) fn published_transcript_update(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        since: crate::TranscriptCursor,
    ) -> Option<crate::SnapshotUpdate> {
        self.delivery
            .published_update(runtime_id, conversation_id, since)
    }

    pub(crate) fn snapshot_update(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        since: crate::TranscriptCursor,
    ) -> Result<crate::SnapshotUpdate, RuntimeError> {
        let snapshot = self.queried_snapshot(runtime_id, conversation_id)?;
        let window = snapshot
            .as_ref()
            .map_or_else(Default::default, |snapshot| self.delivery_window(snapshot));
        Ok(self
            .delivery
            .update(snapshot, since, &self.observed_conversations, window))
    }

    pub(super) fn delivery_window(
        &self,
        snapshot: &crate::conversation::ConversationSnapshot,
    ) -> delivery::WindowDelivery {
        let agent_uri = Some(self.agents_uri(&snapshot.conversation));
        let live_total = match &self.session.active_state {
            ActiveState::Native(session)
                if self.session.side.is_none() && self.session.logical_projection.is_none() =>
            {
                session.codex_thread_usage()
            }
            _ => None,
        };
        if let Some(window) = self.session.history_window.as_ref().filter(|window| {
            self.session.presents(&snapshot.conversation.id)
                && window.source.runtime_id() == snapshot.context_runtime_id
        }) {
            return delivery::WindowDelivery {
                agent_uri,
                generation: Some(window.generation),
                older_cursor: window.older_cursor(),
                usage: Some(window.conversation_usage(snapshot, live_total)),
            };
        }
        let usage = live_total.map(|total| {
            let mut usage =
                velune_application_api::ConversationUsage::of(&snapshot.transcript_turns);
            transcript_window::apply_thread_total(&mut usage, total);
            usage
        });
        delivery::WindowDelivery {
            agent_uri,
            usage,
            ..Default::default()
        }
    }

    pub(crate) fn message_payloads(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        message_ids: &[String],
    ) -> Vec<crate::DeliveredMessage> {
        self.delivery
            .payloads(runtime_id, conversation_id, message_ids)
    }
    pub(crate) fn history_page_payloads(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        messages: &[crate::HistoryPageMessageReference],
    ) -> Vec<crate::DeliveredMessage> {
        self.delivery
            .history_page_payloads(runtime_id, conversation_id, messages)
    }

    pub(super) fn queried_snapshot(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> Result<Option<crate::conversation::ConversationSnapshot>, RuntimeError> {
        self.queried_transcript(runtime_id, conversation_id, Self::delivery_snapshot)
    }

    fn queried_transcript(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        project: impl FnOnce(&mut Self) -> Option<crate::conversation::ConversationSnapshot>,
    ) -> Result<Option<crate::conversation::ConversationSnapshot>, RuntimeError> {
        let address = self.conversation_read_address(runtime_id, conversation_id)?;
        let conversation_id = address.logical_id.as_str();
        if matches!(self.session.active_state, ActiveState::Empty) {
            if !self
                .resolve_runtime_address(&address.context_runtime_id)
                .require_configured()?
                .instance()
                .enabled
            {
                return Err(RuntimeError::invalid("此代理已停用"));
            }
            return Ok(None);
        }
        self.sync_projection()?;
        self.follow_source();
        Ok(project(self).filter(|snapshot| {
            snapshot.context_runtime_id == address.context_runtime_id
                && snapshot.conversation.id == conversation_id
        }))
    }
}
