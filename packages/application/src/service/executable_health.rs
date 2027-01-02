use super::*;
use crate::local::executable_health::{
    BackgroundProbeBatch, ExecutableObservation, ExecutableProbe,
};
use velune_application_api::ExecutableField;

const HOST_PROBE_SLOTS: usize = 2;

pub(super) struct InFlightCheck {
    id: u64,
    probe: ExecutableProbe,
    recipients: Vec<ExecutableProbe>,
    pending: Option<PendingCheck>,
}

struct PendingCheck {
    enqueued: Instant,
    batch: Arc<BackgroundProbeBatch>,
}

pub(super) fn saved_harness(command: &Command) -> Option<&str> {
    match command {
        Command::UpsertRuntime { runtime }
        | Command::UpsertRuntimeWithExecution { runtime, .. }
        | Command::UpsertAcpRuntime { runtime, .. } => Some(&runtime.id),
        Command::UpsertAgentHarness { harness } => Some(&harness.id),
        _ => None,
    }
}

impl Owner {
    pub(super) fn start_executable_refresh(&mut self) {
        let batch = Arc::new(BackgroundProbeBatch::default());
        for probe in self.application.runtime.executable_probes() {
            self.queue_executable_check(probe, batch.clone());
        }
        self.drive_executable_checks();
    }

    pub(super) fn refresh_list_and_executables(
        &mut self,
        view: ClientViewId,
        remote: bool,
        reply: CommandReply,
        completion: mpsc::Sender<Job>,
    ) {
        self.start_executable_refresh();
        if self.application.runtime.has_enabled_executable_search()
            && let Some(created) = self.views.incarnation(&view)
        {
            self.pending_search_views
                .retain(|(view, created, _)| self.views.is_current(view, *created));
            let pending = (view.clone(), created, remote);
            if !self.pending_search_views.contains(&pending) {
                self.pending_search_views.push(pending);
            }
        }
        self.start_list_refresh(view, remote, reply, completion);
    }

    fn queue_executable_check(&mut self, probe: ExecutableProbe, batch: Arc<BackgroundProbeBatch>) {
        if let Some(check) = self
            .executable_checks
            .iter_mut()
            .find(|check| check.probe.same_check(&probe))
        {
            if !check
                .recipients
                .iter()
                .any(|other| other.runtime_id() == probe.runtime_id())
            {
                check.recipients.push(probe);
            }
            return;
        }
        let id = self.executable_check_id;
        self.executable_check_id = id.wrapping_add(1);
        self.executable_checks.push(InFlightCheck {
            id,
            probe: probe.clone(),
            recipients: vec![probe],
            pending: Some(PendingCheck {
                enqueued: Instant::now(),
                batch,
            }),
        });
    }

    fn drive_executable_checks(&mut self) {
        let mut running_on_host = self
            .executable_checks
            .iter()
            .filter(|check| check.pending.is_none() && check.probe.runs_on_host())
            .count();
        let mut index = 0;
        while index < self.executable_checks.len() {
            let check = &mut self.executable_checks[index];
            let on_host = check.probe.runs_on_host();
            if on_host && running_on_host >= HOST_PROBE_SLOTS {
                index += 1;
                continue;
            }
            let Some(pending) = check.pending.take() else {
                index += 1;
                continue;
            };
            let job = check.probe.clone();
            let id = check.id;
            let sender = self.owner_sender.clone();
            let dispatch = tracing::dispatcher::get_default(Clone::clone);
            let worker = std::thread::Builder::new()
                .name("velune-executable-probe".into())
                .spawn(move || {
                    let observation = tracing::dispatcher::with_default(&dispatch, || {
                        job.background_check(&pending.batch, pending.enqueued)
                    });
                    let _ = sender.send(Job::ExecutableContinuation(Box::new(move |owner| {
                        owner.finish_executable_check(id, observation);
                    })));
                });
            match worker {
                Ok(_) => {
                    running_on_host += usize::from(on_host);
                    index += 1;
                }
                Err(error) => {
                    tracing::warn!(%error, "could not start executable health worker");
                    self.executable_checks.remove(index);
                }
            }
        }
    }

    fn finish_executable_check(&mut self, id: u64, observation: ExecutableObservation) {
        let Some(index) = self
            .executable_checks
            .iter()
            .position(|check| check.id == id)
        else {
            return;
        };
        let check = self.executable_checks.remove(index);
        self.drive_executable_checks();
        let observations = check
            .recipients
            .into_iter()
            .map(|probe| probe.use_observation(&observation))
            .collect();
        if self.application.runtime.observe_executables(observations) {
            self.list_feed.advance();
            self.signal(crate::local::OwnerEvent::Changes);
            for (view, created, remote) in std::mem::take(&mut self.pending_search_views) {
                if self.views.is_current(&view, created) {
                    let (reply, _) = mpsc::channel();
                    self.start_list_refresh(view, remote, reply.into(), self.owner_sender.clone());
                }
            }
        }
    }

    pub(super) fn finish_harness_save(
        &mut self,
        id: String,
        result: Result<ApplicationReply, Failure>,
        reply: CommandReply,
    ) {
        if let Ok(result) = &result
            && let Some(update) = runtime_update(&result.response)
            && let Some(runtime) = update.runtime_instances.iter().find(|runtime| {
                runtime.id == id
                    && update
                        .runtime_availability
                        .get(&runtime.id)
                        .is_none_or(|availability| availability.execution_enabled)
            })
            && let Ok(probe) = self
                .application
                .runtime
                .executable_probe_for_published(runtime)
        {
            self.queue_executable_check(probe, Arc::default());
            self.drive_executable_checks();
        }
        let _ = reply.send(result);
    }

    pub(super) fn redetect_executable(
        &self,
        runtime: &crate::config::RuntimeInstance,
        field: ExecutableField,
        reply: CommandReply,
    ) {
        let probe = match self
            .application
            .runtime
            .executable_probe_for_published(runtime)
        {
            Ok(probe) => probe,
            Err(error) => {
                let _ = reply.send(Err(Failure::from(error)));
                return;
            }
        };
        let revision = self.revision;
        let worker_reply = reply.clone();
        if let Err(error) = self.configuration_worker.schedule(Box::new(move || {
            let _ = worker_reply.send(
                probe
                    .candidates(field)
                    .map(|items| ApplicationReply {
                        revision,
                        response: Response::RedetectRuntimeExecutable(items),
                        host_clock_unix_ms: None,
                    })
                    .map_err(Failure::from),
            );
        })) {
            let _ = reply.send(Err(Failure::new(FailureClass::Unavailable, error.message)));
        }
    }
}

fn runtime_update(response: &Response) -> Option<&crate::RuntimeUpdate> {
    match response {
        Response::UpsertRuntime(update)
        | Response::UpsertRuntimeWithExecution(update)
        | Response::UpsertAcpRuntime(update)
        | Response::UpsertAgentHarness(update) => Some(update),
        _ => None,
    }
}
