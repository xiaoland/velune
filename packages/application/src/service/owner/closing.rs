use super::*;

use crate::local::shutdown::log_impact;
use velune_application_api::{FailureClass, ShutdownImpact, ShutdownWork, ShutdownWorkKind};

fn shutdown_wait(
    stage: Option<&'static str>,
    blocker: &'static str,
    action: &str,
    work: impl IntoIterator<Item = (String, Option<String>)>,
) -> Option<Failure> {
    let work: BTreeMap<_, _> = work.into_iter().collect();
    if work.is_empty() {
        return None;
    }
    let names = work
        .values()
        .filter_map(|name| name.as_deref())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect::<BTreeSet<_>>();
    let subject = if names.is_empty() {
        String::new()
    } else {
        format!("（{}）", names.into_iter().collect::<Vec<_>>().join("、"))
    };
    let mut failure =
        Failure::new(FailureClass::Busy, format!("{action}{subject}。")).with_code("busy");
    failure.phase = "shutdown".into();
    let ids: Vec<_> = work.into_keys().collect();
    if let Some(stage) = stage {
        tracing::info!(
            target: "velune_application",
            event = "shutdown_blocked",
            stage,
            blocker,
            work_ids = ?ids,
        );
    }
    failure.diagnostics.set_shutdown_work_ids(ids);
    Some(failure)
}

fn combine_blockers(blockers: impl IntoIterator<Item = Failure>) -> Option<Failure> {
    let mut blockers = blockers.into_iter();
    let mut combined = blockers.next()?;
    for blocker in blockers {
        combined.message.push('\n');
        combined.message.push_str(&blocker.message);
        let ids = combined
            .diagnostics
            .shutdown_work_ids()
            .iter()
            .chain(blocker.diagnostics.shutdown_work_ids())
            .cloned()
            .collect::<BTreeSet<_>>();
        combined
            .diagnostics
            .set_shutdown_work_ids(ids.into_iter().collect());
    }
    Some(combined)
}

fn pending_session_operations(
    stage: Option<&'static str>,
    impact: &ShutdownImpact,
) -> Option<Failure> {
    shutdown_wait(
        stage,
        "session_operation",
        "会话操作正在等待回执",
        impact
            .affected_work
            .iter()
            .filter(|work| work.kind == ShutdownWorkKind::PendingOperation)
            .map(|work| (work.id.clone(), work.title.clone())),
    )
}

impl Owner {
    fn shutdown_blocker(&self, stage: Option<&'static str>, restarting: bool) -> Option<Failure> {
        let runtime = &self.application.runtime;
        let title = |id: &str| runtime.shutdown_conversation_title(id);
        let environment_name = |id: &str| runtime.read_agent_runtime(id).ok().map(|env| env.name);
        combine_blockers(
            [
                shutdown_wait(
                    stage,
                    "storage",
                    "正在写入本机状态",
                    self.storage.pending_commits(),
                ),
                shutdown_wait(
                    stage,
                    "history_fork",
                    "正在从历史记录创建分支",
                    self.history_reads
                        .pending_forks()
                        .map(|(id, runtime_id, source)| {
                            (
                                id.to_string(),
                                runtime.shutdown_history_title(runtime_id, source),
                            )
                        }),
                ),
                shutdown_wait(
                    stage,
                    "cohub_write",
                    "正在确认 Cohub 会话修改",
                    self.history_reads
                        .cohub_writes
                        .iter()
                        .map(|id| (id.clone(), title(id))),
                ),
                shutdown_wait(
                    stage,
                    "environment_stop",
                    "正在停止运行环境",
                    runtime.stopping_environment_ids().into_iter().map(|id| {
                        let name = environment_name(&id);
                        (id, name)
                    }),
                ),
                shutdown_wait(
                    stage,
                    "cloudflare_deployment",
                    "Cloudflare 沙箱正在部署",
                    self.cloudflare_jobs
                        .pending_deployment()
                        .map(|(id, name)| (id.to_string(), name)),
                ),
                shutdown_wait(
                    stage,
                    "workspace_mutation",
                    "正在修改运行环境的工作区",
                    self.workspace_jobs
                        .pending_mutations()
                        .map(|(id, runtime_id)| (id.to_string(), environment_name(runtime_id))),
                ),
                (!restarting)
                    .then(|| {
                        shutdown_wait(
                            stage,
                            "execution_reply",
                            "运行时操作正在等待回执",
                            self.execution_replies
                                .pending_operation_ids()
                                .into_iter()
                                .map(|id| {
                                    let name =
                                        title(&id).or_else(|| self.shutdown_handoff_title(&id));
                                    (id, name)
                                }),
                        )
                    })
                    .flatten(),
            ]
            .into_iter()
            .flatten(),
        )
    }

