use super::owner_events::Background;
use super::*;
use crate::scheduled_tasks::{DispatchReceipt, next_occurrence, now, verify_source};
use crate::{
    ScheduledRun, ScheduledRunPhase as Phase, ScheduledTarget as Target, ScheduledTask,
    ScheduledTaskStatus as Status, ScheduledTasksOperation as Operation, ScheduledTasksState,
};
use std::time::{Duration, Instant};

enum Dispatch {
    Held,
    HeldByExternalState,
    Progressed,
}

pub(super) struct ScheduledHistoryRead {
    run_id: String,
    worker: Background<conversation_history::LoadedConversationHistory>,
}

impl CoreRuntime {
    pub(crate) fn scheduled_tasks(
        &mut self,
        operation: Operation,
    ) -> Result<ScheduledTasksState, RuntimeError> {
        if !matches!(
            operation,
            Operation::List | Operation::PreviewSchedule { .. } | Operation::PreviewImport { .. }
        ) {
            self.signal_owner(OwnerEvent::Scheduled);
        }
        match operation {
            Operation::List => {}
            Operation::Save { task } => {
                self.save_scheduled_task(task)?;
            }
            Operation::SetEnabled {
                id,
                revision,
                enabled,
            } => {
                let mut task = self.scheduled_tasks.checked(&id, revision)?;
                if enabled {
                    task.status = Status::Active;
                    self.validate_scheduled_target(&task)?;
                    self.check_handover(&task)?;
                    self.scheduled_tasks.save(task)?;
                } else {
                    self.scheduled_tasks.pause(task)?;
                }
            }
            Operation::PreviewSchedule {
                rrule,
                time_zone,
                pattern,
            } => {
                return Ok(ScheduledTasksState {
                    schedule_preview: Some(crate::scheduled_tasks::preview(
                        &rrule,
                        &time_zone,
                        pattern,
                        now(),
                    )?),
                    ..Default::default()
                });
            }
            Operation::Delete { id, revision } => {
                let task = self.scheduled_tasks.checked(&id, revision)?;
                self.scheduled_tasks.delete(&task)?;
            }
            Operation::RunNow { id, revision } => {
                let task = self.scheduled_tasks.checked(&id, revision)?;
                self.run_scheduled_task(&task, None)?;
            }
            Operation::PreviewImport {
                source_directory,
                runtime_id,
                time_zone,
            } => {
                self.require_codex_import_target(&runtime_id)?;
                let (preview, issues) = crate::scheduled_tasks::preview_import(
                    Path::new(&source_directory),
                    &runtime_id,
                    &time_zone,
                )?;
                let mut state = self.scheduled_tasks.state()?;
                state.import_preview = preview;
                state.import_issues = issues;
                return Ok(state);
            }
            Operation::Import {
                source_path,
                fingerprint,
                runtime_id,
                time_zone,
                expected_revision,
            } => {
                self.require_codex_import_target(&runtime_id)?;
                let mut task = crate::scheduled_tasks::import_one(
                    Path::new(&source_path),
                    &runtime_id,
                    &time_zone,
                )?;
                if task.source.as_ref().expect("import source").fingerprint != fingerprint {
                    return Err(RuntimeError::invalid("来源已改变，请重新预览"));
                }
                let source_path = &task.source.as_ref().expect("source").path;
                if let Some(current) = self
                    .scheduled_tasks
                    .tasks()?
                    .into_iter()
                    .find(|t| t.source.as_ref().is_some_and(|s| &s.path == source_path))
                {
                    if expected_revision != Some(current.revision) {
                        return Err(RuntimeError::invalid(
                            "Velune 任务已改变，请重新预览并核对覆盖差异",
                        ));
                    }
                    task.id = current.id;
                    task.revision = current.revision + 1;
                } else {
                    if expected_revision.is_some() {
                        return Err(RuntimeError::invalid("原 Velune 任务已删除，请重新预览"));
                    }
                    if self.scheduled_tasks.tasks()?.len() >= 256 {
                        return Err(RuntimeError::invalid("最多保存 256 个定时任务"));
                    }
                    task.id = crate::scheduled_tasks::id()?;
                    task.revision = 1;
                }
                crate::scheduled_tasks::anchor(&mut task)?;
                self.scheduled_tasks.put_task(&task)?;
            }
            Operation::ConfirmHandover { id, revision } => {
                let mut task = self.scheduled_tasks.checked(&id, revision)?;
                verify_source(&task)?;
                task.source
                    .as_mut()
                    .ok_or_else(|| RuntimeError::invalid("此任务没有待交接的来源"))?
                    .handover_confirmed = true;
                task.status = Status::Paused;
                task.revision += 1;
                task.issue =
                    Some("原宿主停用与在途运行处理已由用户确认；核对执行配置后可启用".into());
                self.scheduled_tasks.put_task(&task)?;
            }
        }
        let mut state = self.scheduled_tasks.state()?;
        state.availability = state
            .tasks
            .iter()
            .map(|task| {
                let mut active = task.clone();
                active.status = Status::Active;
                let enable_issue = self
                    .validate_scheduled_target(&active)
                    .and_then(|_| self.check_handover(task))
                    .err()
                    .map(|error| crate::Failure::from(error).into_details().message);
                crate::ScheduledTaskAvailability {
                    task_id: task.id.clone(),
                    run_issue: enable_issue.clone(),
                    enable_issue,
                }
            })
            .collect();
        Ok(state)
    }
    pub(super) fn save_scheduled_task(
        &mut self,
        task: ScheduledTask,
    ) -> Result<ScheduledTask, RuntimeError> {
        self.validate_scheduled_target(&task)?;
        let saved = self.scheduled_tasks.save(task)?;
        self.signal_owner(OwnerEvent::Scheduled);
        Ok(saved)
    }

