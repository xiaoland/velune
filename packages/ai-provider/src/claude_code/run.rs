use std::{
    collections::HashMap,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};
use velune_ai::{NativeErrorKind, NativeFailure};

use super::{
    ClaudeCodeConfig, cache,
    mcp::ToolCall,
    process::{CliProcess, Event},
    request::{blocks, prompt, signature, tool_results},
    usage,
};

pub(super) struct Run {
    pub(super) process: CliProcess,
    transcript: Option<cache::Transcript>,
    checkpointable: bool,
    signature: Value,
    history: Vec<Value>,
    pending: HashMap<String, oneshot::Sender<Value>>,
    touched: Instant,
    pub(super) usage: usage::TurnUsage,
}
impl Run {
    async fn spawn(
        config: &ClaudeCodeConfig,
        body: &Value,
        cwd: Option<&Path>,
        transcript: Option<cache::Transcript>,
    ) -> Result<Self, NativeErrorKind> {
        let process = CliProcess::spawn(
            config,
            body,
            cwd,
            transcript
                .as_ref()
                .map(|transcript| transcript.file.as_path()),
        )
        .await?;
        Ok(Self {
            process,
            transcript,
            checkpointable: true,
            signature: signature(body),
            history: Vec::new(),
            pending: HashMap::new(),
            touched: Instant::now(),
            usage: usage::TurnUsage::default(),
        })
    }

    pub(super) fn matches(&self, body: &Value, history: &[Value]) -> bool {
        self.signature == signature(body) && history.starts_with(&self.history)
    }

