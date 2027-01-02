use super::*;
use crate::local::session::Session;

mod copy;

pub(crate) struct ForkRead(ForkInput);

struct ForkRequest {
    original: ConversationSnapshot,
    message_id: String,
    target: planning::HistoryTarget,
}

enum ForkInput {
    Cohub(Box<CohubForkRead>),
    Translation(Box<super::translation::TranslationWork>),
    Copy(Box<ForkCopyWork>, Box<ForkRequest>),
    Native {
        read: browsing::HistoryRead,
        request: Box<ForkRequest>,
    },
}

pub(crate) struct LoadedFork(ForkOutput);

enum ForkOutput {
    Cohub(LoadedCohubFork),
    Translation(super::translation::LoadedTranslation),
    Copy(
        Box<Result<LoadedForkCopy, NativeForkFailure>>,
        Box<ForkRequest>,
    ),
    Native {
        history: browsing::LoadedHistory,
        request: Box<ForkRequest>,
    },
}

impl ForkRead {
    pub(crate) fn load(self) -> Result<LoadedFork, RuntimeError> {
        let output = match self.0 {
            ForkInput::Cohub(work) => ForkOutput::Cohub(work.load()?),
            ForkInput::Translation(work) => ForkOutput::Translation(work.load()?),
            ForkInput::Copy(work, request) => ForkOutput::Copy(Box::new(work.load()), request),
            ForkInput::Native { read, request } => {
                let history = read.load_with_context(&request.original.conversation.id, None)?;
                ForkOutput::Native { history, request }
            }
        };
        Ok(LoadedFork(output))
    }
}

pub(crate) enum ForkStep {
    Completed(Box<crate::SnapshotResult>),
    Read(ForkRead),
}

impl ForkStep {
    fn completed(result: crate::SnapshotResult) -> Self {
        Self::Completed(Box::new(result))
    }
}

impl LoadedFork {
    pub(crate) fn created_in_worker(&self) -> bool {
        match &self.0 {
            ForkOutput::Cohub(_) => true,
            ForkOutput::Translation(fork) => fork.created_in_worker(),
            ForkOutput::Copy(copy, _) => match copy.as_ref() {
                Ok(_) => true,
                Err(failure) => failure.copied,
            },
            _ => false,
        }
    }
}

struct CohubForkRead {
    source: super::super::runtime_source::RuntimeSourceKey,
    config: velune_agent_runtime::cohub::CohubConfig,
    preparation: super::super::runtime_execution::ExecutionPreparation,
    native_id: String,
    plan: HistoryOperationPlan,
    read: browsing::HistoryRead,
    title: String,
    human_initiated: bool,
}

struct LoadedCohubFork {
    source: super::super::runtime_source::RuntimeSourceKey,
    space_id: String,
    history: super::super::browsing::HistorySnapshot,
    human_initiated: bool,
}

impl CohubForkRead {
    fn load(mut self) -> Result<LoadedCohubFork, RuntimeError> {
        if let Some(key) = self.preparation.prepare()? {
            self.config.resources_directory = key.directory().to_owned();
        }
        let point = self
            .plan
            .target()?
            .resolve_cohub(&self.read.load()?.snapshot)?;
        let (space_id, read) = point
            .copy_cohub(
                &self.config,
                self.source.runtime_id(),
                &self.native_id,
                &self.title,
            )
            .map_err(super::super::native_composition::fork_failure)?;
        Ok(LoadedCohubFork {
            source: self.source,
            space_id,
            history: browsing::HistorySnapshot::from_cohub_fork(read),
            human_initiated: self.human_initiated,
        })
    }
}

pub(super) struct NativeForkFailure {
    pub(super) error: RuntimeError,
    copied: bool,
    safe_to_rebuild: bool,
}
impl NativeForkFailure {
    pub(super) fn can_rebuild(&self) -> bool {
        self.safe_to_rebuild
    }

    fn from_native(error: velune_agent_runtime::native::Error) -> Self {
        let safe_to_rebuild = error.rewind_safe_to_rebuild();
        Self {
            error: super::super::native_composition::fork_failure(error),
            copied: !safe_to_rebuild,
            safe_to_rebuild,
        }
    }

    fn after_copy(error: RuntimeError) -> Self {
        Self {
            error,
            copied: true,
            safe_to_rebuild: false,
        }
    }
}
impl From<RuntimeError> for NativeForkFailure {
    fn from(error: RuntimeError) -> Self {
        Self {
            error,
            copied: false,
            safe_to_rebuild: false,
        }
    }
}

pub(super) struct ForkCopyWork {
    source: runtime_source::RuntimeSourceKey,
    conversation: String,
    copy: ForkCopy,
}

