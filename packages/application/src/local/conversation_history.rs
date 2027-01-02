use super::transcript_window::{HistoryWindow, WindowUsage};
use super::*;
use crate::conversation::HeadTurnSettings;
use crate::{SnapshotResult, config::ConversationLink};
use browsing::{HistoryRead, HistorySnapshot, LoadedHistory, history_read_changed};
use history::{HistoryPageRead, HistoryPageRequest};

mod source;
#[cfg(test)]
mod tests;
mod validation;
pub(in crate::local) use validation::history_refresh_busy;
mod window;

pub(crate) enum ConversationRead {
    Ready(Box<SnapshotResult>),
    Present,
    PageUnavailable,
    Load(Box<ConversationHistoryRequest>),
}

enum HistoryParts<T, P> {
    Native(T),
    Unchanged,
    Page(P),
    Submission(P),
    Linked {
        link: ConversationLink,
        parts: Vec<T>,
    },
}

pub(crate) struct ConversationHistoryRequest {
    runtime_id: String,
    id: String,
    generation: u64,
    parts: HistoryParts<Result<HistoryRead, RuntimeError>, (HistoryRead, HistoryPageRequest)>,
    submission: bool,
    reopens_projection: bool,
    known_revision: Option<String>,
    analytics: Arc<crate::analytics::AnalyticsStore>,
    legacy_requests: BTreeMap<composer_choices::TurnKey, crate::conversation::TurnSettings>,
}

pub(crate) struct LoadedConversationHistory {
    runtime_id: String,
    id: String,
    generation: u64,
    parts: HistoryParts<Result<LoadedHistory, RuntimeError>, LoadedPage>,
    sources: Vec<runtime_source::RuntimeSourceKey>,
    reopens_projection: bool,
}

type LoadedPage = Result<Option<LoadedHistoryPage>, RuntimeError>;

pub(super) struct LoadedHistoryPage {
    pub(super) history: LoadedHistory,
    pub(super) older_cursor: Option<String>,
    pub(super) settings: Option<HeadTurnSettings>,
    pub(super) usage: WindowUsage,
    pub(super) legacy_requests: Vec<(composer_choices::TurnKey, composer_choices::TurnKey)>,
}

impl LoadedHistoryPage {
    fn read_known_usage(&mut self, store: &crate::analytics::AnalyticsStore) {
        if self.older_cursor.is_none() || self.usage.codex_total.is_some() {
            return;
        }
        let view = &self.history.snapshot;
        let oldest = view
            .messages
            .iter()
            .find(|message| message.role == crate::conversation::MessageRole::User);
        if let Some(cutoff) = oldest.and_then(|message| message.timestamp_unix_ms) {
            let id = super::turn_analytics::sanitize_conversation_id(&view.conversation.id);
            match store.session_usage_before(&id, &view.conversation.runtime_id, cutoff) {
                Ok(usage) => self.usage.analytics_prefix = usage,
                Err(error) => {
                    tracing::debug!(target: "velune_application", %error, "session analytics unavailable")
                }
            }
        }
    }
}
impl ConversationHistoryRequest {
    pub(crate) fn reads_codex_page(&self) -> bool {
        matches!(&self.parts, HistoryParts::Page((reader, _))
            if reader.source().kind() == RuntimeKind::Codex166)
    }

    pub(crate) fn affected_ids(&self) -> Vec<String> {
        let mut ids = vec![self.id.clone()];
        if let HistoryParts::Linked { link, .. } = &self.parts {
            ids.extend(
                link.segments
                    .iter()
                    .map(|segment| segment.native_conversation_id.clone()),
            );
        }
        ids
    }

