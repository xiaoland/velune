use super::*;

pub(super) struct ApplicationHandler {
    application: ApplicationService,
    _runtime: Arc<RemoteRuntime>,
    transcripts: Arc<VeluneTranscriptCache>,
}
impl ApplicationHandler {
    pub(super) fn new(application: ApplicationService, runtime: Arc<RemoteRuntime>) -> Self {
        Self {
            application,
            _runtime: runtime,
            transcripts: Arc::default(),
        }
    }
}

impl velune_remote::Handler for ApplicationHandler {
    #[cfg(feature = "external-control")]
    fn agent_mcp(
        &self,
        peer: String,
        caller: String,
        operation: serde_json::Value,
    ) -> velune_remote::McpFuture<'_> {
        Box::pin(self.application.call_peer_mcp(peer, caller, operation))
    }

    fn execute(
        &self,
        context: velune_remote::RequestContext,
        mut command: Command,
    ) -> velune_remote::HandlerFuture<'_> {
        let application = self.application.clone();
        let transcripts = self.transcripts.clone();
        Box::pin(async move {
            let dispatch = tracing::dispatcher::get_default(Clone::clone);
            let span = tracing::Span::current();
            tokio::task::spawn_blocking(move || {
                tracing::dispatcher::with_default(&dispatch, || {
                    span.in_scope(|| {
                        let view = ClientViewId(format!("{}:{}", context.peer_id, context.view.0));
                        let exchange = if transcript::tracks(&command) {
                            Some(transcript::Exchange::prepare(
                                &*transcripts.lock().map_err(|_| transcript_unavailable())?,
                                &transcript::View::Host(view.clone()),
                                &mut command,
                                false,
                            ))
                        } else {
                            None
                        };
                        let receipt = transcript::Receipt::prepare(&command, || {
                            transcript::View::Host(view.clone())
                        });
                        let mut reply =
                            application.execute_checked(view, context.execution, command)?;
                        if let Some(exchange) = exchange {
                            reply.response = exchange
                                .encode(
                                    &mut *transcripts
                                        .lock()
                                        .map_err(|_| transcript_unavailable())?,
                                    reply.response,
                                )
                                .ok_or_else(transcript_unavailable)?;
                        }
                        if let Some(receipt) = receipt {
                            receipt.record(&transcripts, &reply.response);
                        }
                        reply.host_clock_unix_ms = Some(super::cache_clock::now_unix_ms());
                        Ok(reply)
                    })
                })
            })
            .await
            .map_err(|_| transcript_unavailable())?
        })
    }
}

fn transcript_unavailable() -> Failure {
    Failure::new(
        velune_application_api::FailureClass::Unavailable,
        "执行端核心不可用",
    )
}
