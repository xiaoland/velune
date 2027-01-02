use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

mod launch;

mod port;
pub use port::*;

const MAX_STDERR_BYTES: usize = 1024 * 1024;
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(3);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Pi binary path is required")]
    MissingBinary,
    #[error("Pi binary path must be absolute: {0}")]
    RelativeBinary(PathBuf),
    #[error("Pi RPC command must be a JSON object")]
    InvalidCommand,
    #[error("Pi RPC command type is required")]
    MissingCommandType,
    #[error("Pi RPC child exited before responding")]
    ChildExited,
    #[error("Pi RPC response timed out: {0}")]
    Timeout(String),
    #[error("Pi operation not admitted: native scope transition busy")]
    ScopeTransitionBusy,
    #[error("指定的 Pi 轮次已结束或状态已改变")]
    StopTargetChanged,
    #[error("Pi RPC response failed: {0}")]
    CommandFailed(String),
    #[error("Pi RPC command rejected: {0}")]
    CommandRejected(String),
    #[error("Pi RPC transport ended without a confirmed result: {0}")]
    Transport(String),
    #[error("Pi SDK 接入失败: {0}")]
    Sdk(String),
    #[error("会话执行尚未准备")]
    NotStarted,
    #[error(transparent)]
    Execution(#[from] crate::execution::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl Error {
    pub fn code(&self) -> &'static str {
        match self {
            Self::MissingBinary | Self::RelativeBinary(_) => "invalid_configuration",
            Self::InvalidCommand | Self::MissingCommandType => "invalid_command",
            Self::ChildExited => "process_exit",
            Self::Timeout(_) => "timeout",
            Self::ScopeTransitionBusy => "scope_transition_busy",
            Self::StopTargetChanged => "stop_target_changed",
            Self::CommandFailed(_) => "command_failed",
            Self::CommandRejected(_) => "command_rejected",
            Self::Transport(_) => "transport",
            Self::Sdk(_) => "sdk",
            Self::NotStarted => "not_started",
            Self::Execution(error) => error.code(),
            Self::Io(_) => "io",
            Self::Json(_) => "contract",
        }
    }

    /// 明确未执行或被 Pi 拒绝的回退，可以从已核对的历史重建。
    pub fn rewind_safe_to_rebuild(&self) -> bool {
        matches!(
            self,
            Self::CommandFailed(_) | Self::CommandRejected(_) | Self::NotStarted
        )
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub execution: crate::execution::ExecutionTarget,
    #[serde(skip)]
    pub environment_settings: crate::execution::RuntimeEnvironmentSettings,
    pub os_home: Option<PathBuf>,
    #[serde(skip)]
    pub mcp_servers: Vec<crate::mcp::Server>,
    #[serde(skip)]
    pub session_resources: crate::native::SessionResources,
    pub binary: PathBuf,
    pub node_binary: Option<PathBuf>,
    pub sdk_helper: Option<PathBuf>,
    pub extension: Option<PathBuf>,
    pub agent_dir: Option<PathBuf>,
    pub working_dir: Option<PathBuf>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub rpc_entry: Option<PathBuf>,
    pub models_path: Option<PathBuf>,
    pub selection_file: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub model_compaction_reserves: BTreeMap<String, u32>,
    #[serde(skip_serializing)]
    pub gateway_token: Option<String>,
    pub session_dir: Option<PathBuf>,
    pub session: Option<PathBuf>,
    #[serde(default)]
    pub side: bool,
    pub name: Option<String>,
}

impl Config {
    pub fn validate(&self) -> Result<()> {
        if self.binary.as_os_str().is_empty() {
            return Err(Error::MissingBinary);
        }
        if self.execution.validate_path(&self.binary).is_err() {
            return Err(Error::RelativeBinary(self.binary.clone()));
        }
        for path in [
            &self.node_binary,
            &self.rpc_entry,
            &self.models_path,
            &self.selection_file,
            &self.sdk_helper,
            &self.extension,
            &self.agent_dir,
            &self.working_dir,
            &self.session_dir,
            &self.session,
        ]
        .into_iter()
        .flatten()
        {
            if self.execution.validate_path(path).is_err() {
                return Err(Error::RelativeBinary(path.clone()));
            }
        }
        Ok(())
    }
}