    pub(super) fn run_scheduled_task(
        &mut self,
        task: &ScheduledTask,
        effect: Option<&str>,
    ) -> Result<Vec<ScheduledRun>, RuntimeError> {
        let mut active = task.clone();
        active.status = Status::Active;
        self.validate_scheduled_target(&active)?;
        self.check_handover(task)?;
        let runs = self.scheduled_tasks.claim_manual(task, now(), effect)?;
        self.schedule_next_check = Some(Instant::now());
        self.signal_owner(OwnerEvent::Scheduled);
        Ok(runs)
    }

    pub(crate) fn require_codex_import_target(&self, runtime_id: &str) -> Result<(), RuntimeError> {
        if !matches!(
            self.resolve_runtime_address(runtime_id)
                .require_configured()?
                .instance()
                .type_id,
            RuntimeKind::Codex166
        ) {
            return Err(RuntimeError::invalid(
                "请先选择对应 CODEX_HOME 的 Codex 运行时",
            ));
        }
        Ok(())
    }
    fn validate_scheduled_target(
        &self,
        task: &ScheduledTask,
    ) -> Result<model_selection::TurnOptions, RuntimeError> {
        let (runtime, _) = self
            .resolve_runtime_address(task.target.runtime_id())
            .require_available()?
            .into_execution();
        let runtime = runtime.instance();
        match &task.target {
            Target::NewConversation {
                working_directories,
                worktree,
                ..
            } => {
                if *worktree {
                    self.agent_files_for_runtime(runtime)?.native()?;
                }
                if working_directories.len() > 32 || (*worktree && working_directories.is_empty()) {
                    return Err(RuntimeError::invalid(
                        "工作树任务需要至少一个 Git 工作目录；最多 32 个目录",
                    ));
                }
                let mut seen = std::collections::BTreeSet::new();
                for cwd in working_directories {
                    if !seen.insert(cwd) {
                        return Err(RuntimeError::invalid("工作目录不能重复"));
                    }
                    self.validate_runtime_cwd(runtime, Path::new(cwd))?;
                }
            }
            Target::ExistingConversation {
                conversation_id, ..
            } if conversation_id.is_empty() => return Err(RuntimeError::invalid("请选择已有会话")),
            _ => {}
        }
        let conversation_id = match &task.target {
            Target::ExistingConversation {
                conversation_id, ..
            } => conversation_id.as_str(),
            Target::NewConversation { .. } => {
                velune_application_api::LocalConversation::LEGACY_NEW_CONVERSATION_ID
            }
        };
        self.resolve_turn_request(
            task.target.runtime_id(),
            conversation_id,
            task.model.as_ref(),
            &crate::ComposedTurn {
                text: task.prompt.clone(),
                effort: task.effort.clone(),
                permission_mode: task.permission_mode.clone(),
                attachments: vec![],
                ignore_daily_limit: false,
            },
        )
    }
    fn check_handover(&self, task: &ScheduledTask) -> Result<(), RuntimeError> {
        verify_source(task)?;
        if task.source.as_ref().is_some_and(|s| !s.handover_confirmed) {
            return Err(RuntimeError::invalid(
                "请先确认原宿主已暂停且在途运行已处理；导入任务不会自动接管执行",
            ));
        }
        Ok(())
    }
    pub(super) fn settle_scheduled_turn(&mut self, outcome: crate::TurnOutcome) -> bool {
        let Some((id, failures_only)) = self.session.scheduled_run.take() else {
            return false;
        };
        self.scheduled_tasks
            .note_turn_result(id, outcome, self.session.executing());
        self.signal_owner(OwnerEvent::Scheduled);
        failures_only && outcome == crate::TurnOutcome::Completed
    }
    #[cfg(test)]
    pub(super) fn advance_scheduled_tasks(&mut self) {
        if self
            .schedule_next_check
            .is_some_and(|at| at > Instant::now())
        {
            return;
        }
        self.advance_scheduled_events();
    }

