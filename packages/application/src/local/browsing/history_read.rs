use super::*;

mod pages;

#[derive(Clone)]
pub(in crate::local) struct HistoryRead {
    source: runtime_source::RuntimeSourceKey,
    preparation: Box<runtime_execution::ExecutionPreparation>,
    summary: Option<SharedSummary>,
    native_id: String,
    acp_cwd: Option<PathBuf>,
    pi_context: Option<String>,
    created_pi_file: bool,
}

#[derive(Debug)]
pub(in crate::local) struct HistorySnapshot {
    pub(in crate::local) snapshot: Box<ConversationSnapshot>,
    pub(in crate::local) retention: DataRetention,
    pub(in crate::local) read_state_receipt: Option<Arc<Retained<NativeReadState>>>,
    pub(in crate::local) details_pending: bool,
    pub(in crate::local) legacy_codex: bool,
    pub(in crate::local) cohub_resume:
        Option<Arc<velune_agent_runtime::cohub::history::CohubResumeBasis>>,
    pub(in crate::local) source_revision: Option<(runtime_source::RuntimeSourceKey, String)>,
}
fn empty_history_snapshot(summary: ConversationSummary) -> ConversationSnapshot {
    ConversationSnapshot {
        retained_reply_ids: Vec::new(),
        work_notification_ids: Vec::new(),
        revision: 1,
        context_runtime_id: summary.runtime_id.clone(),
        conversation: summary,
        resource_id: None,
        model_record_key: None,
        run_state: RunState::Idle,
        messages: Vec::new(),
        executions: Default::default(),
        transcript_turns: Vec::new(),
        transcript_items: Vec::new(),
        transcript_outline: Vec::new(),
        transcript_message_identities: Vec::new(),
        message_identity_confirmations: Vec::new(),
        pending_interactions: Vec::new(),
        follow_up: Default::default(),
        sub_agents: Vec::new(),
        collaborators: Vec::new(),
        actions: ConversationActions {
            input_access: Default::default(),
            can_send: false,
            can_cancel: false,
            can_switch: true,
        },
    }
}

fn apply_cohub_history(
    snapshot: &mut ConversationSnapshot,
    read: velune_agent_runtime::cohub::CohubHistoryRead,
) -> bool {
    let history = read.history;
    snapshot.conversation.native_read_state = history.native_read_state;
    snapshot.conversation.cwd = history.cwd;
    snapshot.messages = history.messages;
    snapshot.executions = history.executions;
    snapshot.pending_interactions = history.pending_interactions;
    snapshot.follow_up.can_resume = history.can_resume;
    snapshot.follow_up.queue = read.queued_messages;
    snapshot.run_state = read.run_state;
    snapshot.actions.can_cancel =
        matches!(snapshot.run_state, RunState::Running | RunState::Stopping);
    read.details_pending
}

impl HistorySnapshot {
    pub(in crate::local) fn from_cohub_fork(
        read: Retained<velune_agent_runtime::cohub::CohubHistoryRead>,
    ) -> Self {
        let basis = Arc::new(read.resume_basis.clone());
        let mut view = Self::from_retained(read.map(|read| {
            let mut snapshot = empty_history_snapshot(read.summary.clone());
            apply_cohub_history(&mut snapshot, read);
            Self::set_native_input(&mut snapshot, true);
            snapshot
        }));
        view.cohub_resume = Some(basis);
        view
    }

    fn set_native_input(snapshot: &mut ConversationSnapshot, available: bool) {
        snapshot.actions.can_send =
            available && snapshot.conversation.parent_conversation_id.is_none();
    }

    pub(in crate::local) fn detach_execution(&mut self, can_continue: bool) {
        Self::set_native_input(&mut self.snapshot, can_continue);
        self.actions.input_access = Default::default();
        self.actions.can_cancel = false;
        if matches!(self.run_state, RunState::Running | RunState::Stopping) {
            self.run_state = RunState::Failed;
            self.executions.finish(None);
        }
        self.pending_interactions
            .retain(|interaction| !interaction.requires_live_reply());
    }

