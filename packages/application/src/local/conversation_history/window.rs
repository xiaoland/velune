use super::*;

impl CoreRuntime {
    pub(crate) fn prepare_conversation_history_page(
        &mut self,
        runtime_id: &str,
        id: &str,
        before: Option<&str>,
        retain: bool,
    ) -> Result<ConversationRead, RuntimeError> {
        let address = self.conversation_read_address(runtime_id, id)?;
        let id = address.logical_id.as_str();
        if before.is_none() && self.history_needs_full_view(&address.source_runtime_id, id)? {
            // A just-finished turn can still own the complete, projected transcript,
            // including linked segments. Only serve that live view when opening a
            // retained window. Older pages still require a native history cursor.
            if retain
                && self
                    .session
                    .projected()
                    .is_some_and(|view| view.run_state == RunState::Idle)
                && !self.detached_turn_connection_pending(id)?
                && let Some(current) = self.read_present_conversation(runtime_id, id)?
            {
                return Ok(ConversationRead::Ready(Box::new(current)));
            }
            return Ok(ConversationRead::PageUnavailable);
        }
        if retain
            && before.is_none()
            && self.session.history_validation_failure.is_some()
            && self.conversation_is_present(runtime_id, id)?
        {
            return self
                .snapshot_result()
                .map(|current| ConversationRead::Ready(Box::new(current)));
        }
        if self.conversation_link(id).is_some()
            || !matches!(
                self.resolve_runtime_address(&address.source_runtime_id)
                    .require_configured()?
                    .instance()
                    .type_id,
                RuntimeKind::Codex166 | RuntimeKind::Cohub
            )
            || self.detached_turn_connection_pending(id)?
        {
            return Ok(ConversationRead::PageUnavailable);
        }
        let read = self.prepare_history_read(&address.source_runtime_id, id)?;
        if before.is_some() && self.session.presents(id) && self.session.history_requires_reload {
            return Err(history_read_changed());
        }
        if retain
            && before.is_none()
            && self.session.presents(id)
            && !self.session.history_requires_reload
            && !read.source().reader().requires_history_validation()
            && self
                .session
                .history_window
                .as_ref()
                .is_some_and(|window| &window.source == read.source())
        {
            return self
                .snapshot_result()
                .map(|result| ConversationRead::Ready(Box::new(result)));
        }
        if before.is_none()
            && let Ok(Some(target)) =
                self.read_address_control_target(&address.source_runtime_id, id)
        {
            self.observe_control_target(&address.source_runtime_id, id, Ok(Some(target)));
        }
        let first = before.is_none();
        let known_revision = if first && retain && self.session.history_window.is_some() {
            self.known_history_revision(id, &read)
        } else {
            None
        };
        let before = before
            .map(|cursor| {
                self.session
                    .history_window
                    .as_ref()
                    .filter(|window| &window.source == read.source() && self.session.presents(id))
                    .and_then(|window| window.older.as_ref())
                    .filter(|(token, _)| token == cursor)
                    .map(|(_, native)| native.clone())
                    .or_else(|| {
                        (!retain)
                            .then(|| self.delivery.history_page_cursor(read.source(), id, cursor))
                            .flatten()
                    })
                    .ok_or_else(history_read_changed)
            })
            .transpose()?;
        let request = if retain {
            HistoryPageRequest::Transcript { before }
        } else {
            HistoryPageRequest::Browse { before }
        };
        Ok(ConversationRead::Load(Box::new(
            ConversationHistoryRequest {
                runtime_id: address.source_runtime_id,
                id: id.to_owned(),
                generation: self.history_source_generation(id),
                parts: HistoryParts::Page((read, request)),
                submission: false,
                reopens_projection: false,
                known_revision,
                analytics: Arc::clone(&self.analytics),
                legacy_requests: if first {
                    self.pending_legacy_turn_requests(id)
                } else {
                    Default::default()
                },
            },
        )))
    }