    pub(super) fn assess_shutdown(&mut self) -> ShutdownImpact {
        self.finish_execution_commands();
        let impact = self.shutdown_impact_snapshot(Some("preflight"));
        log_impact("preflight", &impact, impact.blocking_failure.is_some());
        impact
    }

    pub(super) fn publish_shutdown_impact(&mut self) {
        self.shutdown_watches
            .retain(|watch| !watch.reply.is_closed());
        if self.shutdown_watches.is_empty() {
            return;
        }
        // Registrations and completed work share the same owner turn, so a
        // change before the watch was installed is also delivered.
        let impact = self.shutdown_impact_snapshot(None);
        for watch in self
            .shutdown_watches
            .extract_if(.., |watch| watch.previous != impact)
        {
            let _ = watch.reply.send(impact.clone());
        }
    }

    fn shutdown_impact_snapshot(&self, stage: Option<&'static str>) -> ShutdownImpact {
        let mut impact = self.application.shutdown_impact();
        let owner_blocker = self.shutdown_blocker(stage, false);
        impact.blocking_failure = combine_blockers(
            owner_blocker
                .into_iter()
                .chain(pending_session_operations(stage, &impact)),
        );
        for id in self.active_handoff_ids() {
            impact.stopping_work_count += 1;
            impact.affected_work.push(ShutdownWork {
                kind: ShutdownWorkKind::Handoff,
                session: None,
                title: self.shutdown_handoff_title(&id),
                id,
            });
        }
        // Selecting a different conversation can reorder sessions without
        // changing the work that matters to shutdown.
        impact.affected_work.sort_by(|left, right| {
            (&left.id, left.kind as u8, &left.title).cmp(&(
                &right.id,
                right.kind as u8,
                &right.title,
            ))
        });
        impact
    }

    pub(super) fn close_application(
        &mut self,
        mode: ShutdownMode,
        reply: mpsc::Sender<Result<(), Failure>>,
    ) -> bool {
        let deadline = Instant::now() + EXIT_REAP_WINDOW;
        self.finish_execution_commands();
        let result = self.perform_close(mode, deadline);
        self.application.runtime.publish_execution();
        if matches!(mode, ShutdownMode::Restart) {
            self.finish_execution_commands();
        }
        let closed = result.is_ok();
        if closed {
            self.finish_shutdown();
        }
        let failure = result.as_ref().err();
        let code = failure.map(|failure| failure.code.as_str());
        let phase = failure.map(|failure| failure.phase.as_str());
        tracing::info!(
            target: "velune_application",
            event = "shutdown_finished",
            mode = ?mode,
            closed,
            failure_code = code,
            failure_phase = phase,
        );
        let _ = reply.send(result);
        closed
    }