    pub(in crate::local) fn into_retained(self) -> Retained<ConversationSnapshot> {
        let mut retention = self.retention;
        if let Some(receipt) = self.read_state_receipt {
            retention = retention.merge(receipt.share_read_state().into_parts().1);
        }
        Retained::from_parts(*self.snapshot, retention)
    }

    pub(super) fn keep_read_state(&mut self, receipt: Arc<Retained<NativeReadState>>) {
        self.snapshot.conversation.native_read_state = Some(receipt.as_ref().as_ref().clone());
        self.read_state_receipt = Some(receipt);
        self.snapshot.revision = self.snapshot.revision.saturating_add(1);
    }
    pub(in crate::local) fn try_clone(&self) -> Result<Self, RuntimeError> {
        let retention = self
            .retention
            .try_clone()
            .map_err(|error| RuntimeError::context("history retained-data credit", error))?;
        Ok(Self {
            snapshot: self.snapshot.clone(),
            retention,
            read_state_receipt: self.read_state_receipt.clone(),
            details_pending: self.details_pending,
            legacy_codex: self.legacy_codex,
            cohub_resume: self.cohub_resume.clone(),
            source_revision: self.source_revision.clone(),
        })
    }
    pub(in crate::local) fn from_retained(snapshot: Retained<ConversationSnapshot>) -> Self {
        let (snapshot, retention) = snapshot.into_parts();
        Self {
            snapshot: Box::new(snapshot),
            retention,
            read_state_receipt: None,
            details_pending: false,
            legacy_codex: false,
            cohub_resume: None,
            source_revision: None,
        }
    }
}
impl From<Retained<ConversationSnapshot>> for HistorySnapshot {
    fn from(snapshot: Retained<ConversationSnapshot>) -> Self {
        Self::from_retained(snapshot)
    }
}
impl From<ConversationSnapshot> for HistorySnapshot {
    fn from(snapshot: ConversationSnapshot) -> Self {
        Self {
            snapshot: Box::new(snapshot),
            retention: DataRetention::default(),
            read_state_receipt: None,
            details_pending: false,
            legacy_codex: false,
            cohub_resume: None,
            source_revision: None,
        }
    }
}
impl std::ops::Deref for HistorySnapshot {
    type Target = ConversationSnapshot;
    fn deref(&self) -> &Self::Target {
        &self.snapshot
    }
}
impl std::ops::DerefMut for HistorySnapshot {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.snapshot
    }
}

pub(in crate::local) struct LoadedHistory {
    pub(super) source: runtime_source::RuntimeSourceKey,
    prepared_resources: Option<runtime_execution::RemoteResourcesKey>,
    pub(in crate::local) snapshot: HistorySnapshot,
    acp_capabilities: Option<crate::AcpCapabilities>,
    pub(in crate::local) native_turns: Vec<(String, Option<crate::TurnOutcome>)>,
}

impl LoadedHistory {
    pub(in crate::local) fn source(&self) -> &runtime_source::RuntimeSourceKey {
        &self.source
    }

    pub(in crate::local) fn reader(&self) -> std::borrow::Cow<'_, runtime_source::Reader> {
        self.source
            .reader()
            .with_prepared_resources(self.prepared_resources.as_ref())
    }
}

#[cfg(test)]
impl LoadedHistory {
    pub(super) fn from_fixture(
        source: runtime_source::RuntimeSourceKey,
        snapshot: HistorySnapshot,
    ) -> Self {
        Self {
            source,
            snapshot,
            prepared_resources: None,
            acp_capabilities: None,
            native_turns: Vec::new(),
        }
    }
}

pub(in crate::local) fn history_read_changed() -> RuntimeError {
    let mut failure = crate::Failure::new(
        crate::FailureClass::Stale,
        "读取期间会话来源已改变，请重新打开",
    )
    .with_code("history_source_changed");
    failure.phase = "history_read".into();
    RuntimeError::from(failure)
}

impl HistoryRead {
    pub(in crate::local) fn source(&self) -> &runtime_source::RuntimeSourceKey {
        &self.source
    }