    pub(crate) fn finish_conversation_history_page(
        &mut self,
        loaded: LoadedConversationHistory,
        before: Option<&str>,
        retain: bool,
    ) -> Result<Option<crate::ConversationHistoryPage>, RuntimeError> {
        loaded.verify_source(self)?;
        let first = before.is_none();
        if matches!(loaded.parts, HistoryParts::Unchanged) {
            self.verify_reused_history(&loaded)?;
            return self.snapshot_result().map(|result| {
                result
                    .snapshot
                    .map(|snapshot| crate::ConversationHistoryPage {
                        older_cursor: snapshot.older_cursor.clone(),
                        composer_target_basis: None,
                        snapshot,
                    })
            });
        }
        let LoadedConversationHistory {
            runtime_id,
            id,
            parts,
            ..
        } = loaded;
        if (first && self.history_needs_full_view(&runtime_id, &id)?)
            || self.detached_turn_connection_pending(&id)?
        {
            return Ok(None);
        }
        let HistoryParts::Page(result) = parts else {
            unreachable!("a complete transcript cannot be installed as a history page");
        };
        let Some(page) = result? else {
            return Ok(None);
        };
        let source = page.history.source().clone();
        let mut snapshot = self.finish_history_read(page.history)?;
        self.complete_legacy_turn_requests(&snapshot.conversation.id, page.legacy_requests);
        snapshot.conversation.initiator = self.conversation_initiator(&snapshot.conversation);
        if before.is_none() && !retain {
            snapshot.follow_up.failure_notice =
                self.project_failure_notice(&snapshot, "history_page");
        }
        if retain {
            if let Some(before) = before {
                let window = self
                    .session
                    .history_window
                    .as_ref()
                    .filter(|window| {
                        window.source == source
                            && self.session.presents(&id)
                            && window
                                .older
                                .as_ref()
                                .is_some_and(|(token, _)| token == before)
                    })
                    .ok_or_else(history_read_changed)?;
                if page.older_cursor.as_ref() == window.older.as_ref().map(|(_, native)| native) {
                    return Err(history_read_changed());
                }
                let older = self.delivery.window_cursor(page.older_cursor);
                let window = self
                    .session
                    .history_window
                    .as_mut()
                    .expect("validated window");
                window.older = older;
                window.usage.analytics_prefix = page.usage.analytics_prefix;
                window.older_pages.push(snapshot);
                self.session.invalidate_history_cache_weight();
            } else if source.reader().requires_history_validation()
                || self
                    .session
                    .history_window
                    .as_ref()
                    .is_none_or(|window| window.source != source)
            {
                let head = self.window_head(&snapshot, page.settings.as_ref());
                let window = self.new_history_window(source, page.older_cursor, head, page.usage);
                self.install_submission_history(snapshot, None, Some(window))?;
            }
            return self.snapshot_result().map(|result| {
                result
                    .snapshot
                    .map(|snapshot| crate::ConversationHistoryPage {
                        older_cursor: snapshot.older_cursor.clone(),
                        snapshot,
                        composer_target_basis: None,
                    })
            });
        }
        let head = first.then(|| self.window_head(&snapshot, page.settings.as_ref()));
        let seed = head
            .map(|head| {
                snapshot
                    .try_clone()
                    .map(|snapshot| (snapshot, head, page.usage))
            })
            .transpose()?;

        let mut projection = velune_agent_runtime::transcript::TranscriptProjection::default();
        projection
            .apply(velune_agent_runtime::transcript::TranscriptEvent::ReplaceSnapshot(&snapshot));
        for message in super::super::composer_choices::user_messages(&snapshot) {
            if let Some(settings) = self.saved_turn_request(&snapshot.conversation, &message.id) {
                projection.recall_request(&message.id, settings.clone());
            }
        }
        snapshot.transcript_turns = projection.turns();
        let context_runtime_id = snapshot.context_runtime_id.clone();
        let timestamps = Self::context_window_timestamps(&snapshot.messages);
        self.name_turn_models(
            &mut snapshot.transcript_turns,
            projection.requested(),
            &context_runtime_id,
            &timestamps,
        );
        snapshot.transcript_items = projection.items_with_turns(&snapshot.transcript_turns);
        snapshot.transcript_outline = projection.outline();
        snapshot.transcript_message_identities = projection.message_identities();
        self.stamp_forkable_turns(&mut snapshot);
        snapshot.follow_up.editable = self
            .editable_messages(&snapshot)
            .into_iter()
            .map(|mut choice| {
                choice.revision = None;
                choice.following_turns = None;
                choice
            })
            .collect();
        snapshot.actions.input_access = crate::conversation::InputAccess::ReadOnly;
        snapshot.actions.can_send = false;
        snapshot.actions.can_switch = false;
        let window = crate::local::delivery::WindowDelivery {
            agent_uri: Some(self.agents_uri(&snapshot.conversation)),
            ..Default::default()
        };
        Ok(Some(self.delivery.history_page(
            *snapshot.snapshot,
            source,
            page.older_cursor,
            window,
            seed,
        )))
    }

    fn window_head(
        &self,
        snapshot: &HistorySnapshot,
        settings: Option<&HeadTurnSettings>,
    ) -> ConversationHead {
        let mut head = self.head_with_requests(snapshot);
        if let Some(settings) = settings {
            let mut native = settings.clone();
            native.recall_window_requests(head.settings);
            for (id, settings) in &mut native.runtimes {
                if let Some(named) =
                    self.named_turn_settings(id, &settings.latest, settings.requested.as_ref())
                {
                    settings.latest_model = Some(named.clone());
                    settings.latest = named;
                }
            }
            head.settings = native;
        }
        head
    }