enum ForkCopy {
    Pi {
        config: Box<pi::Config>,
        read: browsing::HistoryRead,
        native_id: String,
        point: NativeHistoryPoint,
        selection: Option<crate::ModelSelection>,
    },
    Codex {
        session: Box<Session>,
        native_id: String,
        cwd: Option<PathBuf>,
        point: NativeHistoryPoint,
    },
    Claude {
        session: Box<Session>,
        point: NativeHistoryPoint,
    },
}

pub(in crate::local) struct LoadedForkCopy {
    source: runtime_source::RuntimeSourceKey,
    conversation: String,
    copy: ForkCopyTarget,
}

enum ForkCopyTarget {
    Pi(Box<browsing::LoadedHistory>, Option<crate::ModelSelection>),
    Adapter(Box<Session>),
}

pub(super) fn fork_source_changed() -> RuntimeError {
    let mut failure = crate::Failure::new(
        crate::FailureClass::Stale,
        "无法在原生历史中确认所选消息，请刷新会话后再分叉。",
    )
    .with_code("fork_source_changed");
    failure.phase = "fork_source_read".into();
    RuntimeError::from(failure)
}

pub(super) fn fork_title(source: &str, existing: &[String]) -> String {
    let (base, first) = source
        .rsplit_once(" (")
        .and_then(|(base, suffix)| {
            suffix
                .strip_suffix(')')
                .and_then(|n| n.parse::<u32>().ok())
                .map(|n| (base, u64::from(n) + 1))
        })
        .unwrap_or((source, 1));
    (first..)
        .map(|n| format!("{base} ({n})"))
        .find(|title| title != source && !existing.contains(title))
        .expect("available fork suffix")
}

impl CoreRuntime {
    pub(in crate::local) fn stamp_forkable_turns(&self, snapshot: &mut ConversationSnapshot) {
        let plans = planning::ForkPlanning::new(self, snapshot);
        let forkable: Vec<_> = snapshot
            .transcript_turns
            .iter()
            .map(|turn| {
                plans
                    .operation(&turn.user_message_id, None, false)
                    .target()
                    .is_ok()
            })
            .collect();
        for (turn, can_fork) in snapshot.transcript_turns.iter_mut().zip(forkable) {
            turn.can_fork = can_fork;
        }
    }

    fn history_fork_plan(
        &self,
        current: &ConversationSnapshot,
        message_id: &str,
    ) -> HistoryOperationPlan {
        let older = self.session.history_window.as_ref().is_some_and(|window| {
            window.older.is_some() && window.source.kind() == RuntimeKind::Cohub
        });
        planning::ForkPlanning::new(self, current).operation(message_id, None, older)
    }

    pub(in crate::local) fn forkable(&self, snapshot: &ConversationSnapshot) -> bool {
        snapshot.transcript_turns.iter().any(|turn| turn.can_fork)
    }

    pub(crate) fn fork_message(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        let mut read = self.prepare_fork(runtime_id, conversation_id, message_id, true)?;
        loop {
            match self.finish_fork(read.load()?)? {
                ForkStep::Completed(result) => return Ok(*result),
                ForkStep::Read(next) => read = next,
            }
        }
    }

