//! Catalog subprocesses can wait on remote runtimes without occupying history workers.

use super::*;
use crate::local::model_selection::{LoadedRuntimeCatalog, RuntimeCatalog, RuntimeCatalogRead};

struct RuntimeCatalogReply {
    view: ClientViewId,
    created: u64,
    remote: bool,
    reply: CommandReply,
}

struct CatalogJob {
    completion: mpsc::Sender<Job>,
    read: Box<RuntimeCatalogRead>,
    client: RuntimeCatalogReply,
    queued_at: Instant,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

pub(super) struct FinishedCatalog {
    loaded: LoadedRuntimeCatalog,
    client: RuntimeCatalogReply,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

pub(super) struct CatalogWorker {
    jobs: mpsc::SyncSender<CatalogJob>,
    stopped: Arc<AtomicBool>,
}

impl CatalogWorker {
    pub(super) fn start() -> std::io::Result<Self> {
        let (jobs, receiver) = mpsc::sync_channel::<CatalogJob>(8);
        let stopped = Arc::new(AtomicBool::new(false));
        let closed = stopped.clone();
        std::thread::Builder::new()
            .name("velune-runtime-catalog".into())
            .spawn(move || {
                for job in receiver {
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
        runtime_id: &str,
        reply: CommandReply,
        completion: mpsc::Sender<Job>,
    ) {
        let catalog = self.with_view(&view, remote, |application| {
            application
                .runtime
                .serve(Focus::None, Login::Blocks, |core| {
                    core.prepare_runtime_catalog(runtime_id)
                })
        });
        let result = match catalog {
            Ok(RuntimeCatalog::Ready(models)) => {
                self.response_for(remote, Response::ReadRuntimeModels(models.into_parts().0))
            }
            Ok(RuntimeCatalog::Load(read)) => {
                let created = self.views[&view].created;
                let client = RuntimeCatalogReply {
                    view,
                    created,
                    remote,
                    reply: reply.clone(),
                };
                let job = CatalogJob {
                    completion,
                    read,
                    client,
                    queued_at: Instant::now(),
                    dispatch: tracing::dispatcher::get_default(Clone::clone),
                    span: tracing::Span::current(),
                };
                if self.catalogs.jobs.try_send(job).is_ok() {
                    return;
                }
                Err(Failure::new(
                    FailureKind::Unavailable,
                    "模型目录读取繁忙，请重试",
                ))
            }
            Err(error) => Err(error.into()),
        };
        let _ = reply.send(result);
    }

    pub(super) fn finish_runtime_catalog(&mut self, finished: FinishedCatalog) {
        let FinishedCatalog {
            loaded,
            client,
            dispatch,
            span,
        } = finished;
        let result = tracing::dispatcher::with_default(&dispatch, || {
            span.in_scope(|| self.apply_runtime_catalog(loaded, &client))
        });
        let _ = client.reply.send(result);
    }

    fn apply_runtime_catalog(
        &mut self,
        loaded: LoadedRuntimeCatalog,
        client: &RuntimeCatalogReply,
    ) -> Result<ApplicationReply, Failure> {
        if self
            .views
            .get(&client.view)
            .is_some_and(|view| view.created == client.created)
        {
            self.with_view(&client.view, client.remote, |application| {
                application.runtime.finish_runtime_catalog(loaded)
            })
            .map_err(Failure::from)
            .and_then(|models| {
                self.response_for(
                    client.remote,
                    Response::ReadRuntimeModels(models.into_parts().0),
                )
            })
        } else {
            Err(Failure::new(
                FailureKind::Conflict,
                "会话视图已关闭，模型目录读取结果已过期",
            ))
        }
    }
}