#[derive(Debug)]
enum Incoming {
    Record(Value),
    Error(String),
    Closed,
}

struct StderrCapture {
    bytes: Vec<u8>,
    truncated: bool,
    done: bool,
}

type SharedStderr = Arc<(Mutex<StderrCapture>, Condvar)>;

#[derive(Clone)]
enum ClientStderr {
    Pipe(SharedStderr),
    Captured(Arc<Mutex<Vec<u8>>>),
}

impl ClientStderr {
    fn new(stderr: crate::execution::StreamStderr) -> std::io::Result<Self> {
        let stderr_output = match stderr {
            crate::execution::StreamStderr::Pipe(pipe) => pipe,
            crate::execution::StreamStderr::Captured(bytes) => return Ok(Self::Captured(bytes)),
        };
        let stderr: SharedStderr = Arc::new((
            Mutex::new(StderrCapture {
                bytes: Vec::new(),
                truncated: false,
                done: false,
            }),
            Condvar::new(),
        ));
        let stderr_state = Arc::clone(&stderr);
        thread::Builder::new()
            .name("velune-pi-rpc-stderr".into())
            .spawn(move || {
                let mut output = stderr_output;
                let mut chunk = [0_u8; 8192];
                loop {
                    match std::io::Read::read(&mut output, &mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(size) => {
                            let (state, _) = &*stderr_state;
                            if let Ok(mut state) = state.lock() {
                                let remaining = MAX_STDERR_BYTES.saturating_sub(state.bytes.len());
                                if remaining != 0 {
                                    let retained = size.min(remaining);
                                    state.bytes.extend_from_slice(&chunk[..retained]);
                                    if retained != size {
                                        state.truncated = true;
                                    }
                                } else {
                                    state.truncated = true;
                                }
                            }
                        }
                    }
                }
                let (state, ready) = &*stderr_state;
                if let Ok(mut state) = state.lock() {
                    state.done = true;
                    ready.notify_all();
                }
            })?;
        Ok(Self::Pipe(stderr))
    }

    fn wait_for_eof(&self) {
        if let Self::Pipe(stderr) = self {
            let (state, ready) = &**stderr;
            if let Ok(state) = state.lock() {
                let _ = ready
                    .wait_timeout_while(state, Duration::from_millis(100), |state| !state.done);
            }
        }
    }

    fn detail(&self, wait_for_eof: bool) -> String {
        if wait_for_eof {
            self.wait_for_eof();
        }
        let format = |bytes: &[u8], truncated| {
            let mut text = String::from_utf8_lossy(bytes).trim().to_owned();
            if truncated {
                text.push_str("\n[Pi RPC stderr 已截断：诊断缓存达到上限]");
            }
            text
        };
        match self {
            Self::Pipe(stderr) => stderr
                .0
                .lock()
                .ok()
                .map(|state| format(&state.bytes, state.truncated)),
            Self::Captured(stderr) => stderr.lock().ok().map(|bytes| {
                format(
                    &bytes[..bytes.len().min(MAX_STDERR_BYTES)],
                    bytes.len() > MAX_STDERR_BYTES,
                )
            }),
        }
        .unwrap_or_default()
    }
}

fn read_record(reader: &mut impl BufRead) -> std::io::Result<Option<Vec<u8>>> {
    let mut record = Vec::new();
    loop {
        let buffer = reader.fill_buf()?;
        if buffer.is_empty() {
            return Ok(if record.is_empty() {
                None
            } else {
                Some(record)
            });
        }
        let newline = buffer.iter().position(|byte| *byte == b'\n');
        let count = newline.map_or(buffer.len(), |index| index + 1);
        record.extend_from_slice(&buffer[..count]);
        reader.consume(count);
        if newline.is_some() {
            return Ok(Some(record));
        }
    }
}

pub use velune_conversation::PI_THINKING_LEVELS;

