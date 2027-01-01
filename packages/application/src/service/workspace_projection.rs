use super::*;
use crate::local::{
    runtime_execution::EnvironmentProbe, working_changes::GitReadKey, workspaces::WorkspaceOutcome,
};
use std::collections::VecDeque;
use velune_agent_runtime::probe::ProbeBudget;
use velune_application_api::FailureClass;

const MAX_BACKGROUND_JOBS: usize = 8;

const GIT_CACHE_TTL: Duration = Duration::from_secs(2);
const MAX_GIT_CACHE: usize = 32;

#[derive(Default)]
pub(super) struct WorkspaceJobs {
    running: BTreeMap<u64, PendingWorkspace>,
    waiting: VecDeque<WorkspaceRequest>,
    git_running: BTreeMap<GitReadKey, u64>,
    git_cache: BTreeMap<GitReadKey, (Instant, Response)>,
}

struct WorkspaceRequest {
    view: ClientViewId,
    view_created: u64,
    remote: bool,
    command: Command,
    cancellation: Option<ProbeCancellation>,
    reply: CommandReply,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

struct PendingWorkspace {
    budget: ProbeBudget,
    mutation_runtime_id: Option<String>,
    worker: std::thread::JoinHandle<()>,
    changing: Option<String>,
    git: Option<GitReadKey>,
    probe: Option<EnvironmentProbe>,
    clients: Vec<(bool, CommandReply)>,
}

impl WorkspaceJobs {
    pub(super) fn len(&self) -> usize {
        self.running.len()
    }

    pub(super) fn cancel(&self) {
        for work in self.running.values() {
            work.budget.cancel();
        }
    }

    pub(super) fn pending_mutations(&self) -> impl Iterator<Item = (u64, &str)> {
        self.running.iter().filter_map(|(&id, work)| {
            work.mutation_runtime_id
                .as_deref()
                .map(|runtime_id| (id, runtime_id))
        })
    }

    pub(super) fn finish_shutdown(&mut self) {
        // Only disposable reads remain once shutdown has passed the owner guard.
        // Wait for their cancellation to reap any helpers before the host exits.
        self.cancel();
        for (_, work) in std::mem::take(&mut self.running) {
            let _ = work.worker.join();
        }
    }
}

impl Drop for WorkspaceJobs {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(super) struct FinishedWorkspace {
    id: u64,
    outcome: Result<WorkspaceOutcome, Failure>,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

impl Owner {
    pub(super) fn start_workspace_work(
        &mut self,
        view: ClientViewId,
        remote: bool,
        command: Command,
        cancellation: Option<ProbeCancellation>,
        reply: CommandReply,
    ) {
        let view_created = self
            .views
            .incarnation(&view)
            .expect("command view retained");
        self.admit_workspace_work(WorkspaceRequest {
            view,
            view_created,
            remote,
            command,
            cancellation,
            reply,
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        });
    }

    fn admit_workspace_work(&mut self, request: WorkspaceRequest) {
        if !self.views.is_current(&request.view, request.view_created) {
            let _ = request.reply.send(Err(Failure::new(
                FailureClass::Stale,
                "工作区操作等待期间视图已关闭，请重新打开后再操作",
            )
            .with_code("workspace_view_closed")));
            return;
        }
        let dispatch = request.dispatch.clone();
        let span = request.span.clone();
        let reply = request.reply.clone();
        tracing::dispatcher::with_default(&dispatch, || {
            span.in_scope(|| {
                if let Err(error) = self.dispatch_workspace_work(request) {
                    let _ = reply.send(Err(error));
                }
            })
        });
    }