    pub(crate) fn load(self) -> LoadedConversationHistory {
        let Self {
            runtime_id,
            id,
            generation,
            parts,
            submission,
            reopens_projection,
            known_revision,
            analytics,
            legacy_requests,
        } = self;
        let mut sources = Vec::new();
        let mut load = |part: Result<HistoryRead, RuntimeError>, segment_index, for_submission| {
            let read = part?;
            sources.push(read.source().clone());
            if for_submission {
                read.load_for_submission(&id)
            } else {
                read.load_with_context(&id, Some(segment_index))
            }
        };
        let mut parts = match (parts, known_revision.as_deref()) {
            (HistoryParts::Native(Ok(read)), revision) if submission => {
                match read
                    .clone()
                    .load_history_page(&HistoryPageRequest::Submission, revision)
                {
                    Ok(HistoryPageRead::Unavailable) => {
                        HistoryParts::Native(load(Ok(read), 0, true))
                    }
                    Ok(HistoryPageRead::Unchanged) => {
                        sources.push(read.source().clone());
                        HistoryParts::Unchanged
                    }
                    Ok(HistoryPageRead::Loaded(page)) => {
                        sources.push(read.source().clone());
                        HistoryParts::Submission(Self::resolve_legacy_window_requests(
                            &read,
                            &id,
                            page,
                            &legacy_requests,
                        ))
                    }
                    Err(error) => {
                        sources.push(read.source().clone());
                        HistoryParts::Submission(Err(error))
                    }
                }
            }
            (HistoryParts::Native(Ok(read)), Some(revision)) => {
                sources.push(read.source().clone());
                match read.revalidate(&id, revision) {
                    Ok(None) => HistoryParts::Unchanged,
                    Ok(Some(history)) => HistoryParts::Native(Ok(history)),
                    Err(error) => HistoryParts::Native(Err(error)),
                }
            }
            (HistoryParts::Native(part), _) => HistoryParts::Native(load(part, 0, false)),
            (HistoryParts::Unchanged | HistoryParts::Submission(_), _) => {
                unreachable!("result of a history load")
            }
            (HistoryParts::Page((reader, request)), revision) => {
                sources.push(reader.source().clone());
                match reader.clone().load_history_page(&request, revision) {
                    Ok(HistoryPageRead::Unchanged) => HistoryParts::Unchanged,
                    Ok(HistoryPageRead::Unavailable) => HistoryParts::Page(Ok(None)),
                    Ok(HistoryPageRead::Loaded(page)) => HistoryParts::Page(
                        Self::resolve_legacy_window_requests(&reader, &id, page, &legacy_requests),
                    ),
                    Err(error) => HistoryParts::Page(Err(error)),
                }
            }
            (HistoryParts::Linked { link, parts }, _) => HistoryParts::Linked {
                link,
                parts: parts
                    .into_iter()
                    .enumerate()
                    .map(|(index, part)| load(part, index, false))
                    .collect(),
            },
        };
        if let HistoryParts::Submission(Ok(Some(page))) | HistoryParts::Page(Ok(Some(page))) =
            &mut parts
        {
            page.read_known_usage(&analytics);
        }
        LoadedConversationHistory {
            runtime_id,
            id,
            generation,
            parts,
            sources,
            reopens_projection,
        }
    }

    fn resolve_legacy_window_requests(
        read: &HistoryRead,
        id: &str,
        mut page: LoadedHistoryPage,
        records: &BTreeMap<composer_choices::TurnKey, crate::conversation::TurnSettings>,
    ) -> LoadedPage {
        if !records.is_empty() {
            let complete;
            let source = if page.older_cursor.is_some() {
                complete = read.clone().load_with_context(id, None)?;
                &complete.snapshot
            } else {
                &page.history.snapshot
            };
            page.legacy_requests =
                composer_choices::resolve_legacy_turn_requests(source, records, |message| {
                    composer_choices::stable_turn_key(
                        read.source().kind(),
                        &source.conversation.id,
                        &message.id,
                    )
                });
        }
        Ok(Some(page))
    }
}

