mod acp;
mod mcp;
mod messages;
mod pool;
mod process;

use crate::executor::AbortOnDrop;
use crate::translation::{IncomingRequest, PrepareError, PreparedRequest};
pub use acp::{Model, probe_models, probe_selection};
pub use pool::AcpPool;
use std::{process::Command, sync::Arc, time::Duration};
use velune_ai::{
    InvalidContract, NativeCompletion, NativeErrorKind as Error, NativeFailure, NativeProvider,
    NativeRequest, NativeSink, OperationFuture,
};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const SEGMENT_TIMEOUT: Duration = Duration::from_secs(1800);

pub trait Launch: Send + Sync {
    fn prepare(
        &self,
        loopback_mcp: String,
        system: String,
    ) -> OperationFuture<Result<Process, Error>>;
}

/// The configured launcher supplies its own extensions. ACP never dispatches
/// on executable names, server banners or text from model output.
#[derive(Default)]
pub struct SessionProfile {
    pub session: Option<serde_json::Value>,
    pub server: Option<serde_json::Value>,
    pub effort_option: Option<&'static str>,
    pub supports_mid_turn_prompts: Option<fn(&serde_json::Value) -> bool>,
    pub classify_error: Option<fn(&serde_json::Value) -> Option<Error>>,
}

impl SessionProfile {
    pub fn antigravity(system: &str) -> Self {
        use serde_json::json;
        Self {
            session: (!system.is_empty())
                .then(|| json!({"antigravity":{"systemPrompt":{"append":system}}})),
            server: Some(json!({"antigravity":{"forceAllToolsEager":true}})),
            ..Self::default()
        }
    }
}

pub struct Process {
    pub profile: SessionProfile,
    pub command: Command,
    pub input_prefix: Vec<u8>,
    pub cwd: String,
    pub mcp_endpoint: String,
    pub guard: Option<Box<dyn Send>>,
}

#[derive(Clone)]
pub struct AcpConfig {
    pub launch: Arc<dyn Launch>,
    pub session: Option<String>,
    pub binding: String,
}

pub struct AcpProvider {
    pool: Arc<AcpPool>,
    config: AcpConfig,
}

impl AcpProvider {
    pub fn prepare_request(input: IncomingRequest) -> Result<PreparedRequest, PrepareError> {
        crate::cli_tools::prepare_request(input)
    }

    pub fn new(pool: Arc<AcpPool>, config: AcpConfig) -> Result<Self, InvalidContract> {
        if config.binding.is_empty() || config.session.as_ref().is_some_and(String::is_empty) {
            return Err(InvalidContract(
                "ACP binding and explicit session must be nonempty",
            ));
        }
        Ok(Self { pool, config })
    }
}

impl NativeProvider for AcpProvider {
    fn send(&self, request: NativeRequest, sink: NativeSink) -> OperationFuture<NativeCompletion> {
        let config = self.config.clone();
        let pool = self.pool.clone();
        let handle = pool.executor.handle.clone();
        Box::pin(async move {
            let mut task = AbortOnDrop(handle.spawn(execute(pool, config, request, sink)));
            (&mut task.0)
                .await
                .unwrap_or_else(|_| Err(NativeFailure::sent(Error::ProviderFailure, None)))
        })
    }
}

async fn execute(
    pool: Arc<AcpPool>,
    config: AcpConfig,
    request: NativeRequest,
    mut sink: NativeSink,
) -> NativeCompletion {
    let input = messages::Request::parse(request.body.into_inner(), request.model.as_str())
        .map_err(NativeFailure::unsent)?;
    if config.session.is_none() && !input.tools.is_empty() {
        return Err(NativeFailure::unsent(Error::Unsupported));
    }

    let mut lease = pool.claim(&config, &input)?;
    let mut stop = lease.stop();
    let (mut run, previous, prompt) = if let Some((pending, result)) = lease.previous.take() {
        (
            pending.run,
            Some((pending.prompt_id, pending.call.reply, result)),
            Vec::new(),
        )
    } else {
        let prompt = input.prompt().map_err(NativeFailure::unsent)?;
        let start = acp::Run::start(
            config.launch.as_ref(),
            input.tools.clone(),
            &input.system,
            &input.model,
            input.effort.as_deref(),
            prompt.iter().any(|block| block["type"] == "image"),
        );
        let run = tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => return Err(lease.failure(Error::Cancelled)),
            run = tokio::time::timeout(STARTUP_TIMEOUT, start) => {
                run.map_err(|_| NativeFailure::unsent(Error::Timeout))??
            }
        };
        (run, None, prompt)
    };

    let mut reply = messages::Reply::new(request.stream, input.model.clone());
    let advance = async {
        let prompt_id = if let Some((id, reply, result)) = previous {
            if !result.steering.is_empty() {
                run.queue_steering(result.steering)?;
            }
            reply.send(result.result).map_err(|_| Error::Transport)?;
            id
        } else {
            lease.submitted = true;
            run.prompt(prompt).await?
        };
        loop {
            match run.event(prompt_id).await? {
                acp::Event::Content(update) => reply.chunk(&update, &mut sink).await?,
                acp::Event::Tool(call) => {
                    if call.reply.is_closed() {
                        continue;
                    }
                    reply.tool(&call, &mut sink).await?;
                    return Ok::<Terminal, NativeFailure>(Terminal::Tool(prompt_id, call));
                }
                acp::Event::Stop(reason) => {
                    let reason = match reason.as_str() {
                        "end_turn" => "end_turn",
                        "max_tokens" | "max_turn_requests" => "max_tokens",
                        "refusal" => "refusal",
                        "cancelled" => return Err(Error::Cancelled.into()),
                        _ => return Err(Error::ProviderFailure.into()),
                    };
                    return Ok(Terminal::Stop(reason));
                }
            }
        }
    };
    let terminal = tokio::select! {
        biased;
        _ = stop.wait_for(|stopped| *stopped) => Err(Error::Cancelled.into()),
        result = tokio::time::timeout(SEGMENT_TIMEOUT, advance) => result.unwrap_or(Err(Error::Timeout.into())),
    };
    match terminal {
        Err(mut failure) => {
            if lease.submitted {
                run.cancel().await;
            }
            failure.submitted = lease.submitted;
            Err(failure)
        }
        Ok(Terminal::Tool(prompt_id, call)) => {
            lease
                .park(pool::Parked {
                    run,
                    prompt_id,
                    call,
                    model: input.model,
                    effort: input.effort,
                    tools: input.tools,
                    system: input.system,
                })
                .map_err(|kind| lease.failure(kind))?;
            let result = tokio::select! {
                biased;
                _ = stop.wait_for(|stopped| *stopped) => Err(lease.failure(Error::Cancelled)),
                reply = reply.finish("tool_use", &mut sink) => reply,
            }?;
            lease.keep_parked();
            Ok(result)
        }
        Ok(Terminal::Stop(reason)) => {
            drop(run);
            let result = tokio::select! {
                biased;
                _ = stop.wait_for(|stopped| *stopped) => Err(lease.failure(Error::Cancelled)),
                reply = reply.finish(reason, &mut sink) => reply,
            }?;
            lease.finish().map_err(|kind| lease.failure(kind))?;
            Ok(result)
        }
    }
}

enum Terminal {
    Tool(u64, mcp::Call),
    Stop(&'static str),
}

fn nonce() -> Result<String, Error> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|_| Error::Transport)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}
