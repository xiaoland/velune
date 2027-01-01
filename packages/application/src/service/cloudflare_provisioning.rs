use super::*;
use crate::local::cloudflare_provisioning::{
    CloudflareOutcome, DeployCloudflare, INSPECTION_TIMEOUT, PROBE_TIMEOUT, failure,
};
use std::collections::VecDeque;
use velune_agent_runtime::probe::ProbeBudget;
use velune_application_api::CLOUDFLARE_DEPLOY_TIMEOUT;

#[cfg(test)]
mod tests;

const MAX_BACKGROUND_READS: usize = 8;

pub(super) struct CloudflareJobs {
    deploy: DeployCloudflare,
    next_id: u64,
    reads: BTreeMap<u64, ProbeBudget>,
    deployment: Option<PendingDeployment>,
    waiting: VecDeque<CloudflareRequest>,
}

struct PendingDeployment {
    id: u64,
    budget: ProbeBudget,
    name: Option<String>,
}

impl Default for CloudflareJobs {
    fn default() -> Self {
        Self {
            deploy: velune_agent_runtime::execution::deploy_cloudflare_sandbox,
            next_id: 0,
            reads: BTreeMap::new(),
            deployment: None,
            waiting: VecDeque::new(),
        }
    }
}

impl CloudflareJobs {
    pub(super) fn is_deploying(&self) -> bool {
        self.deployment.is_some()
    }

    pub(super) fn pending_deployment(&self) -> Option<(u64, Option<String>)> {
        self.deployment
            .as_ref()
            .map(|deployment| (deployment.id, deployment.name.clone()))
    }

    pub(super) fn cancel_deployment(&self) {
        if let Some(deployment) = &self.deployment {
            deployment.budget.cancel();
        }
    }
}

impl Drop for CloudflareJobs {
    fn drop(&mut self) {
        self.cancel_deployment();
        for budget in self.reads.values() {
            budget.cancel();
        }
    }
}