impl LoadedConversationHistory {
    pub(crate) fn validates_external_source(&self) -> bool {
        self.sources
            .iter()
            .any(|source| source.reader().requires_history_validation())
    }

    pub(in crate::local) fn read_failure(&self) -> Option<crate::Failure> {
        let error = match &self.parts {
            HistoryParts::Native(result) => result.as_ref().err(),
            HistoryParts::Linked { parts, .. } => parts.iter().find_map(|part| part.as_ref().err()),
            HistoryParts::Page(result) | HistoryParts::Submission(result) => result.as_ref().err(),
            HistoryParts::Unchanged => None,
        };
        error.map(crate::Failure::from)
    }

    pub(super) fn restart_tail(&self) -> Option<&LoadedHistory> {
        let tail = match &self.parts {
            HistoryParts::Native(part) => Some(part),
            HistoryParts::Linked { parts, .. } => parts.last(),
            HistoryParts::Unchanged | HistoryParts::Page(_) | HistoryParts::Submission(_) => None,
        };
        tail.and_then(|part| part.as_ref().ok())
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn runtime_id(&self) -> &str {
        &self.runtime_id
    }
}

impl CoreRuntime {
    pub(crate) fn begin_history_read(&mut self, id: &str) {
        *self.pending_history_reads.entry(id.to_owned()).or_default() += 1;
    }

    pub(crate) fn end_history_read(&mut self, id: &str) {
        if let Some(count) = self.pending_history_reads.get_mut(id) {
            *count -= 1;
            if *count == 0 {
                self.pending_history_reads.remove(id);
            }
        }
    }

    fn conversation_is_present(&self, runtime_id: &str, id: &str) -> Result<bool, RuntimeError> {
        if let Some(side) = &self.session.side {
            return Ok(side.id == id
                && self
                    .session
                    .projected()
                    .is_some_and(|snapshot| snapshot.conversation.runtime_id == runtime_id));
        }
        let address = self.conversation_read_address(runtime_id, id)?;
        let identity = self
            .session
            .logical_projection
            .as_ref()
            .map(|projection| &projection.origin)
            .or_else(|| {
                self.session
                    .projected()
                    .map(|snapshot| &snapshot.conversation)
            });
        Ok(identity.is_some_and(|identity| {
            identity.id == address.logical_id && identity.runtime_id == address.source_runtime_id
        }))
    }

    pub(crate) fn read_present_conversation(
        &mut self,
        runtime_id: &str,
        id: &str,
    ) -> Result<Option<SnapshotResult>, RuntimeError> {
        if self.session.history_requires_reload || !self.conversation_is_present(runtime_id, id)? {
            return Ok(None);
        }
        self.sync_projection()?;
        self.snapshot_result().map(Some)
    }

    pub(crate) fn prepare_conversation_read(
        &mut self,
        runtime_id: &str,
        id: &str,
    ) -> Result<ConversationRead, RuntimeError> {
        if self.cage_history_blocked(runtime_id) && self.conversation_is_present(runtime_id, id)? {
            self.sync_projection()?;
            return Ok(ConversationRead::Ready(Box::new(self.snapshot_result()?)));
        }
        self.require_detached_turn_connection(id, true)?;
        if self.conversation_is_present(runtime_id, id)?
            && (!self.session.history_requires_reload
                || self.session.history_validation_failure.is_some())
        {
            if self.session.history_validation_failure.is_none()
                && !self.history_needs_full_view(runtime_id, id)?
                && self.history_requires_source_validation(runtime_id, id)?
            {
                let mut prepared = self.prepare_history_refresh(runtime_id, id)?;
                if let ConversationRead::Load(read) = &mut prepared {
                    read.reopens_projection = true;
                }
                return Ok(prepared);
            }
            self.sync_projection()?;
            return self
                .snapshot_result()
                .map(|snapshot| ConversationRead::Ready(Box::new(snapshot)));
        }
        self.prepare_cold_conversation_read(runtime_id, id)
    }