    fn fork_snapshot(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> Result<ConversationSnapshot, RuntimeError> {
        self.current_snapshot()
            .filter(|snapshot| {
                snapshot.conversation.id == conversation_id
                    && snapshot.conversation.runtime_id == runtime_id
            })
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))
    }

    fn fork_message_with_history(
        &mut self,
        request: Box<ForkRequest>,
        fresh: browsing::HistorySnapshot,
    ) -> Result<ForkStep, RuntimeError> {
        let original = &request.original;
        let current =
            self.fork_snapshot(&original.conversation.runtime_id, &original.conversation.id)?;
        request
            .target
            .verify_displayed_input(original, &request.message_id, &current)?;
        if let Some(projection) = &self.session.logical_projection
            && let Some((index, segment)) = projection.active_segment(&fresh.conversation.id)
        {
            let source = self
                .owned_native_snapshot()?
                .ok_or_else(fork_source_changed)?;
            projection
                .verify_tail(index, &source.messages)
                .map_err(continuation::SegmentGap::into_error)?;
            continuation::verify_segment(segment, &fresh.messages)
                .map_err(continuation::SegmentGap::into_error)?;
        }
        let kind = self
            .resolve_runtime_address(&fresh.context_runtime_id)
            .configured_instance()?
            .type_id;
        let resolved = request
            .target
            .resolve_fork(original, &request.message_id, &fresh, kind)?;
        if let HistoryOperationPlan::Native(point) = resolved {
            let selection = self.session.model_selection.clone().unwrap_or_else(|| {
                fresh
                    .model_record_key
                    .clone()
                    .map(|model_record_key| crate::ModelSelection::Managed { model_record_key })
            });
            let work = self.prepare_fork_copy(&fresh, point, selection)?;
            return Ok(ForkStep::Read(ForkRead(ForkInput::Copy(
                Box::new(work),
                request,
            ))));
        }
        self.translation_fork_read(request.original, &request.message_id)
            .map(ForkStep::Read)
    }

    fn translation_fork_read(
        &self,
        current: ConversationSnapshot,
        message_id: &str,
    ) -> Result<ForkRead, RuntimeError> {
        let selection = self.session.model_selection.clone().flatten().or_else(|| {
            current
                .model_record_key
                .clone()
                .map(|model_record_key| crate::ModelSelection::Managed { model_record_key })
        });
        let target = current.context_runtime_id.clone();
        let work = self.prepare_translation(
            current,
            message_id,
            &target,
            super::translation::TranslationAction::Fork { selection },
        )?;
        Ok(ForkRead(ForkInput::Translation(Box::new(work))))
    }

    fn next_fork_title(&self, source: &ConversationSnapshot) -> String {
        let mut titles: Vec<String> = self
            .cached_sources()
            .into_iter()
            .map(|item| item.summary.title.display_text().to_owned())
            .collect();
        titles.extend(
            std::iter::once(&self.session)
                .chain(&self.parked)
                .filter_map(|session| session.projected())
                .map(|snapshot| snapshot.conversation.title.display_text().to_owned()),
        );
        fork_title(source.conversation.title.display_text(), &titles)
    }

    pub(crate) fn prepare_fork(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
        human_initiated: bool,
    ) -> Result<ForkRead, RuntimeError> {
        self.ensure_writer_reaped(runtime_id, conversation_id)?;
        let source = self.conversation_source_address(runtime_id, conversation_id)?;
        let runtime_id = source.source_runtime_id.as_str();
        let current = self.fork_snapshot(runtime_id, conversation_id)?;
        let plan = self.history_fork_plan(&current, message_id);
        let target = plan.target()?;
        if self
            .resolve_runtime_address(target.runtime_id())
            .configured_instance()?
            .type_id
            == RuntimeKind::Cohub
        {
            return self
                .prepare_cohub_fork(&current, plan, human_initiated)
                .map(|work| ForkRead(ForkInput::Cohub(Box::new(work))));
        }
        if matches!(plan, HistoryOperationPlan::Rebuild(_)) {
            return self.translation_fork_read(current, message_id);
        }
        let (source_runtime, source_conversation) = target.source_address();
        let read = self.prepare_history_read(source_runtime, source_conversation)?;
        Ok(ForkRead(ForkInput::Native {
            read,
            request: Box::new(ForkRequest {
                original: current,
                message_id: message_id.into(),
                target: target.clone(),
            }),
        }))
    }

    fn prepare_cohub_fork(
        &mut self,
        current: &ConversationSnapshot,
        plan: HistoryOperationPlan,
        human_initiated: bool,
    ) -> Result<CohubForkRead, RuntimeError> {
        let (runtime_id, conversation_id) = plan.target()?.source_address();
        let read = self.prepare_history_read(runtime_id, conversation_id)?;
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .configured_instance()?;
        let native_id = conversation_id
            .strip_prefix(&format!("{runtime_id}:"))
            .ok_or_else(|| RuntimeError::invalid_conversation_id(conversation_id, runtime_id))?;
        let source = self.runtime_source_key(runtime)?;
        let (config, preparation) = self.prepare_cohub_execution(runtime)?;
        Ok(CohubForkRead {
            source,
            config,
            preparation,
            native_id: native_id.into(),
            plan,
            read,
            title: self.next_fork_title(current),
            human_initiated,
        })
    }

    pub(crate) fn finish_fork(&mut self, fork: LoadedFork) -> Result<ForkStep, RuntimeError> {
        match fork.0 {
            ForkOutput::Cohub(fork) => self.finish_cohub_fork(fork).map(ForkStep::completed),
            ForkOutput::Translation(fork) => self.finish_translation(fork).map(ForkStep::completed),
            ForkOutput::Copy(copy, request) => {
                let current = self
                    .current_snapshot()
                    .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
                match *copy {
                    Ok(copy) => {
                        self.open_fork_copy(copy)
                            .map_err(|error| RuntimeError::copy_created_in("fork_open", error))?;
                        self.finish_opened_fork(&request.original)
                            .map(ForkStep::completed)
                            .map_err(|error| RuntimeError::copy_created_in("fork_open", error))
                    }
                    Err(failure) if failure.can_rebuild() => {
                        tracing::warn!(target: "velune_application", event = "conversation_fork_fallback", detail = %failure.error);
                        request.target.verify_displayed_input(
                            &request.original,
                            &request.message_id,
                            &current,
                        )?;
                        self.translation_fork_read(request.original, &request.message_id)
                            .map(ForkStep::Read)
                    }
                    Err(failure) => Err(failure.error),
                }
            }
            ForkOutput::Native { history, request } => {
                let fresh = self.finish_history_read(history)?;
                self.fork_message_with_history(request, fresh)
            }
        }
    }

    fn finish_cohub_fork(
        &mut self,
        fork: LoadedCohubFork,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        use velune_conversation::ConversationInitiator::Human;
        let LoadedCohubFork {
            source,
            space_id,
            history,
            human_initiated,
        } = fork;
        if !source.is_current(self) {
            return Err(RuntimeError::operation_indeterminate(
                "Cohub 已创建分叉，会话来源已改变，请从列表查找分叉",
            ));
        }
        // Cohub can copy the parent's explicit initiator into the child.
        if human_initiated && history.conversation.initiator != Some(Human) {
            self.record_conversation_initiator(&history.conversation.id, Human)
                .map_err(|error| {
                    RuntimeError::operation_indeterminate(format!(
                        "Cohub 已创建分叉 {}，但保存发起身份失败：{error}",
                        history.conversation.id
                    ))
                })?;
        }
        self.register_cohub_fork(source, &space_id, &history.conversation)?;
        self.focus_new();
        self.present_history(history, None);
        self.snapshot_result()
    }

    pub(super) fn finish_opened_fork(
        &mut self,
        source: &ConversationSnapshot,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        let title = self.next_fork_title(source);
        let rename = match &mut self.session.active_state {
            ActiveState::Pi(session) => {
                // Naming is maintenance once the copied transcript is open. The
                // owner processes its native receipt independently of the fork.
                session.set_name(&title).map_err(|error| {
                    session.report_rename_failure(&error);
                    RuntimeError::pi_context("fork_name", "分叉会话命名", error)
                })
            }
            state => state
                .live_mut()
                .ok_or_else(|| RuntimeError::invalid("分叉会话尚不可命名"))
                .and_then(|live| {
                    live.rename(&title)
                        .map_err(|error| RuntimeError::runtime_operation("分叉会话命名", error))
                }),
        };
        if let Err(error) = rename {
            self.report_opened_fork_maintenance("fork_name", error);
        }
        if let Err(error) = self.sync_projection() {
            self.report_opened_fork_maintenance("fork_refresh", error);
        }
        if let Err(error) = self.session.refresh_pending_native_fork() {
            self.report_opened_fork_maintenance("fork_refresh", error);
        }
        let result = self.snapshot_result()?;
        if result
            .snapshot
            .as_ref()
            .is_none_or(|snapshot| snapshot.conversation.id == source.conversation.id)
        {
            return Err(RuntimeError::invalid("分叉会话尚未打开"));
        }
        Ok(result)
    }

    fn report_opened_fork_maintenance(&self, phase: &str, error: RuntimeError) {
        let failure = crate::Failure::from(error);
        let detail = velune_conversation::sanitize_upstream_explanation(
            failure
                .external_message
                .as_deref()
                .unwrap_or(&failure.message),
        );
        let conversation_id = self.session.conversation_id().unwrap_or_default();
        tracing::warn!(target: "velune_application", event = "conversation_fork_maintenance_failed", conversation_id, phase, code = %failure.code, reason = %detail);
        if let Some(telemetry) = &self.telemetry {
            let _ = telemetry.record_problem(
                &self.options.home_directory.to_string_lossy(),
                velune_telemetry::DiagnosticProblem {
                    id: super::super::failure_notice::failure_id(conversation_id, phase),
                    occurred_at_unix_ms: crate::scheduled_tasks::now(),
                    source: "执行会话".into(),
                    detail,
                    code: Some(failure.code.clone()),
                    phase: Some(phase.into()),
                    operation_id: None,
                    peer_id: None,
                    activity_key: None,
                    runtime_id: self
                        .session
                        .projected()
                        .map(|view| view.conversation.runtime_id.clone()),
                    logical_conversation_id_sha256: Some(velune_telemetry::diagnostic_id(
                        conversation_id,
                    )),
                    resolved_at_unix_ms: None,
                    failure_class: failure.class(),
                    title: None,
                    explanation: None,
                    recovery: None,
                    shutdown_work_ids: Vec::new(),
                },
            );
        }
    }

    pub(super) fn name_fork(&mut self, source: &ConversationSnapshot) -> Result<(), RuntimeError> {
        let title = self.next_fork_title(source);
        let rename = match &mut self.session.active_state {
            ActiveState::Pi(session) => session.set_name_confirmed(&title).map_err(Into::into),
            state => state
                .live_mut()
                .ok_or_else(|| RuntimeError::invalid("分叉会话尚不可命名"))?
                .rename(&title),
        };
        rename.map_err(|error| RuntimeError::context("分叉会话命名", error))?;
        self.sync_projection()?;
        self.session.refresh_pending_native_fork()?;
        Ok(())
    }
}