struct CloudflareRequest {
    view: ClientViewId,
    view_created: u64,
    remote: bool,
    command: Command,
    cancellation: Option<ProbeCancellation>,
    reply: CommandReply,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

pub(super) struct FinishedCloudflare {
    id: u64,
    outcome: Result<CloudflareOutcome, Failure>,
    remote: bool,
    reply: CommandReply,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

impl Owner {
    pub(super) fn start_cloudflare(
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
        self.admit_cloudflare(CloudflareRequest {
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

    fn admit_cloudflare(&mut self, intent: CloudflareRequest) {
        if !self.views.is_current(&intent.view, intent.view_created) {
            let _ = intent.reply.send(Err(Failure::new(
                FailureClass::Stale,
                "Cloudflare 操作等待期间视图已关闭，请重新打开后再操作",
            )
            .with_code("cloudflare_view_closed")));
            return;
        }
        let deploying = matches!(intent.command, Command::DeployCloudflareSandbox { .. });
        if (deploying && self.cloudflare_jobs.is_deploying())
            || (!deploying && self.cloudflare_jobs.reads.len() >= MAX_BACKGROUND_READS)
        {
            self.cloudflare_jobs.waiting.push_back(intent);
            return;
        }
        let CloudflareRequest {
            view,
            view_created: _,
            remote,
            command,
            cancellation,
            reply,
            dispatch,
            span,
        } = intent;
        tracing::dispatcher::with_default(&dispatch, || {
            span.in_scope(|| {
                if let Err(error) = self.dispatch_cloudflare(
                    view,
                    remote,
                    command,
                    cancellation,
                    reply.clone(),
                    deploying,
                ) {
                    let _ = reply.send(Err(error));
                }
            })
        });
    }

    fn dispatch_cloudflare(
        &mut self,
        view: ClientViewId,
        remote: bool,
        command: Command,
        cancellation: Option<ProbeCancellation>,
        reply: CommandReply,
        deploying: bool,
    ) -> Result<(), Failure> {
        let kind = command.kind();
        let name = match &command {
            Command::DeployCloudflareSandbox { request } => request
                .runtime_name
                .iter()
                .chain(std::iter::once(&request.worker_name))
                .find(|name| !name.trim().is_empty())
                .cloned(),
            _ => None,
        };
        let time_limit = match command {
            Command::DeployCloudflareSandbox { .. } => CLOUDFLARE_DEPLOY_TIMEOUT,
            Command::InspectCloudflareDeployEnvironment => INSPECTION_TIMEOUT,
            _ => PROBE_TIMEOUT,
        };
        let budget = match cancellation {
            Some(flag) => ProbeBudget::with_cancellation(time_limit, flag),
            None => ProbeBudget::new(time_limit),
        };
        if budget.cancelled() {
            return Err(failure(
                FailureClass::Unavailable,
                "cancelled",
                "Cloudflare 操作已取消",
            ));
        }
        let work = self.with_view(&view, remote, |app| app.prepare_cloudflare_command(command))?;
        let jobs = &mut self.cloudflare_jobs;
        let id = jobs.next_id;
        jobs.next_id = jobs.next_id.wrapping_add(1);
        let deploy = jobs.deploy;
        let worker_budget = budget.clone();
        let completion = self.owner_sender.clone();
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        let span = tracing::Span::current();
        std::thread::Builder::new()
            .name("velune-cloudflare".into())
            .spawn(move || {
                let outcome = tracing::dispatcher::with_default(&dispatch, || {
                    span.in_scope(|| {
                        let started = Instant::now();
                        let outcome = work.run(&worker_budget, deploy);
                        if deploying && let Err(error) = &outcome {
                            tracing::warn!(target: "velune_application", event = "cloudflare_deploy_failed",
                                command = ?kind, code = %error.code, error.type = error.class().as_str());
                        }
                        tracing::info!(target: "velune_application", event = "application_command",
                            phase = "cloudflare_worker", command = ?kind,
                            elapsed_ms = started.elapsed().as_millis() as u64);
                        outcome
                    })
                });
                let _ = completion.send(Job::CloudflareFinished(Box::new(FinishedCloudflare {
                    id,
                    outcome,
                    remote,
                    reply,
                    dispatch,
                    span,
                })));
            })
            .map_err(|_| {
                failure(
                    FailureClass::Unavailable,
                    "cloudflare_worker",
                    "无法启动 Cloudflare 后台操作",
                )
            })?;
        if deploying {
            jobs.deployment = Some(PendingDeployment { id, budget, name });
        } else {
            jobs.reads.insert(id, budget);
        }
        Ok(())
    }

    pub(super) fn finish_cloudflare(&mut self, finished: FinishedCloudflare) {
        let FinishedCloudflare {
            id,
            outcome,
            remote,
            reply,
            dispatch,
            span,
        } = finished;
        if self
            .cloudflare_jobs
            .deployment
            .as_ref()
            .is_some_and(|active| active.id == id)
        {
            self.cloudflare_jobs.deployment = None;
        } else {
            self.cloudflare_jobs.reads.remove(&id);
        }
        let result = tracing::dispatcher::with_default(&dispatch, || {
            span.in_scope(|| {
                let response = match outcome? {
                    CloudflareOutcome::Read(response) => *response,
                    CloudflareOutcome::Deployed {
                        outcome,
                        runtime_name,
                        runtime_id,
                    } => {
                        let result = self.application.runtime.save_cloudflare_deployment(
                            outcome,
                            runtime_name,
                            runtime_id,
                        );
                        self.revision.0 = self.revision.0.wrapping_add(1);
                        Response::CloudflareSandboxDeployed(result?)
                    }
                };
                self.response_for(remote, response)
            })
        });
        let _ = reply.send(result);
        for waiting in std::mem::take(&mut self.cloudflare_jobs.waiting) {
            self.admit_cloudflare(waiting);
        }
    }
}