    pub(crate) fn prepare_conversation_present(
        &mut self,
        runtime_id: &str,
        id: &str,
    ) -> Result<ConversationRead, RuntimeError> {
        if self.conversation_is_present(runtime_id, id)?
            && (!self.session.history_requires_reload
                || self.session.history_validation_failure.is_some())
        {
            self.sync_projection()?;
            return Ok(ConversationRead::Present);
        }
        self.require_detached_turn_connection(id, false)?;
        self.prepare_cold_conversation_read(runtime_id, id)
    }

    pub(crate) fn prepare_conversation_refresh(
        &mut self,
        runtime_id: &str,
        id: &str,
    ) -> Result<ConversationRead, RuntimeError> {
        if let Some(outage) = self.cage_history_outage(runtime_id) {
            return Err(RuntimeError::from(outage.failure.clone()));
        }
        let prepared = self.prepare_history_refresh(runtime_id, id)?;
        if matches!(prepared, ConversationRead::Ready(_))
            && self.session.history_validation_failure.is_some()
            && self.session.presents(id)
        {
            return Err(history_refresh_busy());
        }
        Ok(prepared)
    }

    pub(crate) fn prepare_source_refresh(
        &mut self,
        runtime_id: &str,
        id: &str,
    ) -> Result<ConversationRead, RuntimeError> {
        let result = self.prepare_history_refresh(runtime_id, id);
        self.report_history_validation(runtime_id, id, false, result)
    }

    fn prepare_history_refresh(
        &mut self,
        runtime_id: &str,
        id: &str,
    ) -> Result<ConversationRead, RuntimeError> {
        self.require_detached_turn_connection(id, true)?;
        if self.session.executing()
            || self.session.requires_live_connection()
            || self.session.cohub_observation.is_live()
            || self.session.pending_native_fork.is_some()
            || self.session.unsubmitted_draft.is_some()
            || self.session.side.is_some()
            || (self.history_needs_full_view(runtime_id, id)?
                && self.history_requires_source_validation(runtime_id, id)?)
        {
            if let Ok(Some(target)) = self.control_target() {
                self.control_observations.invalidate(&target);
            }
            return Ok(ConversationRead::Ready(Box::new(self.snapshot_result()?)));
        }
        let mut request = self.prepare_cold_conversation_read(runtime_id, id)?;
        if self.session.presents(id)
            && self.session.history_window.is_some()
            && let ConversationRead::Load(read) = &mut request
        {
            read.submission = true;
            read.legacy_requests = self.pending_legacy_turn_requests(id);
        }
        Ok(request)
    }

    pub(super) fn history_needs_full_view(
        &self,
        runtime_id: &str,
        id: &str,
    ) -> Result<bool, RuntimeError> {
        Ok(self.conversation_is_present(runtime_id, id)?
            && (!matches!(self.session.active_state, ActiveState::History(_))
                || !self.session.send_queue.is_empty()
                || self.session.send_queue.prepares_context()
                || self.session.compacting
                || self.session.native_controls.submission_pending()))
    }

    fn history_requires_source_validation(
        &self,
        runtime_id: &str,
        id: &str,
    ) -> Result<bool, RuntimeError> {
        let address = self.conversation_read_address(runtime_id, id)?;
        let runtime = self
            .resolve_runtime_address(&address.source_runtime_id)
            .configured_instance()?;
        if runtime.type_id == RuntimeKind::Cohub {
            return Ok(true);
        }
        Ok(!runtime.type_id.uses_acp_client()
            && !self.resolve_runtime_execution(runtime)?.target.is_local())
    }