    pub(in crate::local) fn finish_window_source_refresh(
        &mut self,
        loaded: LoadedConversationHistory,
    ) -> Result<Option<LoadedConversationHistory>, RuntimeError> {
        loaded.verify_source(self)?;
        if matches!(loaded.parts, HistoryParts::Unchanged) {
            self.verify_reused_history(&loaded)?;
            Ok(None)
        } else if let HistoryParts::Submission(page) = loaded.parts {
            self.install_loaded_window(page?.ok_or_else(history_read_changed)?)?;
            Ok(None)
        } else {
            Ok(Some(loaded))
        }
    }

    pub(super) fn install_loaded_window(
        &mut self,
        page: LoadedHistoryPage,
    ) -> Result<(), RuntimeError> {
        let source = page.history.source().clone();
        let mut snapshot = self.finish_history_read(page.history)?;
        self.complete_legacy_turn_requests(&snapshot.conversation.id, page.legacy_requests);
        snapshot.conversation.initiator = self.conversation_initiator(&snapshot.conversation);
        let head = self.window_head(&snapshot, page.settings.as_ref());
        if !self.session.history_requires_reload
            && let Some(window) = &self.session.history_window
            && window.source == source
            && window.head_cursor == page.older_cursor
            && window.settings == head.settings
            && window.anchor == head.latest_user_message_id
            && window.latest_request == head.latest_request
            && Self::same_head_usage(window, &page.usage)
            && let Some(current) = self.session.history_mut()
        {
            let loaded_revision = snapshot.revision;
            snapshot.revision = current.revision;
            if current.snapshot == snapshot.snapshot {
                current.source_revision = snapshot.source_revision;
                current.read_state_receipt = snapshot.read_state_receipt;
                current.details_pending = snapshot.details_pending;
                current.cohub_resume = snapshot.cohub_resume;
                self.clear_history_validation();
                return Ok(());
            }
            snapshot.revision = loaded_revision;
        }
        let window = self.new_history_window(source, page.older_cursor, head, page.usage);
        self.install_submission_history(snapshot, None, Some(window))
    }

    fn same_head_usage(window: &HistoryWindow, reported: &WindowUsage) -> bool {
        if window.older_pages.is_empty() {
            return window.usage == *reported;
        }
        // The displayed prefix starts at the oldest installed page.
        let mut reported = reported.clone();
        reported.analytics_prefix = window.usage.analytics_prefix.clone();
        window.usage == reported
    }

    fn new_history_window(
        &mut self,
        source: runtime_source::RuntimeSourceKey,
        cursor: Option<String>,
        head: ConversationHead,
        usage: WindowUsage,
    ) -> HistoryWindow {
        let generation = self.delivery.new_generation();
        HistoryWindow {
            source,
            generation,
            native_id: head.native_conversation_id,
            older_pages: Vec::new(),
            seed: None,
            usage,
            head_cursor: cursor.clone(),
            older: self.delivery.window_cursor(cursor),
            settings: head.settings,
            anchor: head.latest_user_message_id,
            latest_request: head.latest_request,
        }
    }

    pub(super) fn submission_requires_fresh_head(&self, runtime_id: &str, id: &str) -> bool {
        self.session.history_requires_reload && self.session.presents(id)
            || self.addresses_source(runtime_id, id)
                && self.session.history_turn_running()
                && self
                    .resolve_runtime_address(runtime_id)
                    .configured_instance()
                    .is_ok_and(|runtime| runtime.type_id == RuntimeKind::Cohub)
    }
}

impl LoadedHistoryPage {
    pub(super) fn read_known_usage(&mut self, store: &crate::analytics::AnalyticsStore) {
        if self.older_cursor.is_none() || self.usage.codex_total.is_some() {
            return;
        }
        let view = &self.history.snapshot;
        let oldest = view
            .messages
            .iter()
            .find(|message| message.role == crate::conversation::MessageRole::User);
        if let Some(cutoff) = oldest.and_then(|message| message.timestamp_unix_ms) {
            let id = crate::local::turn_analytics::sanitize_conversation_id(&view.conversation.id);
            match store.session_usage_before(&id, &view.conversation.runtime_id, cutoff) {
                Ok(usage) => self.usage.analytics_prefix = usage,
                Err(error) => {
                    tracing::debug!(target: "velune_application", %error, "session analytics unavailable")
                }
            }
        }
    }
}