    #[cfg(test)]
    pub(super) fn has_summary(&self) -> bool {
        self.summary.is_some()
    }

    pub(in crate::local) fn load(self) -> Result<LoadedHistory, RuntimeError> {
        let logical_id = self.native_id.clone();
        self.load_with_context(&logical_id, None)
    }

    pub(in crate::local) fn with_native_id(mut self, native_id: String) -> Self {
        self.native_id = native_id;
        self.summary = None;
        self.created_pi_file = matches!(self.source.reader(), runtime_source::Reader::Pi(_));
        self
    }

    pub(in crate::local) fn load_with_context(
        self,
        logical_id: &str,
        segment_index: Option<usize>,
    ) -> Result<LoadedHistory, RuntimeError> {
        self.load_projected(logical_id, segment_index, false, false, None)?
            .ok_or_else(history_read_changed)
    }

    pub(in crate::local) fn load_for_submission(
        self,
        logical_id: &str,
    ) -> Result<LoadedHistory, RuntimeError> {
        self.load_projected(logical_id, Some(0), false, true, None)?
            .ok_or_else(history_read_changed)
    }

    pub(in crate::local) fn load_for_trajectory(self) -> Result<HistorySnapshot, RuntimeError> {
        let id = self.native_id.clone();
        Ok(self
            .load_projected(&id, None, true, false, None)?
            .ok_or_else(history_read_changed)?
            .snapshot)
    }

    pub(in crate::local) fn revalidate(
        self,
        id: &str,
        known_revision: &str,
    ) -> Result<Option<LoadedHistory>, RuntimeError> {
        self.load_projected(id, Some(0), false, false, Some(known_revision))
    }

    fn load_projected(
        self,
        logical_id: &str,
        segment_index: Option<usize>,
        trajectory: bool,
        for_submission: bool,
        known_revision: Option<&str>,
    ) -> Result<Option<LoadedHistory>, RuntimeError> {
        let started = std::time::Instant::now();
        let runtime_type = self.source.kind();
        let runtime_id = self.source.runtime_id().to_owned();
        let identity = diagnostic_session_identity(runtime_type, logical_id, &self.native_id);
        tracing::info!(
            target: "velune_application",
            event = "runtime_history_read_started",
            phase = "native_read",
            runtime_id = %runtime_id,
            runtime_type = %runtime_type,
            logical_conversation_id_sha256 = %identity.logical_conversation_id_sha256,
            logical_session_id = %identity.logical_session_id,
            native_identity_sha256 = %identity.native_identity_sha256,
            native_session_id = %identity.native_session_id,
            segment_index,
        );
        let result = self.load_native(trajectory, for_submission, known_revision);
        if let Err(error) = &result {
            let code = match error {
                RuntimeError::History(cause, _) => Some(cause.code()),
                _ => None,
            };
            tracing::warn!(target: "velune_application", event = "runtime_history_read_failed",
                phase = "native_read", runtime_id = %runtime_id, runtime_type = %runtime_type,
                logical_conversation_id_sha256 = %identity.logical_conversation_id_sha256, native_identity_sha256 = %identity.native_identity_sha256,
                error.type = error.class().as_str(), code, segment_index, item_count = 0u64, detail = %error);
        }
        tracing::info!(
            target: "velune_application",
            event = "runtime_history_read",
            phase = "native_read",
            runtime_id = %runtime_id,
            runtime_type = %runtime_type,
            logical_conversation_id_sha256 = %identity.logical_conversation_id_sha256,
            logical_session_id = %identity.logical_session_id,
            native_identity_sha256 = %identity.native_identity_sha256,
            native_session_id = %identity.native_session_id,
            segment_index,
            elapsed_ms = started.elapsed().as_millis() as u64,
            success = result.is_ok(),
            item_count = result.as_ref().ok().and_then(|loaded| loaded.as_ref()).map(|loaded| loaded.snapshot.snapshot.messages.len() as u64),
            unchanged = matches!(&result, Ok(None)),
        );
        result
    }