    pub(crate) fn prepare_submission_history(
        &mut self,
        runtime_id: &str,
        id: &str,
    ) -> Result<ConversationRead, RuntimeError> {
        let address = self.conversation_read_address(runtime_id, id)?;
        let runtime_id = address.source_runtime_id.as_str();
        let refresh = self.submission_requires_fresh_head(runtime_id, id);
        if self.addresses_source(runtime_id, id) && !refresh {
            return Ok(ConversationRead::Present);
        }
        self.require_detached_turn_connection(id, false)?;
        if !refresh
            && let Some(page) = self.delivery.latest_history_page(runtime_id, id)
            && page.source.is_current(self)
            && !self.conversation_links.iter().any(|link| link.id == id)
        {
            let (snapshot, head, usage) = page.seed.as_ref().expect("first page has a seed");
            let snapshot = snapshot.try_clone()?;
            let window = HistoryWindow {
                source: page.source.clone(),
                native_id: head.native_conversation_id.clone(),
                older_pages: Vec::new(),
                seed: None,
                usage: usage.clone(),
                older: page.older.clone(),
                head_cursor: page.older.as_ref().map(|(_, native)| native.clone()),
                settings: head.settings.clone(),
                anchor: head.latest_user_message_id.clone(),
                latest_request: head.latest_request.clone(),
                generation: self.delivery.new_generation(),
            };
            self.install_submission_history(snapshot, None, Some(window))?;
            return Ok(ConversationRead::Present);
        }
        let ConversationRead::Load(mut request) =
            self.prepare_cold_conversation_read(runtime_id, id)?
        else {
            unreachable!("cold history is a worker request");
        };
        request.submission = true;
        request.known_revision = None;
        request.legacy_requests = self.pending_legacy_turn_requests(id);
        Ok(ConversationRead::Load(request))
    }

    pub(crate) fn finish_submission_history(
        &mut self,
        loaded: LoadedConversationHistory,
    ) -> Result<(), RuntimeError> {
        loaded.verify_source(self)?;
        if self.addresses_source(loaded.runtime_id(), loaded.id())
            && !self.submission_requires_fresh_head(loaded.runtime_id(), loaded.id())
        {
            return Ok(());
        }
        if let HistoryParts::Submission(page) = loaded.parts {
            return self.install_loaded_window(page?.ok_or_else(history_read_changed)?);
        }
        let (snapshot, projection, _) = self.finish_loaded_history(loaded)?;
        if let Some(projection) = &projection {
            let index = projection.link.segments.len() - 1;
            projection
                .verify_tail(index, &snapshot.messages)
                .map_err(continuation::SegmentGap::into_error)?;
        }
        self.install_submission_history(snapshot, projection, None)
    }

    pub(super) fn install_submission_history(
        &mut self,
        mut snapshot: HistorySnapshot,
        projection: Option<continuation::LogicalProjection>,
        mut window: Option<HistoryWindow>,
    ) -> Result<(), RuntimeError> {
        self.confirm_legacy_refresh(&mut snapshot);
        let received = if !self.execution_source_is_current() {
            None
        } else if self.session.projected().is_some_and(|previous| {
            previous.conversation.id == snapshot.conversation.id
                && previous.run_state == RunState::Failed
        }) {
            self.owned_native_snapshot()?
        } else {
            self.session
                .resume_history_for(&snapshot)
                .filter(|previous| {
                    previous.run_state == RunState::Failed
                        || previous.executions.records.iter().any(|record| {
                            record.kind == velune_conversation::ExecutionKind::UserTurn
                                && record.outcome.is_none()
                        })
                })
                .map(HistorySnapshot::try_clone)
                .transpose()?
        };
        if let Some(window) = &mut window {
            window.seed = Some(snapshot.try_clone()?);
        }
        self.invalidate_execution()?;
        self.present_history(snapshot, projection);
        self.session.history_window = window;
        if let Some(received) = received {
            self.retain_resume_history(received);
        }
        Ok(())
    }