    fn dispatch_workspace_work(&mut self, request: WorkspaceRequest) -> Result<(), Failure> {
        let WorkspaceRequest {
            view,
            view_created,
            remote,
            command,
            cancellation,
            reply,
            dispatch,
            span,
        } = request;
        let kind = command.kind();
        let timeout = command
            .background_timeout()
            .expect("workspace command has a background timeout");
        let login = if matches!(
            &command,
            Command::RunRuntimeCommand { .. }
                | Command::IdentifyAgentRuntime { .. }
                | Command::ProbeAgentRuntime { .. }
                | Command::ProbeAgentRuntimeDraft { .. }
                | Command::ListAgentRuntimes
                | Command::ReadAgentRuntime { .. }
        ) {
            Login::Allows
        } else {
            Login::Blocks
        };
        let at_capacity = self.workspace_jobs.len() >= MAX_BACKGROUND_JOBS;
        let potentially_conflicting = self
            .workspace_jobs
            .running
            .values()
            .any(|active| active.changing.is_some());
        let deferred = (at_capacity || potentially_conflicting).then(|| command.clone());
        let work = self.with_view(&view, remote, |application| {
            if matches!(
                &command,
                Command::ReadTranscriptFile { .. } | Command::ReadAttachment { .. }
            ) {
                return application
                    .prepare_transcript_read(command, remote)
                    .map(crate::local::workspaces::WorkspaceWork::transcript_file)
                    .map_err(Failure::from);
            }
            application
                .runtime
                .serve(Focus::None, login, |core| {
                    core.prepare_workspace_work(command).map_err(Into::into)
                })
                .map_err(Failure::from)
        })?;
        let git = work.git_read().cloned();
        if let Some(read) = &git {
            let now = Instant::now();
            self.workspace_jobs
                .git_cache
                .retain(|_, (expires, _)| now < *expires);
            if let Some((_, response)) = self.workspace_jobs.git_cache.get(read) {
                let response = response.clone();
                let _ = reply.send(self.response_for(remote, response));
                return Ok(());
            }
            if let Some(id) = self.workspace_jobs.git_running.get(read) {
                self.workspace_jobs
                    .running
                    .get_mut(id)
                    .expect("registered Git job")
                    .clients
                    .push((remote, reply));
                return Ok(());
            }
        }
        let probe = work.environment_probe().cloned();
        if let Some(probe) = &probe
            && let Some(pending) = self.workspace_jobs.running.values_mut().find(|pending| {
                pending
                    .probe
                    .as_ref()
                    .is_some_and(|active| active.can_share(probe))
            })
        {
            pending.clients.push((remote, reply));
            return Ok(());
        }
        let changing = work.changing_projections_for().map(str::to_owned);
        let conflicts = changing.is_some()
            && self
                .workspace_jobs
                .running
                .values()
                .any(|active| active.changing == changing);
        if at_capacity || conflicts {
            self.workspace_jobs.waiting.push_back(WorkspaceRequest {
                view,
                view_created,
                remote,
                command: deferred.expect("waiting workspace command"),
                cancellation,
                reply,
                dispatch,
                span,
            });
            return Ok(());
        }
        let budget = match cancellation.filter(|_| git.is_none() && probe.is_none()) {
            Some(flag) => ProbeBudget::with_cancellation(timeout, flag),
            None => ProbeBudget::new(timeout),
        };
        if budget.cancelled() {
            return Err(Failure::new(
                FailureClass::Unavailable,
                "运行环境工作区操作已取消",
            ));
        }
        self.sequence = self.sequence.wrapping_add(1);
        let id = self.sequence;
        let worker_budget = budget.clone();
        let mutation_runtime_id = work.mutation_runtime_id().map(str::to_owned);
        let completion = self.owner_sender.clone();
        let worker = std::thread::Builder::new()
            .name("velune-workspace".into())
            .spawn(move || {
                let outcome = tracing::dispatcher::with_default(&dispatch, || {
                    span.in_scope(|| {
                        let started = Instant::now();
                        let outcome = work.run(&worker_budget);
                        tracing::info!(target: "velune_application", event = "application_command",
                            phase = "workspace_worker", command = ?kind,
                            elapsed_ms = started.elapsed().as_millis() as u64);
                        outcome
                    })
                });
                let _ = completion.send(Job::WorkspaceFinished(Box::new(FinishedWorkspace {
                    id,
                    outcome,
                    dispatch,
                    span,
                })));
            })
            .map_err(|_| {
                Failure::new(FailureClass::Unavailable, "无法启动运行环境工作区后台操作")
            })?;
        if let Some(read) = &git {
            self.workspace_jobs.git_running.insert(read.clone(), id);
        }
        self.workspace_jobs.running.insert(
            id,
            PendingWorkspace {
                budget,
                mutation_runtime_id,
                worker,
                changing,
                git,
                probe,
                clients: vec![(remote, reply)],
            },
        );
        Ok(())
    }

    pub(super) fn finish_workspace_work(&mut self, finished: FinishedWorkspace) {
        let FinishedWorkspace {
            id,
            outcome,
            dispatch,
            span,
        } = finished;
        let Some(work) = self.workspace_jobs.running.remove(&id) else {
            return;
        };
        if let Some(read) = work.git {
            self.workspace_jobs.git_running.remove(&read);
            if let Ok(WorkspaceOutcome::Reply(response)) = &outcome
                && self.workspace_jobs.git_cache.len() < MAX_GIT_CACHE
            {
                self.workspace_jobs.git_cache.insert(
                    read,
                    (Instant::now() + GIT_CACHE_TTL, response.as_ref().clone()),
                );
            }
        }
        let result = tracing::dispatcher::with_default(&dispatch, || {
            span.in_scope(|| {
                let generation = self.application.runtime.runtime_workspace_generation();
                let result = self.application.runtime.finish_workspace_work(outcome?);
                if result.as_ref().is_ok_and(|(_, changed)| *changed)
                    || self.application.runtime.runtime_workspace_generation() != generation
                {
                    self.revision.0 = self.revision.0.wrapping_add(1);
                }
                result.map(|(response, _)| response)
            })
        });
        for (remote, reply) in work.clients {
            let result = result
                .clone()
                .and_then(|response| self.response_for(remote, response));
            let _ = reply.send(result);
        }
        for request in std::mem::take(&mut self.workspace_jobs.waiting) {
            self.admit_workspace_work(request);
        }
    }
}