    pub(super) fn awaiting_tools(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn park_tool(&mut self, call: ToolCall) {
        self.pending.insert(call.id, call.reply);
    }

    pub(super) fn disable_checkpoint(&mut self) {
        self.checkpointable = false;
    }

    pub(super) fn idle_for(&self, interval: Duration) -> bool {
        self.touched.elapsed() >= interval
    }

    pub(super) async fn record_segment(
        &mut self,
        mut history: Vec<Value>,
        outcome: &Value,
        assistant: Option<String>,
    ) -> Option<cache::Checkpoint> {
        history.push(json!({"role":"assistant","content":outcome["content"]}));
        self.history = history;
        self.touched = Instant::now();
        match (&self.transcript, assistant) {
            (Some(transcript), Some(assistant))
                if self.checkpointable && !self.awaiting_tools() =>
            {
                transcript.checkpoint(&self.history, &assistant).await
            }
            _ => None,
        }
    }

    pub(super) fn seal(&mut self, checkpoint: Option<cache::Checkpoint>) {
        if let (Some(transcript), Some(checkpoint)) = (&mut self.transcript, checkpoint) {
            transcript.seal(checkpoint);
        }
    }

    pub(super) async fn submit(
        &mut self,
        history: &[Value],
        stop: &mut watch::Receiver<bool>,
    ) -> Result<(), NativeFailure> {
        let initial = self.history.is_empty();
        let since = &history[self.history.len()..];
        let sent = |kind| NativeFailure::sent(kind, None);
        let results = tool_results(if initial { &[][..] } else { since }).map_err(sent)?;
        if !self.pending.is_empty() {
            let mut correction = Vec::new();
            for message in since {
                if message["role"] != "user" {
                    return Err(sent(NativeErrorKind::InvalidInput));
                }
                for block in blocks(&message["content"]) {
                    match block["type"].as_str() {
                        Some("tool_result") if correction.is_empty() => {}
                        Some("text") if block["text"].is_string() => correction.push(block),
                        _ => return Err(sent(NativeErrorKind::Unsupported)),
                    }
                }
            }
            if results.len() != self.pending.len()
                || results.keys().any(|id| !self.pending.contains_key(id))
            {
                return Err(sent(NativeErrorKind::InvalidInput));
            }
            // Deliver the caller's correction as a user input while the CLI
            // still owns this tool call. Never put it in untrusted tool data.
            if !correction.is_empty() {
                let input = json!({"type":"user","message":{"role":"user","content":correction}});
                tokio::select! {
                    _ = stop.changed() => return Err(sent(NativeErrorKind::Cancelled)),
                    written = self.process.write(&input) => written.map_err(sent)?,
                }
            }
            for (id, result) in results {
                if self.pending.remove(&id).unwrap().send(result).is_err() {
                    return Err(sent(NativeErrorKind::ProviderFailure));
                }
            }
            return Ok(());
        }
        if !results.is_empty() || since.is_empty() {
            return Err(sent(NativeErrorKind::InvalidInput));
        }
        if let Some(transcript) = &mut self.transcript {
            transcript
                .begin()
                .map_err(|_| NativeFailure::unsent(NativeErrorKind::Transport))?;
        }
        self.usage = usage::TurnUsage::default();
        let input = json!({"type":"user","message":{"role":"user","content":prompt(since)}});
        let written = tokio::select! {
            _ = stop.changed() => return Err(sent(NativeErrorKind::Cancelled)),
            written = self.process.write(&input) => written,
        };
        written.map_err(sent)
    }

    async fn initialize(&mut self) -> Option<Value> {
        let request = json!({
            "type": "control_request",
            "request_id": "velune-resume",
            "request": {"subtype": "initialize"},
        });
        if self.process.write(&request).await.is_err() {
            return None;
        }
        loop {
            match self.process.events.recv().await {
                Some(Event::Cli(event))
                    if event["type"] == "control_response"
                        && event["response"]["request_id"] == "velune-resume" =>
                {
                    return (event["response"]["subtype"] == "success")
                        .then(|| event["response"]["response"].clone());
                }
                Some(Event::Cli(_)) => {}
                _ => return None,
            }
        }
    }
}

pub(super) async fn launch(
    config: &ClaudeCodeConfig,
    body: &Value,
    history: &[Value],
    cache: Option<&Arc<cache::Cache>>,
) -> Result<Run, NativeErrorKind> {
    body["model"]
        .as_str()
        .ok_or(NativeErrorKind::InvalidInput)?;
    let cwd = config
        .session
        .as_ref()
        .and(cache)
        .and_then(|cache| cache.work_dir().ok());
    if let (Some(cache), Some(cwd), Some(session), Some(scope)) =
        (cache, &cwd, &config.session, &config.cache_scope)
        && let Ok(Some(transcript)) = cache.prepare(
            &(
                session,
                scope,
                config.executable.as_os_str().as_encoded_bytes(),
                config
                    .config_dir
                    .as_deref()
                    .map(|path| path.as_os_str().as_encoded_bytes()),
            ),
            &signature(body),
            history,
            cwd,
        )
    {
        let prefix = transcript.prefix;
        if let Ok(mut run) = Run::spawn(config, body, Some(cwd), Some(transcript)).await
            && tokio::time::timeout(Duration::from_secs(5), run.initialize())
                .await
                .ok()
                .flatten()
                .is_some()
        {
            run.history.extend_from_slice(&history[..prefix]);
            return Ok(run);
        }
    }
    Run::spawn(config, body, cwd.as_deref(), None).await
}

/// Query the same CLI and account used for inference, without sending a user turn.
pub async fn probe_models(
    config: &ClaudeCodeConfig,
) -> Result<Vec<(String, String)>, NativeErrorKind> {
    let mut run = Run::spawn(config, &json!({}), None, None).await?;
    let data = run.initialize().await.ok_or(NativeErrorKind::Transport)?;
    let models = data["models"]
        .as_array()
        .ok_or(NativeErrorKind::Unsupported)?;
    Ok(models
        .iter()
        .filter_map(|m| {
            let id = m["value"].as_str()?;
            Some((
                id.to_owned(),
                m["displayName"].as_str().unwrap_or(id).to_owned(),
            ))
        })
        .collect())
}