    fn load_native(
        self,
        trajectory: bool,
        for_submission: bool,
        known_revision: Option<&str>,
    ) -> Result<Option<LoadedHistory>, RuntimeError> {
        use runtime_source::Reader;
        let Self {
            source,
            preparation,
            summary,
            native_id,
            acp_cwd,
            pi_context,
            created_pi_file,
        } = self;
        let prepared_resources = preparation.prepare()?;
        let runtime_id = source.runtime_id();
        let reader = source
            .reader()
            .with_prepared_resources(prepared_resources.as_ref());
        let reader = reader.as_ref();
        let mut pi_history = None;
        let mut native_history = None;
        let mut cohub_history = None;
        let mut cohub_resume = None;
        let mut details_pending = false;
        let mut source_revision = None;
        let mut retention = DataRetention::default();
        let pi_location = match reader {
            Reader::Pi(config) => Some(pi_location::PiLocation::resolve(
                config, runtime_id, &native_id,
            )?),
            _ => None,
        };
        let summary = summary
            .filter(|_| {
                !matches!(reader, Reader::Pi(_))
                    || (!trajectory && history::pi_session_id(&native_id).is_none())
            })
            .map(SharedSummary::into_retained)
            .transpose()?
            .map(|summary| {
                let (summary, guard) = summary.into_parts();
                retention = std::mem::take(&mut retention).merge(guard);
                summary
            });
        let summary = match (summary, reader) {
            (Some(summary), _) => Some(summary),
            (None, _) if acp_cwd.is_some() => None,
            (None, Reader::Cohub(config)) => {
                let (read, guard) =
                    velune_agent_runtime::cohub::read_session(config, runtime_id, &native_id)
                        .map_err(|error| RuntimeError::context("Cohub 会话历史读取", error))?
                        .into_parts();
                retention = retention.merge(guard);
                let summary = read.summary.clone();
                cohub_history = Some(read);
                Some(summary)
            }
            (None, Reader::Pi(config)) => {
                let location = pi_location
                    .as_ref()
                    .expect("Pi reader resolved its location");
                let read = if trajectory {
                    history::read_pi_for_trajectory(config, location.path()).map(Some)
                } else {
                    history::read_pi_with_summary(config, location.path(), known_revision)
                };
                let Some(read) = read.map_err(|error| {
                    RuntimeError::context(pi_context.as_deref().unwrap_or("Pi 历史读取"), error)
                })?
                else {
                    return Ok(None);
                };
                let (summary, saved) = read.value;
                source_revision = read.revision;
                location.check_sdk_id(summary.session_id.as_deref())?;
                pi_history = Some(saved);
                let id = if created_pi_file {
                    history::pi_reference(runtime_id, summary.session_id.as_deref(), &summary.path)
                } else {
                    format!("{runtime_id}:{native_id}")
                };
                Some(pi_history_summary(
                    runtime_id,
                    id,
                    summary,
                    &location.references(runtime_id),
                ))
            }
            (None, Reader::Native(config))
                if config.kind == velune_agent_runtime::version::RuntimeKind::Codex166 =>
            {
                let Some(read) = history::read_codex_history_observed(
                    config,
                    runtime_id,
                    &native_id,
                    known_revision,
                )?
                else {
                    return Ok(None);
                };
                let (read, guard) = read.into_parts();
                let (summary, saved) = read.value;
                source_revision = read.revision;
                retention = retention.merge(guard);
                native_history = Some(saved);
                Some(summary)
            }
            (None, Reader::Native(config))
                if matches!(config.kind, RuntimeKind::ClaudeCode | RuntimeKind::DeepSeek) =>
            {
                let Some(read) = history::read_bridge_with_summary(
                    config,
                    runtime_id,
                    &native_id,
                    known_revision,
                )?
                else {
                    return Ok(None);
                };
                let (read, guard) = read.into_parts();
                let (summary, saved) = read.value;
                source_revision = read.revision;
                retention = retention.merge(guard);
                native_history = Some(saved);
                Some(summary)
            }
            (None, _) => {
                let (summary, guard) =
                    load_history_summary(reader, runtime_id, &native_id)?.into_parts();
                retention = retention.merge(guard);
                Some(summary)
            }
        };
        if let Reader::Acp(config) = reader {
            let cwd = acp_cwd
                .as_deref()
                .or_else(|| {
                    summary
                        .as_ref()
                        .and_then(|summary| summary.cwd.as_deref())
                        .map(Path::new)
                })
                .ok_or_else(|| RuntimeError::invalid("ACP 会话列表缺少工作目录"))?;
            let head = if for_submission {
                summary.as_ref().map(|summary| {
                    let mut snapshot = empty_history_snapshot(summary.clone());
                    HistorySnapshot::set_native_input(&mut snapshot, true);
                    Retained::from_parts(snapshot, retention)
                })
            } else {
                None
            };
            let (snapshot, capabilities) = super::acp_composition::load_acp_history(
                config.clone(),
                runtime_id,
                &native_id,
                cwd,
                head,
            )?;
            return Ok(Some(LoadedHistory {
                source,
                prepared_resources,
                snapshot: HistorySnapshot::from_retained(snapshot),
                acp_capabilities: Some(capabilities),
                native_turns: Vec::new(),
            }));
        }

        let summary = summary.expect("native history resolves source membership before reading");
        let mut snapshot = empty_history_snapshot(summary);
        let mut native_turns = Vec::new();
        let mut legacy_codex = false;
        match reader {
            Reader::Pi(config) => {
                let saved = match pi_history {
                    Some(saved) => saved,
                    None => pi_session_helper(
                        config,
                        pi_location.as_ref().expect("Pi reader location").path(),
                    )
                    .map_err(|error| {
                        RuntimeError::context(pi_context.as_deref().unwrap_or("Pi 历史读取"), error)
                    })?,
                };
                let mut projection = PiProjection::new(snapshot.conversation.clone());
                projection.replace_history_at(&config.execution, &saved);
                let projected = projection.snapshot.expect("history projection");
                snapshot.messages = projected.messages;
                snapshot.retained_reply_ids = projected.retained_reply_ids;
                snapshot.work_notification_ids = projected.work_notification_ids;
                snapshot.executions = projected.executions;
                snapshot.follow_up.can_resume = projected.follow_up.can_resume;
                snapshot.sub_agents = projected.sub_agents;
                snapshot.conversation.cwd = saved["cwd"].as_str().map(str::to_owned);
                let marker = &saved["virtualState"];
                if marker["provider"] == "velune" || marker["provider"] == "velune-gateway" {
                    snapshot.model_record_key = marker["state"]["modelRecordKey"]
                        .as_str()
                        .map(str::to_owned);
                }
            }
            Reader::Native(config) => {
                let read = match native_history {
                    Some(saved) => saved,
                    None => {
                        let (read, guard) =
                            history::read(config, runtime_id, &native_id)?.into_parts();
                        retention = retention.merge(guard);
                        read
                    }
                };
                snapshot.conversation.native_read_state = read.native_read_state;
                snapshot.conversation.cwd = read.cwd;
                snapshot.messages = read.messages;
                snapshot.executions = read.executions;
                snapshot.pending_interactions = read.pending_interactions;
                snapshot.follow_up.can_resume = read.can_resume;
                native_turns = read.native_turns;
                legacy_codex = read.legacy_codex;
            }
            Reader::Cohub(config) => {
                let read = match cohub_history {
                    Some(saved) => saved,
                    None => {
                        let (read, guard) = velune_agent_runtime::cohub::read_session(
                            config, runtime_id, &native_id,
                        )
                        .map_err(|error| RuntimeError::context("Cohub 会话历史读取", error))?
                        .into_parts();
                        retention = retention.merge(guard);
                        read
                    }
                };
                cohub_resume = Some(Arc::new(read.resume_basis.clone()));
                details_pending = apply_cohub_history(&mut snapshot, read);
            }
            Reader::Acp(_) => unreachable!("ACP history has its own snapshot"),
        }
        if snapshot.conversation.initiator.is_none() && !matches!(reader, Reader::Cohub(_)) {
            snapshot.conversation.initiator =
                velune_conversation::ConversationInitiator::from_history_start(&snapshot.messages);
        }
        HistorySnapshot::set_native_input(&mut snapshot, true);
        let source_revision = source_revision
            .filter(|_| reader.requires_history_validation())
            .map(|revision| (source.clone(), revision));
        Ok(Some(LoadedHistory {
            source,
            prepared_resources,
            snapshot: HistorySnapshot {
                snapshot: Box::new(snapshot),
                retention,
                read_state_receipt: None,
                details_pending,
                legacy_codex,
                cohub_resume,
                source_revision,
            },
            acp_capabilities: None,
            native_turns,
        }))
    }
}

