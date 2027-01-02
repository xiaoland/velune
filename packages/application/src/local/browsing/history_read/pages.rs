use super::*;

impl HistoryRead {
    pub(in crate::local) fn load_history_page(
        self,
        logical_id: &str,
        request: &history::HistoryPageRequest,
        known_revision: Option<&str>,
    ) -> Result<
        history::HistoryPageRead<crate::local::conversation_history::LoadedHistoryPage>,
        RuntimeError,
    > {
        use history::HistoryPageRead;
        if !matches!(
            self.source.kind(),
            RuntimeKind::Codex166 | RuntimeKind::Cohub
        ) {
            return Ok(HistoryPageRead::Unavailable);
        }
        let started = std::time::Instant::now();
        let source = self.source.clone();
        let identity = diagnostic_session_identity(source.kind(), logical_id, &self.native_id);
        let result = self.load_native_page(request, known_revision);
        if let Err(error) = &result {
            let code = match error {
                RuntimeError::History(cause, _) => Some(cause.code()),
                _ => None,
            };
            tracing::warn!(target: "velune_application", event = "runtime_history_read_failed",
                phase = "history_page", runtime_id = %source.runtime_id(), runtime_type = %source.kind(),
                logical_conversation_id_sha256 = %identity.logical_conversation_id_sha256, native_identity_sha256 = %identity.native_identity_sha256,
                error.type = error.class().as_str(), code, item_count = 0u64, detail = %error);
        }
        tracing::info!(target: "velune_application", event = "runtime_history_read",
            phase = "history_page", runtime_id = %source.runtime_id(), runtime_type = %source.kind(),
                logical_conversation_id_sha256 = %identity.logical_conversation_id_sha256, native_identity_sha256 = %identity.native_identity_sha256,
            elapsed_ms = started.elapsed().as_millis() as u64, success = result.is_ok(),
            item_count = match &result { Ok(HistoryPageRead::Loaded(page)) =>
                page.history.snapshot.snapshot.messages.len() as u64, _ => 0 },
            unchanged = matches!(&result, Ok(HistoryPageRead::Unchanged)));
        result
    }

    fn load_native_page(
        self,
        request: &history::HistoryPageRequest,
        known_revision: Option<&str>,
    ) -> Result<
        history::HistoryPageRead<crate::local::conversation_history::LoadedHistoryPage>,
        RuntimeError,
    > {
        use history::{HistoryPageRead, HistoryPageRequest};
        let before = request.before();
        let retain = !matches!(request, HistoryPageRequest::Browse { .. });
        let Self {
            source,
            preparation,
            native_id,
            ..
        } = self;
        let prepared_resources = preparation.prepare()?;
        let runtime_id = source.runtime_id();
        let mut cohub_resume = None;
        let mut legacy_codex = false;
        let source_revision;
        let reader = source
            .reader()
            .with_prepared_resources(prepared_resources.as_ref());
        let (mut snapshot, retention, older_cursor, settings, usage) = match reader.as_ref() {
            runtime_source::Reader::Native(config) if source.kind() == RuntimeKind::Codex166 => {
                let page = match history::read_codex_history_page_observed(
                    config,
                    runtime_id,
                    &native_id,
                    request,
                    known_revision,
                )? {
                    HistoryPageRead::Loaded(page) => page,
                    HistoryPageRead::Unchanged => return Ok(HistoryPageRead::Unchanged),
                    HistoryPageRead::Unavailable => return Ok(HistoryPageRead::Unavailable),
                };
                let (
                    history::CodexHistoryPage {
                        summary,
                        history,
                        older_cursor,
                        turn_settings_head,
                        thread_usage,
                        file_revision: revision,
                    },
                    retention,
                ) = page.into_parts();
                legacy_codex = history.legacy_codex;
                source_revision = revision.map(|revision| (source.clone(), revision));
                let mut snapshot = empty_history_snapshot(summary);
                snapshot.conversation.cwd = history.cwd;
                snapshot.conversation.native_read_state = history.native_read_state;
                snapshot.messages = history.messages;
                snapshot.executions = history.executions;
                snapshot.pending_interactions = history.pending_interactions;
                snapshot.follow_up.can_resume = history.can_resume;
                (
                    snapshot,
                    retention,
                    older_cursor,
                    turn_settings_head,
                    crate::local::transcript_window::WindowUsage {
                        codex_total: thread_usage,
                        ..Default::default()
                    },
                )
            }
            runtime_source::Reader::Cohub(config) => {
                let page = match velune_agent_runtime::cohub::history::read_session_window(
                    config,
                    runtime_id,
                    &native_id,
                    before,
                    retain,
                    known_revision,
                )
                .map_err(|error| RuntimeError::context("Cohub 会话分页", error))?
                {
                    HistoryPageRead::Loaded(page) => page,
                    HistoryPageRead::Unchanged => return Ok(HistoryPageRead::Unchanged),
                    HistoryPageRead::Unavailable => return Ok(HistoryPageRead::Unavailable),
                };
                let (page, retention) = page.into_parts();
                source_revision = page
                    .source_revision
                    .map(|revision| (source.clone(), revision));
                let mut snapshot = empty_history_snapshot(page.read.summary.clone());
                cohub_resume = Some(Arc::new(page.read.resume_basis.clone()));
                apply_cohub_history(&mut snapshot, page.read);
                (
                    snapshot,
                    retention,
                    page.older_cursor,
                    page.turn_settings_head,
                    crate::local::transcript_window::WindowUsage {
                        cohub_cost_complete: page.cost_complete,
                        ..Default::default()
                    },
                )
            }
            _ => return Ok(HistoryPageRead::Unavailable),
        };
        if before.is_none()
            && !retain
            && (snapshot.run_state != RunState::Idle || !snapshot.pending_interactions.is_empty())
        {
            return Ok(HistoryPageRead::Unavailable);
        }
        HistorySnapshot::set_native_input(&mut snapshot, true);
        Ok(HistoryPageRead::Loaded(
            crate::local::conversation_history::LoadedHistoryPage {
                history: LoadedHistory {
                    source,
                    prepared_resources,
                    snapshot: HistorySnapshot {
                        snapshot: Box::new(snapshot),
                        retention,
                        read_state_receipt: None,
                        details_pending: false,
                        legacy_codex,
                        cohub_resume,
                        source_revision,
                    },
                    acp_capabilities: None,
                    native_turns: Vec::new(),
                },
                older_cursor,
                settings,
                usage,
                legacy_requests: Vec::new(),
            },
        ))
    }
}