    pub(super) fn prepare_cold_conversation_read(
        &self,
        runtime_id: &str,
        id: &str,
    ) -> Result<ConversationRead, RuntimeError> {
        let started = std::time::Instant::now();
        let address = self.conversation_read_address(runtime_id, id)?;
        let runtime_id = address.source_runtime_id.as_str();
        let id = address.logical_id.as_str();
        let parts = if let Some(link) = self.conversation_link(id) {
            let parts =
                link.segments
                    .iter()
                    .map(|segment| {
                        let runtime = self
                            .resolve_runtime_address(&segment.runtime_instance_id)
                            .configured_instance()?;
                        if runtime.type_id.uses_acp_client() {
                            let native_id = segment
                                .native_conversation_id
                                .strip_prefix(&format!("{}:", runtime.id))
                                .ok_or_else(|| RuntimeError::invalid("ACP 会话引用"))?;
                            let cwd =
                                segment.cwd.as_deref().map(Path::new).ok_or_else(|| {
                                    RuntimeError::invalid("ACP 会话关联缺少工作目录")
                                })?;
                            self.prepare_acp_history(runtime, native_id, cwd)
                        } else {
                            self.prepare_history_read(
                                &segment.runtime_instance_id,
                                &segment.native_conversation_id,
                            )
                        }
                    })
                    .collect();
            HistoryParts::Linked {
                link: link.clone(),
                parts,
            }
        } else {
            HistoryParts::Native(Ok(self.prepare_history_read(runtime_id, id)?))
        };
        let known_revision = match &parts {
            HistoryParts::Native(Ok(read)) => self.known_history_revision(id, read),
            _ => None,
        };
        tracing::info!(target: "velune_application", event = "conversation_history_read", phase = "prepare", elapsed_ms = started.elapsed().as_millis() as u64);
        Ok(ConversationRead::Load(Box::new(
            ConversationHistoryRequest {
                runtime_id: runtime_id.to_owned(),
                id: id.to_owned(),
                generation: self.history_source_generation(id),
                parts,
                submission: false,
                reopens_projection: false,
                known_revision,
                analytics: Arc::clone(&self.analytics),
                legacy_requests: Default::default(),
            },
        )))
    }

    fn known_history_revision(&self, id: &str, read: &HistoryRead) -> Option<String> {
        match &self.session.active_state {
            ActiveState::History(history)
                if self.session.presents(id) && !self.session.history_requires_reload =>
            {
                history
                    .source_revision
                    .as_ref()
                    .filter(|(source, _)| source == read.source())
                    .map(|(_, revision)| revision.clone())
            }
            _ => None,
        }
    }

    pub(crate) fn finish_conversation_refresh(
        &mut self,
        loaded: LoadedConversationHistory,
    ) -> Result<SnapshotResult, RuntimeError> {
        loaded.verify_source(self)?;
        if self.session.executing()
            || self.session.requires_live_connection()
            || self.session.cohub_observation.is_live()
            || (loaded.validates_external_source()
                && self.history_needs_full_view(loaded.runtime_id(), loaded.id())?)
            || self.detached_turns.contains(loaded.id())
        {
            if !loaded.reopens_projection {
                if let Some(error) = loaded.read_failure() {
                    return Err(RuntimeError::from(error));
                }
                if self.session.history_validation_failure.is_some() {
                    return Err(history_refresh_busy());
                }
            }
            return self.snapshot_result();
        }
        if matches!(loaded.parts, HistoryParts::Unchanged) {
            self.verify_reused_history(&loaded)?;
            return self.snapshot_result();
        }
        if let HistoryParts::Submission(page) = loaded.parts {
            let page = page?.ok_or_else(history_read_changed)?;
            let watch = self.session.source.take();
            let result = self.install_loaded_window(page);
            self.session.source = watch;
            result?;
            self.clear_history_validation();
            return self.snapshot_result();
        }
        let (snapshot, projection, _) = self.finish_loaded_history(loaded)?;
        let control_target = self
            .read_control_target(&snapshot, projection.as_ref())
            .ok()
            .flatten();
        let watch = self.session.source.take();
        let result = self.install_submission_history(snapshot, projection, None);
        self.session.source = watch;
        result?;
        self.clear_history_validation();
        if let Some(target) = control_target {
            self.control_observations.invalidate(&target);
        }
        self.snapshot_result()
    }