impl CoreRuntime {
    pub(in crate::local) fn read_history(
        &self,
        runtime_id: &str,
        id: &str,
    ) -> Result<HistorySnapshot, RuntimeError> {
        self.finish_history_read(
            self.prepare_history_read(runtime_id, id)?
                .load_with_context(id, None)?,
        )
    }

    pub(in crate::local) fn prepare_history_read(
        &self,
        runtime_id: &str,
        id: &str,
    ) -> Result<HistoryRead, RuntimeError> {
        let address = self.conversation_source_address(runtime_id, id)?;
        let runtime_id = address.source_runtime_id.as_str();
        self.resolve_runtime_address(runtime_id)
            .require_available()?;
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .require_configured()?
            .instance();
        let native_id = id
            .strip_prefix(&format!("{runtime_id}:"))
            .filter(|s| !s.is_empty())
            .ok_or_else(|| RuntimeError::invalid_conversation_id(id, runtime_id))?;
        let source = self.runtime_source_key(runtime)?;
        let preparation = self.history_preparation(runtime, source.reader())?;
        Ok(HistoryRead {
            preparation: Box::new(preparation),
            summary: (!matches!(runtime.type_id, RuntimeKind::Codex166 | RuntimeKind::Cohub)
                && !(reads_lazily(runtime) && source.reader().requires_history_validation()))
            .then(|| self.listed_summary(runtime, id))
            .flatten(),
            source,
            native_id: native_id.to_owned(),
            acp_cwd: None,
            pi_context: (runtime.type_id == RuntimeKind::Pi).then(|| runtime_context(runtime)),
            created_pi_file: false,
        })
    }