    pub(crate) fn advance_scheduled_events(&mut self) -> Option<Instant> {
        let focus = self.session.key;
        let result = self.sweep_scheduled_tasks();
        self.focus_key(focus);
        self.schedule_next_check = match result
            .and_then(|external_hold| self.next_scheduled_deadline(external_hold))
        {
            Ok(deadline) => deadline,
            Err(error) => {
                tracing::warn!(target:"velune_application",event="scheduled_task_advance_failed",detail=%error);
                Some(Instant::now() + Duration::from_secs(1))
            }
        };
        self.schedule_next_check
    }

    fn next_scheduled_deadline(
        &mut self,
        external_hold: bool,
    ) -> Result<Option<Instant>, RuntimeError> {
        let tasks = self.scheduled_tasks.tasks()?;
        let runs = self.scheduled_tasks.active_runs()?;
        self.scheduled_runs_pending = runs.iter().any(|run| run.phase == Phase::Waiting);

        let observed_source = tasks
            .iter()
            .any(|task| task.status == Status::Active && task.source.is_some());
        let retry = self.scheduled_tasks.has_pending_updates();
        let instant = Instant::now();
        let wall_now = now();
        Ok(tasks
            .iter()
            .filter(|task| task.status == Status::Active)
            .filter_map(|task| task.next_run_at_unix_ms)
            .filter_map(|at| {
                instant.checked_add(Duration::from_millis(
                    at.saturating_sub(wall_now).max(0) as u64
                ))
            })
            .chain(
                (observed_source || retry || external_hold)
                    .then_some(instant + Duration::from_secs(1)),
            )
            .min())
    }
    fn pause_schedule(
        &mut self,
        task: &ScheduledTask,
        detail: String,
        invalidate_handover: bool,
    ) -> Result<(), RuntimeError> {
        let mut task = task.clone();
        task.status = Status::NeedsConfiguration;
        task.revision += 1;
        task.next_run_at_unix_ms = None;
        task.issue = Some(detail);
        if invalidate_handover && let Some(source) = &mut task.source {
            source.handover_confirmed = false;
        }
        self.scheduled_tasks.put_task(&task)
    }
    fn sweep_scheduled_tasks(&mut self) -> Result<bool, RuntimeError> {
        self.scheduled_tasks.retry_run_updates();
        let mut runs = self.scheduled_tasks.active_runs()?;
        for run in &mut runs {
            if run.phase != Phase::Running || self.scheduled_tasks.has_pending_run_update(&run.id) {
                continue;
            }
            let Some(id) = &run.conversation_id else {
                continue;
            };
            let session = std::iter::once(&self.session)
                .chain(&self.parked)
                .find(|s| s.presents(id));
            if session.is_some_and(|session| {
                session.executing()
                    || session.projected().is_some_and(|snapshot| {
                        snapshot
                            .pending_interactions
                            .iter()
                            .any(|interaction| interaction.blocks_turn())
                    })
            }) {
                continue;
            }
            let unknown_detail = session
                .is_none()
                .then_some("运行会话已关闭；请查看会话结果，未自动重发");
            self.scheduled_tasks
                .settle_inactive_run(run, unknown_detail)?;
        }
        let tasks = self.scheduled_tasks.tasks()?;
        for task in &tasks {
            if task.status != Status::Active {
                continue;
            }
            if let Err(error) = self.validate_scheduled_target(task) {
                self.pause_schedule(task, error.to_string(), false)?;
                continue;
            }
            if let Err(error) = self.check_handover(task) {
                self.pause_schedule(task, error.to_string(), true)?;
                continue;
            }
            if let Some(due) = task.next_run_at_unix_ms.filter(|due| *due <= now()) {
                let next = match next_occurrence(task, now()) {
                    Ok(next) => next,
                    Err(e) => {
                        self.pause_schedule(task, e.to_string(), false)?;
                        continue;
                    }
                };
                self.scheduled_tasks.claim_due(task, due, next)?;
            }
        }
        if self.login_running() {
            return Ok(false);
        }
        let waiting = self.scheduled_tasks.waiting_runs()?;
        if self
            .scheduled_history
            .as_ref()
            .is_some_and(|work| !waiting.iter().any(|run| run.id == work.run_id))
        {
            self.scheduled_history = None;
        }
        let mut external_hold = false;
        for mut run in waiting {
            if runs.iter().any(|r| {
                r.task_id == run.task_id && matches!(r.phase, Phase::Dispatching | Phase::Running)
            }) {
                continue;
            }
            let Some(task) = tasks
                .iter()
                .find(|t| t.id == run.task_id && t.revision == run.definition_revision)
            else {
                run.phase = Phase::Skipped;
                run.detail = Some("任务定义已修改或删除".into());
                self.scheduled_tasks.put_run(&run)?;
                continue;
            };
            if let Target::ExistingConversation {
                conversation_id, ..
            } = &task.target
                && self.scheduled_handoff_blocks_dispatch(conversation_id)
            {
                let detail = "等待用户恢复 Velune 会话控制";
                if run.detail.as_deref() != Some(detail) {
                    run.detail = Some(detail.into());
                    self.scheduled_tasks.put_run(&run)?;
                }
                continue;
            }
            let options = match self.validate_scheduled_target(task).and_then(|options| {
                self.check_handover(task)?;
                Ok(options)
            }) {
                Ok(options) => options,
                Err(error) => {
                    run.phase = Phase::Failed;
                    run.detail = Some(error.to_string());
                    self.scheduled_tasks.put_run(&run)?;
                    continue;
                }
            };
            let dispatch = self.dispatch_scheduled_run(task, &mut run, options)?;
            external_hold |= matches!(dispatch, Dispatch::HeldByExternalState);
            if matches!(dispatch, Dispatch::Progressed) {
                if self
                    .scheduled_tasks
                    .active_runs()?
                    .iter()
                    .any(|waiting| waiting.phase == Phase::Waiting && waiting.id != run.id)
                {
                    self.signal_owner(OwnerEvent::Scheduled);
                }
                break;
            }
        }
        Ok(external_hold)
    }
    fn prepare_scheduled_conversation(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        run_id: &str,
    ) -> Result<bool, RuntimeError> {
        if self
            .scheduled_history
            .as_ref()
            .is_some_and(|read| read.run_id == run_id)
        {
            let Some(loaded) = self
                .scheduled_history
                .as_ref()
                .expect("scheduled read")
                .worker
                .take()
            else {
                return Ok(false);
            };
            self.scheduled_history = None;
            let loaded = loaded.map_err(|_| RuntimeError::invalid("定时任务会话读取已中断"))?;
            self.finish_submission_history(loaded)?;
            return Ok(true);
        }
        use conversation_history::ConversationRead;
        match self.prepare_submission_history(runtime_id, conversation_id)? {
            ConversationRead::Present => Ok(true),
            ConversationRead::Load(request) => {
                if self.scheduled_history.is_none() {
                    let worker = Background::spawn(
                        "velune-scheduled-history",
                        self.owner_waker(OwnerEvent::Scheduled),
                        move || request.load(),
                    )
                    .map_err(|error| RuntimeError::context("定时任务会话读取", error))?;
                    self.scheduled_history = Some(ScheduledHistoryRead {
                        run_id: run_id.into(),
                        worker,
                    });
                }
                Ok(false)
            }
            _ => unreachable!("submission history either loads or is ready"),
        }
    }