    pub(crate) fn finish_conversation_read(
        &mut self,
        loaded: LoadedConversationHistory,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.finish_conversation_read_with_context(loaded)
            .map(|(snapshot, _)| snapshot)
    }

    pub(crate) fn finish_conversation_read_with_context(
        &mut self,
        loaded: LoadedConversationHistory,
    ) -> Result<(SnapshotResult, bool), RuntimeError> {
        let started = std::time::Instant::now();
        loaded.verify_source(self)?;
        if loaded.reopens_projection {
            return self
                .finish_conversation_refresh(loaded)
                .map(|snapshot| (snapshot, true));
        }
        let LoadedConversationHistory {
            runtime_id,
            id,
            parts,
            ..
        } = loaded;
        if let Some(snapshot) = self.read_present_conversation(&runtime_id, &id)? {
            return Ok((snapshot, true));
        }
        let present = self.conversation_is_present(&runtime_id, &id)?;
        if present && self.history_needs_full_view(&runtime_id, &id)? {
            return self.snapshot_result().map(|result| (result, true));
        }
        let (snapshot, projection, reusable) = self.finish_loaded_history_parts(parts)?;
        if present {
            if reusable {
                self.install_submission_history(snapshot, projection, None)?;
            }
            return self.snapshot_result().map(|result| (result, true));
        }

        let previous = self.session.key;
        self.focus_new();
        self.present_history(snapshot, projection);
        let response = self.snapshot_result();
        if !reusable {
            self.session.active_state = ActiveState::Empty;
            self.session.logical_projection = None;
        }
        self.focus_key(previous);
        tracing::info!(target: "velune_application", event = "conversation_history_read", phase = "projection", elapsed_ms = started.elapsed().as_millis() as u64);
        response.map(|result| (result, reusable))
    }

    pub(super) fn finish_loaded_history(
        &self,
        loaded: LoadedConversationHistory,
    ) -> Result<
        (
            HistorySnapshot,
            Option<continuation::LogicalProjection>,
            bool,
        ),
        RuntimeError,
    > {
        loaded.verify_source(self)?;
        self.finish_loaded_history_parts(loaded.parts)
    }

    fn finish_loaded_history_parts(
        &self,
        parts: HistoryParts<Result<LoadedHistory, RuntimeError>, LoadedPage>,
    ) -> Result<
        (
            HistorySnapshot,
            Option<continuation::LogicalProjection>,
            bool,
        ),
        RuntimeError,
    > {
        let (snapshot, projection, reusable) = match parts {
            HistoryParts::Unchanged | HistoryParts::Page(_) | HistoryParts::Submission(_) => {
                unreachable!("window has a separate finish step")
            }
            HistoryParts::Native(part) => (self.finish_history_read(part?)?, None, true),
            HistoryParts::Linked { link, parts } => {
                let mut parts = parts.into_iter();
                let (snapshot, projection) = self.read_link_with(&link, |_| {
                    self.finish_history_read(parts.next().expect("each segment has a read result")?)
                })?;
                let reusable = !projection.has_history_gap(&snapshot.messages);
                (snapshot, Some(projection), reusable)
            }
        };
        Ok((snapshot, projection, reusable))
    }

    fn verify_reused_history(
        &mut self,
        loaded: &LoadedConversationHistory,
    ) -> Result<(), RuntimeError> {
        loaded.verify_source(self)?;
        if self.session.history_requires_reload
            || !self.conversation_is_present(&loaded.runtime_id, &loaded.id)?
        {
            return Err(history_read_changed());
        }
        self.clear_history_validation();
        Ok(())
    }
}
