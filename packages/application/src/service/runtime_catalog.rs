use super::*;
use crate::local::model_selection::{
    LoadedRuntimeCatalog, RuntimeCatalogRead, SharedRuntimeCatalog as RuntimeCatalog,
};
use velune_application_api::RuntimeModelCatalog;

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
    client: Option<RuntimeCatalogReply>,
    queued_at: Instant,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

pub(super) struct FinishedCatalog {
    loaded: LoadedRuntimeCatalog,
    client: Option<RuntimeCatalogReply>,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

pub(super) struct CatalogWorker {
    jobs: mpsc::Sender<CatalogJob>,
    stopped: Arc<AtomicBool>,
}

impl CatalogWorker {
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
                        let CatalogJob { completion, read, client, queued_at, dispatch, span } = job;
                        let loaded = tracing::dispatcher::with_default(&dispatch, || {
                            span.in_scope(|| {
                                tracing::info!(target: "velune_application", event = "runtime_catalog_read", phase = "worker_queue", elapsed_ms = queued_at.elapsed().as_millis() as u64);
                                read.load()
                            })
                        });
                        let finished = FinishedCatalog { loaded, client, dispatch, span };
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
            Ok(RuntimeCatalog::Ready(models, observation)) => self.response_for(
                remote,
                Response::ReadRuntimeModels(RuntimeModelCatalog {
                    models: models.into_parts().0,
                    observed_at_ms: observation.at_ms,
                    refreshing: observation.refreshing,
                    refresh_failure: observation.failed,
                }),
            ),
            Ok(RuntimeCatalog::Failed(failure)) => Err(failure),
            Ok(RuntimeCatalog::Probing(read)) => {
                let result = self.response_for(
                    remote,
                    Response::ReadRuntimeModels(RuntimeModelCatalog {
                        refreshing: true,
                        ..RuntimeModelCatalog::default()
                    }),
                );
                let _ = reply.send(result);
                if let Some(read) = read {
                    let _ = self.start_background_read(read, completion);
                }
                return;
            }
            Ok(RuntimeCatalog::Join(flight)) => {
                let waiter = client(self);
                self.catalog_flights.entry(flight).or_default().push(waiter);
                return;
            }
            Ok(RuntimeCatalog::Refresh(stale, observation, read)) => {
                let result = self.response_for(
                    remote,
                    Response::ReadRuntimeModels(RuntimeModelCatalog {
                        models: stale.into_parts().0,
                        observed_at_ms: observation.at_ms,
                        refreshing: true,
                        refresh_failure: observation.failed,
                    }),
                );
                let _ = reply.send(result);
                let _ = self.start_background_read(read, completion);
                return;
            }
            Ok(RuntimeCatalog::Load(read)) => {
                let waiter = client(self);
                let failed = match read.flight() {
                    Some(flight) => {
                        self.catalog_flights.insert(flight, vec![waiter]);
                        self.queue_runtime_catalog(read, None, completion)
                    }
                    None => self.queue_runtime_catalog(read, Some(waiter), completion),
                };
                match failed {
                    None => return,
                    Some(failure) => Err(failure),
                }
            }
            Err(error) => Err(error.into()),
        };
        let _ = reply.send(result);
    }

    fn start_background_read(
        &mut self,
        read: Box<RuntimeCatalogRead>,
        completion: mpsc::Sender<Job>,
    ) -> Option<Failure> {
        self.queue_runtime_catalog(read, None, completion)
    }

    /// Hands a read to the worker. On a stopped worker the flight is released and its
    /// waiters, if any, get the failure.
    fn queue_runtime_catalog(
        &mut self,
        read: Box<RuntimeCatalogRead>,
        client: Option<RuntimeCatalogReply>,
        completion: mpsc::Sender<Job>,
    ) -> Option<Failure> {
        let flight = read.flight();
        let job = CatalogJob {
            completion,
            read,
            client,
            queued_at: Instant::now(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        };
        if self.catalogs.jobs.send(job).is_ok() {
            return None;
        }
        let failure = Failure::new(
            velune_application_api::FailureClass::Unavailable,
            "模型目录读取服务已停止，请重新连接后再读取",
        )
        .with_code("model_catalog_worker_stopped");
        if let Some(flight) = flight {
            self.application.runtime.end_catalog_flight(flight);
            for waiter in self.catalog_flights.remove(&flight).unwrap_or_default() {
                let _ = waiter.reply.send(Err(failure.clone()));
            }
            return None;
        }
        Some(failure)
    }

    pub(super) fn finish_runtime_catalog(&mut self, finished: FinishedCatalog) {
        let FinishedCatalog {
            loaded,
            client,
            dispatch,
            span,
        } = finished;
        let flight = loaded.flight();
        let waiters = flight
            .and_then(|flight| self.catalog_flights.remove(&flight))
            .unwrap_or_default();
        let clients: Vec<_> = client.into_iter().chain(waiters).collect();
        tracing::dispatcher::with_default(&dispatch, || {
            span.in_scope(|| self.apply_runtime_catalog(loaded, flight, clients))
        });
    }

    /// Finishes one read and answers every client that was waiting for it. With nobody
    /// left (a background refresh), the observation is still kept.
    fn apply_runtime_catalog(
        &mut self,
        loaded: LoadedRuntimeCatalog,
        flight: Option<u64>,
        clients: Vec<RuntimeCatalogReply>,
    ) {
        let live = clients
            .iter()
            .find(|client| self.views.is_current(&client.view, client.created))
            .cloned();
        let remembered = loaded.remembered_as();
        let finished = match &live {
            Some(client) => self.with_view(&client.view, client.remote, |application| {
                application.runtime.finish_observed_catalog(loaded)
            }),
            None => self.application.runtime.finish_observed_catalog(loaded),
        };
        let finished = finished.map_err(Failure::from);
        if clients.is_empty() {
            // Every background refresh ends with one announcement, whether the list
            // changed or not, so clients showing it as refreshing know it is over.
            if let (Err(failure), Some((_, identity))) = (&finished, &remembered) {
                self.application
                    .runtime
                    .record_catalog_failure(identity, failure.clone());
            }
            self.application
                .runtime
                .publish_data_change(velune_application_api::DataTopic::RuntimeModels);
        }
        let models = finished.map(|finished| RuntimeModelCatalog {
            models: finished.models.into_parts().0,
            observed_at_ms: finished.observed_at_ms,
            refreshing: false,
            refresh_failure: None,
        });
        if let Some(flight) = flight {
            self.application.runtime.end_catalog_flight(flight);
        }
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