    fn dispatch_scheduled_run(
        &mut self,
        task: &ScheduledTask,
        run: &mut ScheduledRun,
        options: model_selection::TurnOptions,
    ) -> Result<Dispatch, RuntimeError> {
        match &task.target {
            Target::ExistingConversation {
                runtime_id,
                conversation_id,
            } => {
                if self.control_transition_pending(runtime_id, conversation_id) {
                    return Ok(Dispatch::Held);
                }
                self.focus_conversation(conversation_id);
                match self.prepare_scheduled_conversation(runtime_id, conversation_id, &run.id) {
                    Ok(true) => {}
                    Ok(false) => return Ok(Dispatch::Held),
                    Err(error) => {
                        run.phase = Phase::Failed;
                        let detail =
                            format!("无法载入目标会话，请核对目标和连接后重新启用：{error}");
                        run.detail = Some(detail.clone());
                        self.scheduled_tasks.put_run(run)?;
                        self.pause_schedule(task, detail, false)?;
                        return Ok(Dispatch::Progressed);
                    }
                }
                let Some(snapshot) = self.submission_context() else {
                    return Ok(Dispatch::Held);
                };
                if self.check_head_handoff(&snapshot).is_err() {
                    let detail = "等待用户恢复 Velune 会话控制";
                    if run.detail.as_deref() != Some(detail) {
                        run.detail = Some(detail.into());
                        self.scheduled_tasks.put_run(run)?;
                    }
                    return Ok(Dispatch::Held);
                }
                if snapshot.input_access == crate::conversation::InputAccess::ReadOnly {
                    run.phase = Phase::Failed;
                    let detail = "目标会话只可阅读；请选择可继续的会话".to_owned();
                    run.detail = Some(detail.clone());
                    self.scheduled_tasks.put_run(run)?;
                    self.pause_schedule(task, detail, false)?;
                    return Ok(Dispatch::Progressed);
                }
                if snapshot.input_access != crate::conversation::InputAccess::Editable
                    || self.session.executing()
                    || snapshot
                        .pending_interactions
                        .iter()
                        .any(|interaction| interaction.blocks_turn())
                {
                    let detail = "等待会话空闲、审批结束或外部客户端释放控制权";
                    if run.detail.as_deref() != Some(detail) {
                        run.detail = Some(detail.into());
                        self.scheduled_tasks.put_run(run)?;
                    }
                    let external = matches!(
                        snapshot.input_access,
                        crate::conversation::InputAccess::CheckingControl
                            | crate::conversation::InputAccess::ExternalController
                            | crate::conversation::InputAccess::ExternalQueue
                            | crate::conversation::InputAccess::ControlUnavailable
                            | crate::conversation::InputAccess::ExternalExecution
                    );
                    return Ok(if external {
                        Dispatch::HeldByExternalState
                    } else {
                        Dispatch::Held
                    });
                }
            }
            Target::NewConversation { .. } => self.focus_new(),
        }
        run.phase = Phase::Dispatching;
        run.detail = None;
        self.scheduled_tasks.put_run(run)?;
        if let Target::NewConversation {
            runtime_id,
            worktree,
            ..
        } = &task.target
        {
            let created = (|| {
                let cwd = if *worktree {
                    Some(self.schedule_worktree(runtime_id, run)?)
                } else {
                    run.cwd.clone()
                };
                run.cwd = cwd.clone();
                self.scheduled_tasks.put_run(run)?;
                self.create_conversation(runtime_id, cwd, options.selection().cloned())?;
                self.record_new_conversation_initiator(
                    velune_conversation::ConversationInitiator::Automation,
                )
            })();
            if let Err(error) = created {
                run.phase = Phase::Failed;
                let detail = error.to_string();
                run.detail = Some(detail.clone());
                self.scheduled_tasks.put_run(run)?;
                self.pause_schedule(task, detail, false)?;
                return Ok(Dispatch::Progressed);
            }
        }
        let snapshot = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("定时任务会话未创建"))?;
        run.conversation_id = Some(snapshot.conversation.id.clone());
        self.scheduled_tasks.put_run(run)?;
        let request = conversations::TurnRequest {
            question_id: None,
            submission_id: None,
            cohub_source: velune_agent_runtime::cohub::CohubPromptSource::PublicApi,
            source_runtime_id: snapshot.conversation.runtime_id.clone(),
            conversation_id: snapshot.conversation.id,
            runtime_id: task.target.runtime_id().into(),
            selection: options.selection().cloned(),
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: task.prompt.clone(),
                attachments: Vec::new(),
                effort: options.effort().map(str::to_owned),
                permission_mode: options.permission_mode().map(str::to_owned),
            },
        };
        self.session.scheduled_run = Some((run.id.clone(), task.notify_only_failures));
        let (sent, ticket, _) = self.dispatch_send(|core| core.send_turn(request));
        if let Some(ticket) = ticket {
            self.session.scheduled_submission = Some(ticket);
        } else {
            self.record_scheduled_dispatch(&run.id, sent.map(|_| ()))?;
        }
        Ok(Dispatch::Progressed)
    }

    pub(super) fn advance_scheduled_submission(&mut self) {
        let Some(ticket) = self.session.scheduled_submission else {
            return;
        };
        let Some(result) = self.execution_results.remove(&ticket) else {
            return;
        };
        self.session.scheduled_submission = None;
        if let Some((run, _)) = &self.session.scheduled_run {
            let run = run.clone();
            if let Err(error) = self.record_scheduled_dispatch(
                &run,
                result.and_then(|result| result.submission_failure().map_or(Ok(()), Err)),
            ) {
                tracing::warn!(target: "velune_application", event = "scheduled_dispatch_record_failed", detail = %error);
            }
        }
    }

    fn record_scheduled_dispatch(
        &mut self,
        run_id: &str,
        sent: Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        let receipt = match sent {
            Ok(_) => DispatchReceipt::Admitted,
            Err(error) if error.delivery_accepted() => DispatchReceipt::Admitted,
            Err(RuntimeError::Contract(failure)) if failure.code == "control_held_elsewhere" => {
                DispatchReceipt::WaitingForControl
            }
            Err(error) => DispatchReceipt::Unconfirmed(format!(
                "派发未能确认：{error}；请检查会话，未自动重发"
            )),
        };
        let admitted = matches!(receipt, DispatchReceipt::Admitted);
        if !admitted {
            self.session.scheduled_run = None;
        }
        let result = self.scheduled_tasks.put_dispatch_result(run_id, receipt);
        if !admitted || result.is_err() {
            self.signal_owner(OwnerEvent::Scheduled);
        }
        result
    }

    fn schedule_worktree(
        &self,
        runtime_id: &str,
        run: &ScheduledRun,
    ) -> Result<String, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .require_configured()?
            .instance();
        let files = self.agent_files_for_runtime(runtime)?;
        let cwd = run
            .cwd
            .as_deref()
            .ok_or_else(|| RuntimeError::invalid("工作树任务缺少仓库目录"))?;
        files.native()?.worktree(self, cwd, &run.id)
    }
}

#[cfg(test)]
mod tests;