    pub(in crate::local) fn prepare_acp_history(
        &self,
        runtime: &RuntimeInstance,
        native_id: &str,
        cwd: &Path,
    ) -> Result<HistoryRead, RuntimeError> {
        self.resolve_runtime_address(&runtime.id)
            .require_available()?;
        let source = self.runtime_source_key(runtime)?;
        let preparation = self.runtime_preparation(runtime)?;
        Ok(HistoryRead {
            source,
            preparation: Box::new(preparation),
            summary: None,
            native_id: native_id.to_owned(),
            acp_cwd: Some(cwd.to_owned()),
            pi_context: None,
            created_pi_file: false,
        })
    }

    pub(in crate::local) fn finish_history_read(
        &self,
        loaded: LoadedHistory,
    ) -> Result<HistorySnapshot, RuntimeError> {
        let LoadedHistory {
            source,
            prepared_resources,
            mut snapshot,
            acp_capabilities,
            native_turns: _,
        } = loaded;
        if !source.is_current(self) {
            return Err(history_read_changed());
        }
        if let Some(key) = prepared_resources {
            self.prepared_remote_resources.borrow_mut().insert(key);
        }
        let runtime = self
            .resolve_runtime_address(source.runtime_id())
            .configured_instance()?;
        if let Some(capabilities) = acp_capabilities {
            self.acp_capability_cache
                .borrow_mut()
                .insert(runtime.id.clone(), capabilities);
        }
        if snapshot
            .model_record_key
            .as_deref()
            .is_some_and(|key| self.validate_session_model(runtime, key).is_err())
        {
            snapshot.model_record_key = None;
        }
        self.observe_file_origin(&snapshot.conversation.id, || {
            self.agent_files_for_runtime(runtime)
        });
        Ok(snapshot)
    }
}
