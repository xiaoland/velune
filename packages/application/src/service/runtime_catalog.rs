use super::*;
use crate::local::model_selection::{
    LoadedRuntimeCatalog, RuntimeCatalogRead, SharedRuntimeCatalog as RuntimeCatalog,
};

#[derive(Clone)]
pub(super) struct RuntimeCatalogReply {
    view: ClientViewId,
    created: u64,
    remote: bool,
    reply: CommandReply,
}

struct CatalogJob {
    completion: mpsc::Sender<Job>,
    read: Box<RuntimeCatalogRead>,
    queued_at: Instant,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

pub(super) struct FinishedCatalog {
    loaded: LoadedRuntimeCatalog,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

pub(super) struct CatalogWorker {
    jobs: mpsc::Sender<CatalogJob>,
    stopped: Arc<AtomicBool>,
}

impl CatalogWorker {
    #[cfg(test)]
    pub(super) fn stop_for_test(&self) {
        self.stopped.store(true, Ordering::Release);
    }

    pub(super) fn start() -> std::io::Result<Self> {
        let (jobs, receiver) = mpsc::channel::<CatalogJob>();
        let stopped = Arc::new(AtomicBool::new(false));
        let receiver = Arc::new(Mutex::new(receiver));
        for worker in 0..2 {
            let receiver = Arc::clone(&receiver);
            let closed = Arc::clone(&stopped);
            std::thread::Builder::new()
                .name(format!("velune-runtime-catalog-{worker}"))
                .spawn(move || {
                    loop {
                        let job = receiver.lock().expect("catalog job queue").recv();
                        let Ok(job) = job else { break };
                        if closed.load(Ordering::Acquire) {
                            break;
                        }
                        let CatalogJob { completion, read, queued_at, dispatch, span } = job;
                        let loaded = tracing::dispatcher::with_default(&dispatch, || {
                            span.in_scope(|| {
                                tracing::info!(target: "velune_application", event = "runtime_catalog_read", phase = "worker_queue", elapsed_ms = queued_at.elapsed().as_millis() as u64);
                                read.load()
                            })
                        });
                        let finished = FinishedCatalog { loaded, dispatch, span };
                        if completion.send(Job::CatalogFinished(Box::new(finished))).is_err() {
                            break;
                        }
                    }
                })?;
        }
        Ok(Self { jobs, stopped })
    }
}

impl Drop for CatalogWorker {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

impl Owner {
    pub(super) fn start_runtime_catalog(
        &mut self,
        view: ClientViewId,
        remote: bool,
        target: RuntimeCatalogTarget<'_>,
        reply: CommandReply,
        completion: mpsc::Sender<Job>,
    ) {
        let RuntimeCatalogTarget {
            runtime_id,
            conversation_id,
            project,
            model_id,
            mode,
        } = target;
        let catalog = self.with_view(&view, remote, |application| {
            application
                .runtime
                .serve(Focus::None, Login::Blocks, |core| {
                    core.prepare_shared_runtime_catalog(
                        runtime_id,
                        conversation_id,
                        project,
                        model_id,
                        mode,
                    )
                })
        });
        let client = |owner: &Self| RuntimeCatalogReply {
            view: view.clone(),
            created: owner.views.incarnation(&view).expect("view was inserted"),
            remote,
            reply: reply.clone(),
        };
        let result = match catalog {
            Ok(RuntimeCatalog::Ready(catalog)) => {
                self.response_for(remote, Response::ReadRuntimeModels(catalog))
            }
            Ok(RuntimeCatalog::Join(catalog)) => {
                let waiter = client(self);
                if let Some(waiters) = self
                    .catalog_flights
                    .get_mut(&catalog.attempt.expect("pending catalog"))
                {
                    waiters.push(waiter);
                    return;
                }
                self.response_for(remote, Response::ReadRuntimeModels(catalog))
            }
            Ok(RuntimeCatalog::Refresh(catalog, read)) => {
                let _ = reply.send(self.response_for(remote, Response::ReadRuntimeModels(catalog)));
                self.queue_runtime_catalog(read, completion);
                return;
            }
            Ok(RuntimeCatalog::Load(read)) => {
                let waiter = client(self);
                self.catalog_flights.insert(read.flight(), vec![waiter]);
                self.queue_runtime_catalog(read, completion);
                return;
            }
            Err(error) => Err(error.into()),
        };
        let _ = reply.send(result);
    }

    pub(in crate::service) fn queue_runtime_catalog(
        &mut self,
        read: Box<RuntimeCatalogRead>,
        completion: mpsc::Sender<Job>,
    ) {
        let job = CatalogJob {
            completion,
            read,
            queued_at: Instant::now(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        };
        let job = if self.catalogs.stopped.load(Ordering::Acquire) {
            job
        } else {
            match self.catalogs.jobs.send(job) {
                Ok(()) => return,
                Err(error) => error.0,
            }
        };
        let failure = Failure::new(
            velune_application_api::FailureClass::Unavailable,
            "模型目录读取服务已停止，请重新连接后再读取",
        )
        .with_code("model_catalog_worker_stopped");
        self.finish_runtime_catalog(FinishedCatalog {
            loaded: job.read.fail(failure),
            dispatch: job.dispatch,
            span: job.span,
        });
    }

    pub(super) fn finish_runtime_catalog(&mut self, finished: FinishedCatalog) {
        let FinishedCatalog {
            loaded,
            dispatch,
            span,
        } = finished;
        let flight = loaded.flight();
        let waiters = self.catalog_flights.remove(&flight).unwrap_or_default();
        tracing::dispatcher::with_default(&dispatch, || {
            span.in_scope(|| self.apply_runtime_catalog(loaded, waiters))
        });
    }

    /// Finishes one read and answers every client that was waiting for it. With nobody
    /// left (a background refresh), the observation is still kept.
    fn apply_runtime_catalog(
        &mut self,
        loaded: LoadedRuntimeCatalog,
        clients: Vec<RuntimeCatalogReply>,
    ) {
        let live = clients
            .iter()
            .find(|client| self.views.is_current(&client.view, client.created))
            .cloned();
        let finished = match &live {
            Some(client) => self.with_view(&client.view, client.remote, |application| {
                application.runtime.finish_observed_catalog(loaded)
            }),
            None => self.application.runtime.finish_observed_catalog(loaded),
        };
        let models = finished.map(|(catalog, _)| catalog).map_err(Failure::from);
        for client in clients {
            let result = if self.views.is_current(&client.view, client.created) {
                models.clone().and_then(|models| {
                    self.response_for(client.remote, Response::ReadRuntimeModels(models))
                })
            } else {
                Err(Failure::new(
                    velune_application_api::FailureClass::Stale,
                    "会话视图已关闭，模型目录读取结果已过期",
                ))
            };
            let _ = client.reply.send(result);
        }
    }
}
