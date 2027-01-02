mod cache;
mod mcp;
mod pool;
mod process;
mod request;
mod response;
mod run;
pub(crate) mod stream;
mod usage;

use crate::executor::AbortOnDrop;
use crate::translation::{IncomingRequest, PrepareError, PreparedRequest};
pub use pool::{ClaudeCodePool, Continuation};
use request::{request_messages, tool_results};
use run::launch;
pub use run::probe_models;
use std::{path::PathBuf, sync::Arc};
use velune_ai::{
    InvalidContract, NativeCompletion, NativeErrorKind, NativeFailure, NativeProvider,
    NativeRequest, NativeSink, OperationFuture,
};

#[derive(Clone)]
pub struct ClaudeCodeConfig {
    pub executable: PathBuf,
    pub config_dir: Option<PathBuf>,
    pub session: Option<String>,
    pub binding: String,
    pub cache_scope: Option<String>,
}

pub struct ClaudeCode {
    pool: Arc<ClaudeCodePool>,
    config: ClaudeCodeConfig,
}
impl ClaudeCode {
    pub fn prepare_request(input: IncomingRequest) -> Result<PreparedRequest, PrepareError> {
        crate::cli_tools::prepare_request(input)
    }

    pub fn new(
        pool: Arc<ClaudeCodePool>,
        config: ClaudeCodeConfig,
    ) -> Result<Self, InvalidContract> {
        if config.executable.as_os_str().is_empty()
            || config
                .config_dir
                .as_ref()
                .is_some_and(|dir| dir.as_os_str().is_empty())
            || config.binding.is_empty()
            || config.session.as_ref().is_some_and(|s| s.is_empty())
        {
            return Err(InvalidContract(
                "Claude Code executable, binding and explicit session must be nonempty",
            ));
        }
        Ok(Self { pool, config })
    }
}

fn fail(kind: NativeErrorKind, submitted: bool) -> NativeCompletion {
    Err(if submitted {
        NativeFailure::sent(kind, None)
    } else {
        NativeFailure::unsent(kind)
    })
}

impl NativeProvider for ClaudeCode {
    fn send(
        &self,
        request: NativeRequest,
        mut sink: NativeSink,
    ) -> OperationFuture<NativeCompletion> {
        let config = self.config.clone();
        let pool = self.pool.clone();
        let handle = pool.executor.handle.clone();
        let operation = async move {
            if !request.matches_protocol(velune_ai::Protocol::Messages) {
                return fail(NativeErrorKind::InvalidInput, false);
            }
            let body = request.body.into_inner();
            let history = match request_messages(&body) {
                Ok(value) => value,
                Err(kind) => return fail(kind, false),
            };
            if config.session.is_none()
                && body["tool_choice"]["type"] != "none"
                && body["tools"]
                    .as_array()
                    .is_some_and(|tools| !tools.is_empty())
            {
                return fail(NativeErrorKind::Unsupported, false);
            }
            let start = history
                .iter()
                .rposition(|m| m["role"] != "user")
                .map_or(0, |i| i + 1);
            let latest_results = match tool_results(&history[start..]) {
                Ok(value) => value,
                Err(kind) => return fail(kind, false),
            };
            if let Some(session) = &config.session
                && pool
                    .validate_result_ids(
                        session,
                        &latest_results.keys().cloned().collect::<Vec<_>>(),
                    )
                    .is_err()
            {
                return fail(NativeErrorKind::InvalidInput, false);
            }
            if config.session.is_none() && !latest_results.is_empty() {
                return fail(NativeErrorKind::InvalidInput, false);
            }
            let slot = match pool.slot(&config) {
                Ok(value) => value,
                Err(()) => return fail(NativeErrorKind::ProviderFailure, false),
            };
            let mut stop = slot.cancellation();
            if *stop.borrow() {
                return fail(NativeErrorKind::Cancelled, false);
            }
            let mut guard = match slot.run.try_lock() {
                Ok(guard) => guard,
                Err(_) => return fail(NativeErrorKind::InvalidInput, false),
            };
            let previous = guard.take();
            let previous = match previous {
                Some(run) if !run.matches(&body, &history) => {
                    if run.awaiting_tools() {
                        slot.stop();
                        return fail(NativeErrorKind::InvalidInput, true);
                    }
                    None
                }
                run => run,
            };
            let mut run = if let Some(run) = previous {
                run
            } else {
                if !latest_results.is_empty() {
                    return fail(NativeErrorKind::InvalidInput, false);
                }
                let launch = launch(&config, &body, &history, pool.cache.as_ref());
                match tokio::select! {
                    _ = stop.changed() => return fail(NativeErrorKind::Cancelled, false),
                    launched = launch => launched,
                } {
                    Ok(value) => value,
                    Err(kind) => return fail(kind, false),
                }
            };
            let mut lease = slot.lease(run.process.control());
            if *stop.borrow() {
                return fail(NativeErrorKind::Cancelled, true);
            }
            run.submit(&history, &mut stop).await?;
            let mut segment = stream::Segment::new(request.stream, body["model"].clone());
            let (outcome, assistant) = match response::read_segment(
                &mut run,
                &slot,
                &body,
                &mut segment,
                &mut stop,
                &mut sink,
            )
            .await
            {
                Ok(result) => result,
                Err(mut failure) => {
                    failure.submitted = true;
                    return Err(failure);
                }
            };
            let checkpoint = run.record_segment(history, &outcome, assistant).await;
            if *stop.borrow() {
                return fail(NativeErrorKind::Cancelled, true);
            }
            let completion = response::deliver(outcome, &mut segment, &mut sink).await;
            if *stop.borrow() {
                return fail(NativeErrorKind::Cancelled, true);
            }
            if completion.is_ok() {
                run.seal(checkpoint);
                if lease.complete(run.awaiting_tools()).is_err() {
                    return fail(NativeErrorKind::Cancelled, true);
                }
                if config.session.is_some() {
                    *guard = Some(run);
                }
            }
            completion
        };
        Box::pin(async move {
            let mut task = AbortOnDrop(handle.spawn(operation));
            (&mut task.0)
                .await
                .unwrap_or_else(|_| fail(NativeErrorKind::ProviderFailure, true))
        })
    }
}