    fn perform_close(&mut self, mode: ShutdownMode, deadline: Instant) -> Result<(), Failure> {
        if let Some(failure) =
            self.shutdown_blocker(Some("close"), matches!(mode, ShutdownMode::Restart))
        {
            return Err(failure);
        }
        if matches!(mode, ShutdownMode::Idle) {
            let handoffs = self.active_handoff_ids().into_iter().map(|id| {
                let title = self.shutdown_handoff_title(&id);
                (id, title)
            });
            if let Some(failure) = shutdown_wait(Some("close"), "handoff", "正在交接会话", handoffs)
            {
                return Err(failure);
            }
        }
        self.wait_for_close_replies(deadline)?;
        match mode {
            ShutdownMode::Idle => self.application.close_until(false, deadline),
            ShutdownMode::Stop => self.application.close_until(true, deadline),
            ShutdownMode::Restart => self
                .application
                .runtime
                .close_stopping_work_for_restart(deadline),
        }
        .map_err(|error| {
            if matches!(error, Error::Busy(_)) {
                let impact = self.application.shutdown_impact();
                let failure = pending_session_operations(Some("close"), &impact).or_else(|| {
                    shutdown_wait(
                        Some("close"),
                        "local_work",
                        "依赖本机的工作正在进行",
                        impact
                            .affected_work
                            .iter()
                            .filter(|work| work.kind != ShutdownWorkKind::QueuedInput)
                            .map(|work| (work.id.clone(), work.title.clone())),
                    )
                });
                if let Some(failure) = failure {
                    return failure;
                }
            }
            Failure::from(error)
        })
    }

    pub(super) fn finish_shutdown(&mut self) {
        self.workspace_jobs.finish_shutdown();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.local_mcp = None;
        }
        self.application.runtime.close_mcp_journal();
    }

    pub(in crate::service) fn finish_after_reaping(
        &mut self,
        cursor: CloseGeneration,
        result: Result<ApplicationReply, Failure>,
        reply: CommandReply,
    ) {
        if result.is_err() {
            let _ = reply.send(result);
            return;
        }
        self.after_reaping(cursor, move |_, reaped| {
            let mut result = result;
            if let Err(failure) = reaped {
                if let Ok(ApplicationReply {
                    response: crate::Response::DeleteConversation(receipt),
                    ..
                }) = &mut result
                {
                    receipt
                        .cleanup_failures
                        .push(crate::conversation_stage_failure("native_cleanup", failure));
                } else {
                    result = Err(failure);
                }
            }
            let _ = reply.send(result);
        });
    }

    pub(in crate::service) fn after_reaping(
        &mut self,
        cursor: CloseGeneration,
        complete: impl FnOnce(&mut Owner, Result<(), Failure>) + Send + 'static,
    ) {
        let pending = self.application.runtime.pending_reaps_after(cursor);
        if pending.is_empty() {
            complete(self, Ok(()));
        } else {
            self.closing_replies.push(ClosingReply {
                pending,
                result: Ok(()),
                complete: Box::new(complete),
            });
        }
    }

    pub(super) fn finish_close_replies(&mut self) {
        for (generation, result) in self.application.runtime.finish_reaps() {
            self.settle_close_reply(generation, result);
        }
    }

    pub(super) fn wait_for_close_replies(&mut self, deadline: Instant) -> Result<(), Error> {
        self.history_reads
            .observe_writer_closures(&self.application.runtime);
        while !self.closing_replies.is_empty() {
            let Some((generation, result)) = self.application.runtime.wait_for_reap(deadline)?
            else {
                break;
            };
            self.settle_close_reply(generation, result);
        }
        Ok(())
    }

    fn settle_close_reply(&mut self, generation: CloseGeneration, result: Result<(), Failure>) {
        for command in &mut self.closing_replies {
            if command.pending.remove(&generation)
                && let Err(error) = &result
            {
                command.result = Err(error.clone());
            }
        }
        let completed = self
            .closing_replies
            .extract_if(.., |command| command.pending.is_empty())
            .collect::<Vec<_>>();
        for command in completed {
            (command.complete)(self, command.result);
        }
    }

    pub(in crate::service) fn waker(&self, event: OwnerEvent) -> Waker {
        Waker::from(self.wakes[&event].clone())
    }

    pub(in crate::service) fn arm(&mut self, event: OwnerEvent, deadline: Option<Instant>) {
        if let Some(deadline) = deadline {
            self.deadlines.insert(event, deadline);
        } else {
            self.deadlines.remove(&event);
        }
    }
}