pub struct Client {
    port: Option<port::Port>,
    child: Option<crate::execution::ProcessLifetime>,
    stdin: Option<crate::transport::PipeWriter>,
    pub(crate) readiness: crate::transport::Readiness,
    incoming: Receiver<Incoming>,
    pending: crate::transport::DeferredRecords,
    prepared_snapshot: Option<Value>,
    startup_model: Option<(velune_conversation::ModelSelection, bool, i64)>,
    next_id: u64,
    stderr: ClientStderr,
    terminal_error: Option<String>,
    terminal_reported: bool,
    pub config: Config,
    _mcp: crate::mcp::Prepared,
}

impl Client {
    fn timeout_error(&mut self, method: &str) -> Error {
        let status = match self
            .child
            .as_mut()
            .map_or(Ok(None), |child| child.try_wait())
        {
            Ok(Some(status)) => format!("进程状态：{status}"),
            Ok(None) => "Pi RPC 子进程仍在运行".into(),
            Err(error) => format!("进程状态不可用：{error}"),
        };
        let detail = self.stderr.detail(false);
        if detail.is_empty() {
            Error::Timeout(format!("{method}；{status}"))
        } else {
            Error::Timeout(format!("{method}；{status}；原始错误：{detail}"))
        }
    }

    fn write_command_until(&mut self, mut command: Value, deadline: Instant) -> Result<String> {
        let class = crate::transport::WriteClass::Ordinary;
        if self.port.is_some() {
            return Err(Error::Transport(
                "Pi typed port enabled; synchronous mutations disabled".into(),
            ));
        }
        if let Some(error) = &self.terminal_error {
            return Err(Error::Transport(error.clone()));
        }
        let object = command.as_object_mut().ok_or(Error::InvalidCommand)?;
        let command_type = object
            .get("type")
            .and_then(Value::as_str)
            .ok_or(Error::MissingCommandType)?
            .to_string();
        if !object.contains_key("id") {
            let next = self
                .next_id
                .checked_add(1)
                .ok_or_else(|| Error::CommandFailed("Pi RPC request sequence exhausted".into()))?;
            object.insert(
                "id".into(),
                Value::String(format!("velune-{}", self.next_id)),
            );
            self.next_id = next;
        }
        let id = object["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or(Error::InvalidCommand)?
            .to_owned();
        let input = self.stdin.as_ref().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "Pi RPC input closed")
        })?;
        let frame = input.encode_json(
            &command,
            class,
            crate::transport::writer_policy_limit(),
            deadline,
        )?;
        let receipt = input
            .try_enqueue(frame, class, deadline)
            .map_err(|rejected| Error::Io(rejected.into_error()))?;
        if let Err(error) = receipt.wait() {
            return Err(self.terminate(Some(format!("Pi RPC command send unconfirmed: {error}"))));
        }
        Ok(format!("{command_type}\0{id}"))
    }

    fn receive(&mut self, method: &str, deadline: Instant) -> Result<Value> {
        if let Some(error) = &self.terminal_error {
            return Err(Error::Transport(error.clone()));
        }
        if Instant::now() >= deadline {
            let error = self.timeout_error(method);
            self.terminate(Some(error.to_string()));
            return Err(error);
        }
        if let Some(value) = self.pending.pop() {
            return Ok(value);
        }
        match self
            .incoming
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(Incoming::Record(value)) => Ok(value),
            Ok(Incoming::Error(error)) => Err(self.terminate(Some(error))),
            Ok(Incoming::Closed) | Err(RecvTimeoutError::Disconnected) => Err(self.terminate(None)),
            Err(RecvTimeoutError::Timeout) => {
                let error = self.timeout_error(method);
                self.terminate(Some(error.to_string()));
                Err(error)
            }
        }
    }

    fn request_with_timeout(&mut self, command: Value, timeout: Duration) -> Result<Value> {
        let method = match command["type"].as_str() {
            Some(method @ ("get_available_models" | "get_state" | "prompt")) => method.to_owned(),
            _ => "command".to_owned(),
        };
        let started = Instant::now();
        let outcome = self.request_response(command, &method, timeout);
        let elapsed_ms = started.elapsed().as_millis();
        if let Err(error) = &outcome {
            let failure_kind = match error {
                Error::Timeout(_) => "timeout",
                Error::Transport(_) | Error::ChildExited | Error::Io(_) => "transport",
                _ => "command_failed",
            };
            tracing::warn!(target: "velune_agent_runtime", event = "native_rpc_failed",
                phase = "control_rpc", runtime_family = "pi", method, elapsed_ms, failure_kind);
        } else {
            tracing::debug!(target: "velune_agent_runtime", event = "native_rpc_completed",
                phase = "control_rpc", runtime_family = "pi", method, elapsed_ms);
        }
        outcome
    }

    fn request_response(
        &mut self,
        command: Value,
        method: &str,
        timeout: Duration,
    ) -> Result<Value> {
        let projection_sync = command["type"] == "prompt"
            && command["message"]
                .as_str()
                .is_some_and(|message| message.starts_with("/velune-projection-sync "));
        if projection_sync {
            self.prepared_snapshot = None;
        }
        let deadline = Instant::now() + timeout;
        let key = self.write_command_until(command, deadline)?;
        let (_, id) = key.split_once('\0').expect("internal command key");
        let mut deferred = crate::transport::DeferredRecords::default();
        let result = loop {
            let value = match self.receive(method, deadline) {
                Ok(value) => value,
                Err(error) => break Err(error),
            };
            if projection_sync
                && value["type"] == "extension_ui_request"
                && value["method"] == "setStatus"
                && value["statusKey"] == "velune.session-metadata"
                && let Some(frame) = value["statusText"]
                    .as_str()
                    .and_then(|text| serde_json::from_str::<Value>(text).ok())
                && frame["requestId"].as_str() == Some(id)
            {
                if self.prepared_snapshot.is_none() {
                    if let Err(error) = Self::validate_projection_frame(&frame, id) {
                        break Err(error);
                    }
                    let header = json!({"type":"extension_ui_request","method":"setStatus",
                        "statusKey":"velune.session-metadata","statusText":json!({
                            "snapshotHeaderOnly":true,"snapshotRequestId":id,"sessionFile":frame["sessionFile"],"sessionId":frame["sessionId"],"cwd":frame["cwd"],
                            "name":frame["name"],"createdUnixMs":frame["createdUnixMs"]
                        }).to_string()});
                    if let Err(error) = deferred.push(header) {
                        break Err(self.terminate(Some(error.to_string())));
                    }
                    self.prepared_snapshot = Some(value);
                }
                continue;
            }
            let matches = value.get("type").and_then(Value::as_str) == Some("response")
                && value.get("id").and_then(Value::as_str) == Some(id);
            if matches {
                if value.get("success") == Some(&Value::Bool(false)) {
                    break Err(Error::CommandFailed(
                        value
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("Pi command failed")
                            .to_string(),
                    ));
                }
                break Ok(value);
            }
            if let Err(error) = deferred.push(value) {
                break Err(self.terminate(Some(error.to_string())));
            }
        };
        if let Err(error) = deferred.append(&mut self.pending) {
            return Err(self.terminate(Some(error.to_string())));
        }
        self.pending = deferred;
        if result.is_err() && projection_sync {
            self.prepared_snapshot = None;
            let mut retained = crate::transport::DeferredRecords::default();
            for event in self.pending.drain() {
                let own_header = event["type"] == "extension_ui_request"
                    && event["method"] == "setStatus"
                    && event["statusKey"] == "velune.session-metadata"
                    && event["statusText"]
                        .as_str()
                        .and_then(|text| serde_json::from_str::<Value>(text).ok())
                        .is_some_and(|frame| {
                            frame["snapshotHeaderOnly"] == true
                                && frame["snapshotRequestId"].as_str() == Some(id)
                        });
                if !own_header {
                    retained
                        .push(event)
                        .map_err(|error| self.terminate(Some(error.to_string())))?;
                }
            }
            self.pending = retained;
        }
        result
    }

    pub fn request(&mut self, command: Value) -> Result<Value> {
        self.request_with_timeout(command, RESPONSE_TIMEOUT)
    }

    // Pi does not serve RPC until its SDK and extensions have initialized.
    // Both the catalog and conversation paths already need this state.
    fn startup_state(&mut self) -> Result<Value> {
        self.request_with_timeout(json!({"type":"get_state"}), STARTUP_TIMEOUT)
    }

    pub fn models(&mut self) -> Result<Vec<crate::native::ModelOption>> {
        let state = self.startup_state()?;
        let result = self.request(json!({"type":"get_available_models"}))?;
        let default = &state["data"]["model"];
        result["data"]["models"]
            .as_array()
            .ok_or_else(|| Error::Sdk("Pi 模型目录格式无效".into()))?
            .iter()
            .filter(|m| !matches!(m["provider"].as_str(), Some("velune" | "velune-gateway")))
            .map(|model| {
                let id = model["id"]
                    .as_str()
                    .ok_or_else(|| Error::Sdk("Pi 模型身份为空".into()))?;
                Ok(crate::native::ModelOption {
                    model: crate::native::RuntimeModel {
                        provider_id: model["provider"].as_str().map(str::to_owned),
                        id: id.into(),
                        name: model["name"].as_str().unwrap_or(id).into(),
                    },
                    reasoning_efforts: model["reasoning"].as_bool().map(|reasoning| {
                        if reasoning {
                            PI_THINKING_LEVELS.map(str::to_owned).to_vec()
                        } else {
                            Vec::new()
                        }
                    }),
                    is_default: default["id"].as_str() == Some(id)
                        && default["provider"].as_str() == model["provider"].as_str(),
                })
            })
            .collect()
    }
    pub fn poll(&mut self) -> Vec<Value> {
        if self.port.is_some() {
            return vec![];
        }
        let mut records = self.pending.drain_batch(64);
        if let Some(error) = &self.terminal_error {
            if !std::mem::replace(&mut self.terminal_reported, true) {
                records.push(json!({"type":"velune_error","error":error}));
            }
            return records;
        }
        for _ in records.len()..64 {
            let Ok(item) = self.incoming.try_recv() else {
                break;
            };
            match item {
                Incoming::Record(value) => records.push(value),
                Incoming::Error(error) => {
                    let error = self.terminate(Some(error));
                    self.terminal_reported = true;
                    records.push(json!({"type":"velune_error","error":error.to_string()}));
                    break;
                }
                Incoming::Closed => {
                    let error = self.terminate(None);
                    self.terminal_reported = true;
                    records.push(json!({"type":"velune_error","error":error.to_string()}));
                    break;
                }
            }
        }
        records
    }

    pub fn state(&mut self) -> Result<(Value, Value)> {
        let mut state = self.startup_state()?;
        let model = &state["data"]["model"];
        self.observe_model(model);
        let request_id = format!("velune-snapshot-{}", self.next_id);
        let metadata = self.request_with_timeout(
            json!({"id":request_id,"type":"prompt","message":format!("/velune-projection-sync {request_id}")}),
            STARTUP_TIMEOUT,
        )?;
        if metadata["data"]["disposition"] != "handled" {
            return Err(Error::Sdk("原生会话元数据查询未被扩展处理".into()));
        }
        let metadata_event = self
            .prepared_snapshot
            .take()
            .ok_or_else(|| Error::Sdk("原生会话投影缺少同源快照".into()))?;
        let messages = Self::projection_snapshot(&metadata_event, &request_id)?;
        state["data"]["sessionFile"] = messages["nativeSession"]["sessionFile"].clone();
        state["data"]["sessionName"] = messages["nativeSession"]["name"].clone();
        Ok((state, messages))
    }

    pub(crate) fn observe_model(&mut self, model: &Value) {
        self.startup_model = (|| {
            Some((
                velune_conversation::ModelSelection::Native {
                    provider_id: Some(model["provider"].as_str()?.to_owned()),
                    model_id: model["id"].as_str()?.to_owned(),
                },
                model["reasoning"].as_bool()?,
                crate::creation::unix_ms_now(),
            ))
        })();
    }

    pub(crate) fn startup_model(
        &self,
    ) -> Option<(&velune_conversation::ModelSelection, bool, i64)> {
        self.startup_model
            .as_ref()
            .map(|(model, reasoning, at)| (model, *reasoning, *at))
    }

    pub(crate) fn projection_snapshot(metadata_event: &Value, request_id: &str) -> Result<Value> {
        let metadata_text = metadata_event["statusText"]
            .as_str()
            .ok_or_else(|| Error::Sdk("原生会话来源身份 statusText 必须为字符串".into()))?;
        let mut provenance: Value = serde_json::from_str(metadata_text)
            .map_err(|error| Error::Sdk(format!("原生会话来源身份 JSON 无效: {error}")))?;
        Self::validate_projection_frame(&provenance, request_id)?;
        let messages = provenance["messages"].take();
        let confirmations = provenance["identityConfirmations"].take();
        Ok(json!({
            "data":{"messages":messages},
            "identityConfirmations":confirmations,
            "executionRanges":provenance["executionRanges"].take(),
            "retainedReplyIds":provenance["retainedReplyIds"].take(),
            "contentVersion":provenance["contentVersion"].take(),
            "nativeSession":{
                "sessionFile":provenance["sessionFile"],"sessionId":provenance["sessionId"],"cwd":provenance["cwd"],
                "name":provenance["name"],"createdUnixMs":provenance["createdUnixMs"]
            }
        }))
    }

    fn validate_projection_frame(provenance: &Value, request_id: &str) -> Result<()> {
        if provenance["requestId"].as_str() != Some(request_id) {
            return Err(Error::Sdk("原生会话投影不属于当前快照请求".into()));
        }
        if provenance["snapshotVersion"] != 1 {
            return Err(Error::Sdk(
                "原生会话投影缺少同源快照，请更新运行时桥接组件".into(),
            ));
        }
        let _: Vec<crate::conversation::MessageIdentityConfirmation> =
            serde_json::from_value(provenance["identityConfirmations"].clone())
                .map_err(|error| Error::Sdk(format!("原生会话身份确认格式无效: {error}")))?;
        let identities = provenance["messageIds"]
            .as_array()
            .ok_or_else(|| Error::Sdk("原生会话消息身份格式无效".into()))?;
        let native_messages = provenance["messages"]
            .as_array()
            .ok_or_else(|| Error::Sdk("原生会话消息格式无效".into()))?;
        crate::projection::validate_pi_executions(provenance).map_err(|e| Error::Sdk(e.into()))?;
        if identities.len() != native_messages.len() {
            return Err(Error::Sdk(format!(
                "原生会话快照与来源身份不一致: messages={}, identities={}",
                native_messages.len(),
                identities.len()
            )));
        }
        let mut seen = std::collections::BTreeSet::new();
        for (message, identity) in native_messages.iter().zip(identities) {
            let id = identity
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| Error::Sdk("原生会话消息身份为空".into()))?;
            if message["id"].as_str() != Some(id) || !seen.insert(id) {
                return Err(Error::Sdk("原生会话消息身份不属于同一快照或重复".into()));
            }
            if !message.is_object() {
                return Err(Error::Sdk("原生会话消息格式无效".into()));
            }
        }
        Ok(())
    }

    pub fn shutdown(&mut self) -> Result<()> {
        self.cleanup_blocking()
    }

    pub fn cleanup_blocking(&mut self) -> Result<()> {
        let stdin = self.stdin.take();
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        let cleanup = move || -> Result<()> {
            drop(stdin);
            child.wait_for_exit(Duration::from_secs(1))?;
            Ok(())
        };
        if crate::reaping::collecting() {
            crate::reaping::defer(move || {
                if let Err(error) = cleanup() {
                    tracing::warn!(target: "velune_agent_runtime", event = "pi_reaping_failed", detail = %error);
                }
            });
            Ok(())
        } else {
            cleanup()
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod snapshot_tests;
