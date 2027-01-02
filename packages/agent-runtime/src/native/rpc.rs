#[cfg(test)]
mod lifecycle_tests;
mod outbound;
mod probe;
mod stderr;
pub(crate) use probe::{
    bounded_process, bounded_process_with_budget, process_output_status,
    process_output_status_tail, process_with_output_limits,
};

pub(crate) mod dependencies;

use super::{Error, Result};
use crate::creation::{ReadAccount, ReadLease, ReadRecord, Retained};
use crate::{
    execution::{
        InteractiveCommand, InteractiveSpawnError, InteractiveStream, ProcessLifetime, StreamStderr,
    },
    process_tree::ProcessTree,
    transport::{NotAdmitted, OwnedFrame, WriteClass, WriteReceipt},
};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::{
    io::{BufReader, Read, Write},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};
const PROCESS_EXITED: &str = "运行时进程已退出";
pub(crate) const MAX_STDERR_BYTES: usize = 1024 * 1024;
const PENDING_WRITES: usize = 16;
pub(crate) const CONTROL_TIMEOUT: Duration = Duration::from_secs(15);
#[derive(serde::Serialize)]
struct RequestFrame<'a> {
    jsonrpc: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<u64>,
    method: &'a str,
    params: &'a Value,
}
#[derive(serde::Serialize)]
struct ResponseFrame<'a> {
    jsonrpc: &'static str,
    id: &'a Value,
    result: &'a Value,
}
#[derive(serde::Serialize)]
struct RejectionFrame<'a> {
    jsonrpc: &'static str,
    id: &'a Value,
    error: Rejection<'a>,
}
#[derive(serde::Serialize)]
struct Rejection<'a> {
    code: i32,
    message: &'a str,
}

pub(crate) struct RpcClient {
    pub(crate) readiness: crate::transport::Readiness,
    child: Option<ProcessLifetime>,
    diagnostic_process_id: String,
    exit_reported: bool,
    input: Option<crate::transport::PipeWriter>,
    writes: Vec<(&'static str, crate::transport::WriteReceipt)>,
    records: Receiver<Result<ReadRecord>>,
    read_account: Arc<ReadAccount>,
    deferred_permits: VecDeque<ReadLease>,
    deferred_history: usize,
    queued: crate::transport::DeferredRecords,
    next: u64,
    claude_request_prefix: String,
    failed: Option<Error>,
    defer_cleanup: bool,
    stderr: Arc<Mutex<Vec<u8>>>,
    /// Signalled when the stderr reader reached EOF, so a failure report can
    /// wait for the last lines instead of racing the stdout EOF.
    stderr_eof: Option<Receiver<()>>,
}

impl RpcClient {
    #[cfg(test)]
    pub(crate) fn spawn_at(
        command: Command,
        execution: &crate::execution::ExecutionTarget,
        os_home: Option<&std::path::Path>,
    ) -> Result<Self> {
        Self::spawn_with_settings(
            command,
            execution,
            os_home,
            &crate::execution::RuntimeEnvironmentSettings::default(),
        )
    }

    pub(crate) fn spawn_with_settings(
        command: impl Into<crate::execution::PreparedCommand>,
        execution: &crate::execution::ExecutionTarget,
        os_home: Option<&std::path::Path>,
        settings: &crate::execution::RuntimeEnvironmentSettings,
    ) -> Result<Self> {
        let prepared = execution.prepare_interactive(command, os_home, settings)?;
        Self::spawn_prepared(prepared)
    }

    pub(super) fn spawn_prepared(prepared: InteractiveCommand<'_>) -> Result<Self> {
        let InteractiveStream {
            mut child,
            input,
            stdout,
            stderr,
        } = prepared
            .spawn(CONTROL_TIMEOUT)
            .map_err(|error| match error {
                InteractiveSpawnError::Cloudflare(error) => Error::from(error),
                InteractiveSpawnError::Process { detail, source } => {
                    Error::new(format!("{detail}：{source}"))
                }
            })?;
        child.sweep_escaped_on_stop();
        let mut stderr_eof = None;
        let stderr = match stderr {
            StreamStderr::Captured(stderr) => stderr,
            StreamStderr::Pipe(mut output) => {
                let stderr = Arc::new(Mutex::new(Vec::new()));
                let stderr_copy = Arc::clone(&stderr);
                let (drained, eof) = mpsc::sync_channel(1);
                stderr_eof = Some(eof);
                thread::spawn(move || {
                    let mut chunk = [0_u8; 8192];
                    while let Ok(size @ 1..) = output.read(&mut chunk) {
                        if let Ok(mut target) = stderr_copy.lock() {
                            stderr::append(&mut target, &chunk[..size]);
                        }
                    }
                    let _ = drained.send(());
                });
                stderr
            }
        };
        let mut client = Self::from_pipes(child, input, stdout, stderr, "velune".into());
        client.stderr_eof = stderr_eof;
        Ok(client)
    }

    pub(super) fn spawn_detached(
        connection: crate::execution::DetachedConnection,
        connection_id: &str,
    ) -> Self {
        Self::from_pipes(
            connection.child,
            connection.input,
            connection.output,
            connection.stderr,
            format!("velune-{connection_id}"),
        )
    }

    fn from_pipes(
        child: ProcessLifetime,
        input: crate::transport::PipeWriter,
        output: impl Read + Send + 'static,
        stderr: Arc<Mutex<Vec<u8>>>,
        claude_request_prefix: String,
    ) -> Self {
        let (tx, records) = mpsc::sync_channel(64);
        let readiness = input.readiness.clone();
        let reader_readiness = readiness.clone();
        let read_account = ReadAccount::new();
        let reader_account = read_account.clone();
        let dispatcher = tracing::dispatcher::get_default(Clone::clone);
        thread::spawn(move || {
            tracing::dispatcher::with_default(&dispatcher, || {
                let mut reader = BufReader::new(output);
                loop {
                    let result = match crate::creation::read_record(&mut reader, &reader_account) {
                        Ok(Some(record)) => Ok(record),
                        Ok(None) => Err(Error::with_code(PROCESS_EXITED, "transport")),
                        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                            // A banner, blank line or warning is not a protocol failure.
                            tracing::warn!(target: "velune_agent_runtime", event = "native_non_json_line",
                                detail = %crate::creation::detail(&error));
                            continue;
                        }
                        Err(error) => Err(Error::with_code(
                            crate::creation::detail(error),
                            "transport",
                        )),
                    };
                    let failed = result.is_err();
                    if reader_readiness.publish(&tx, result).is_err() || failed {
                        break;
                    }
                }
            })
        });
        static NEXT_PROCESS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = NEXT_PROCESS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self {
            diagnostic_process_id: format!("{}-{started}-{sequence}", std::process::id()),
            exit_reported: false,
            readiness,
            child: Some(child),
            input: Some(input),
            writes: Vec::new(),
            records,
            read_account,
            deferred_permits: VecDeque::new(),
            deferred_history: 0,
            queued: Default::default(),
            next: 1,
            claude_request_prefix,
            failed: None,
            defer_cleanup: false,
            stderr,
            stderr_eof: None,
        }
    }
    pub(super) fn diagnostic_process_id(&self) -> &str {
        &self.diagnostic_process_id
    }
    fn deliver(&mut self, record: ReadRecord) -> Retained<Value> {
        Retained::from_record(record.value, record.lease)
    }
    fn with_stderr(&self, mut error: Error) -> Error {
        let detail = self
            .stderr
            .lock()
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
            .unwrap_or_default();
        if detail.is_empty() {
            return error;
        }
        if let Some(code) = crate::execution::cage_failure_code(&detail) {
            error.code = code;
        }
        error.detail = format!("{}；原始错误：{}", error, detail);
        error
    }

    /// For errors taken from the reader channel: name the exit code or signal.
    fn with_exit(&mut self, mut error: Error) -> Error {
        if error.detail == PROCESS_EXITED {
            // Stdout EOF can beat both the stderr reader and the exit status: let
            // them settle (bounded) so the failure names the exit code or signal.
            if let Some(eof) = self.stderr_eof.take() {
                let _ = eof.recv_timeout(Duration::from_millis(500));
            }
            if let Some(child) = &mut self.child {
                let _ = child.wait_for_exit(Duration::from_millis(500));
                if let Ok(Some(status)) = child.try_wait() {
                    self.report_exit(Some(&status));
                    error.detail = format!("{PROCESS_EXITED}（{status}）");
                } else {
                    self.report_exit(None);
                }
            }
        }
        self.with_stderr(error)
    }

    fn report_exit(&mut self, status: Option<&str>) {
        if self.exit_reported {
            return;
        }
        self.exit_reported = true;
        let (exit_code, signal) = diagnostic_exit_status(status);
        tracing::warn!(target: "velune_agent_runtime", event = "native_process_exit",
            phase = if status.is_some() { "exited" } else { "exit_unconfirmed" },
            reason = "stdout_eof", process_id = %self.diagnostic_process_id, exit_code, signal,
            item_count = 1u64);
    }

    pub(crate) fn begin_until(
        &mut self,
        method: &str,
        params: &Value,
        deadline: Instant,
    ) -> Result<u64> {
        self.begin_until_with_class(method, params, WriteClass::Ordinary, deadline)
    }
    fn reserve_request_id(&mut self) -> Result<u64> {
        let id = self.next;
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| Error::new("运行时请求序号耗尽"))?;
        Ok(id)
    }
    fn begin_until_with_class(
        &mut self,
        method: &str,
        params: &Value,
        class: WriteClass,
        deadline: Instant,
    ) -> Result<u64> {
        let id = self.reserve_request_id()?;
        self.write_until_class(
            &RequestFrame {
                jsonrpc: "2.0",
                id: Some(id),
                method,
                params,
            },
            class,
            deadline,
        )?;
        Ok(id)
    }
    pub(crate) fn request(&mut self, method: &str, params: &Value) -> Result<Retained<Value>> {
        self.request_classified(method, params, |_| None)
    }
    pub(crate) fn request_classified(
        &mut self,
        method: &str,
        params: &Value,
        classify: impl Fn(&Value) -> Option<&'static str>,
    ) -> Result<Retained<Value>> {
        self.request_with_classified(method, params, WriteClass::Ordinary, classify)
    }
    pub(crate) fn request_with_class(
        &mut self,
        method: &str,
        params: &Value,
        class: WriteClass,
    ) -> Result<Retained<Value>> {
        self.request_with_classified(method, params, class, |_| None)
    }
    pub(crate) fn read_within(
        &mut self,
        method: &str,
        params: &Value,
        timeout: Duration,
    ) -> Result<Retained<Value>> {
        self.request_until(method, params, WriteClass::Ordinary, timeout, |_| None)
    }
    pub(crate) fn read_classified_within(
        &mut self,
        method: &str,
        params: &Value,
        timeout: Duration,
        classify: impl Fn(&Value) -> Option<&'static str>,
    ) -> Result<Retained<Value>> {
        self.request_until(method, params, WriteClass::Ordinary, timeout, classify)
    }
    fn request_with_classified(
        &mut self,
        method: &str,
        params: &Value,
        class: WriteClass,
        classify: impl Fn(&Value) -> Option<&'static str>,
    ) -> Result<Retained<Value>> {
        self.request_until(method, params, class, CONTROL_TIMEOUT, classify)
    }
    fn request_until(
        &mut self,
        method: &str,
        params: &Value,
        class: WriteClass,
        timeout: Duration,
        classify: impl Fn(&Value) -> Option<&'static str>,
    ) -> Result<Retained<Value>> {
        observe_request(method, || {
            let deadline = Instant::now() + timeout;
            let id = self.begin_until_with_class(method, params, class, deadline)?;
            self.await_response(id, method, deadline, classify)
        })
    }
    fn await_response(
        &mut self,
        id: u64,
        method: &str,
        deadline: Instant,
        classify: impl Fn(&Value) -> Option<&'static str>,
    ) -> Result<Retained<Value>> {
        loop {
            let record = self.wait_for_record(method, deadline)?;
            if record["id"].as_u64() == Some(id) && record.get("method").is_none() {
                return self.response_result(record, classify);
            }
            self.defer(record)?;
        }
    }

    pub(super) fn wait_for_poll(&mut self, deadline: Instant) -> Result<()> {
        if self.deferred_permits.is_empty() && Instant::now() < deadline {
            match self
                .records
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(Ok(record)) => {
                    let record = self.deliver(record);
                    self.defer(record)?;
                }
                Ok(Err(error)) => self.failed = Some(self.with_exit(error)),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.failed = Some(Error::with_code("运行时协议连接已关闭", "transport"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        Ok(())
    }
    pub(super) fn request_pair(
        &mut self,
        first: (&str, &Value),
        second: (&str, &Value),
    ) -> Result<(Retained<Value>, Retained<Value>)> {
        observe_request(first.0, || {
            let deadline = Instant::now() + CONTROL_TIMEOUT;
            let first_id = self.begin_until(first.0, first.1, deadline)?;
            let second_id = self.begin_until(second.0, second.1, deadline)?;
            let mut replies = [None, None];
            loop {
                let method = if replies[0].is_some() {
                    second.0
                } else {
                    first.0
                };
                let record = self.wait_for_record(method, deadline)?;
                match record["id"]
                    .as_u64()
                    .filter(|_| record.get("method").is_none())
                {
                    Some(id) if id == first_id => {
                        replies[0] = Some(self.response_result(record, |_| None)?)
                    }
                    Some(id) if id == second_id => {
                        replies[1] = Some(self.response_result(record, |_| None)?)
                    }
                    _ => self.defer(record)?,
                }
                if let [Some(first), Some(second)] = replies {
                    return Ok((first, second));
                }
            }
        })
    }

    pub(super) fn response_result(
        &self,
        record: Retained<Value>,
        classify: impl Fn(&Value) -> Option<&'static str>,
    ) -> Result<Retained<Value>> {
        if let Some(error) = record.get("error") {
            return Err(self.with_stderr(Error::with_code(
                format!("运行时拒绝控制请求，请检查适配器版本与配置：{error}"),
                classify(error).unwrap_or("internal"),
            )));
        }
        record.try_map(|mut value| {
            value
                .as_object_mut()
                .and_then(|object| object.remove("result"))
                .ok_or_else(|| Error::with_code("运行时响应缺少结果", "transport"))
        })
    }

    fn wait_for_record(&mut self, method: &str, deadline: Instant) -> Result<Retained<Value>> {
        let result = if Instant::now() >= deadline {
            Err(mpsc::RecvTimeoutError::Timeout)
        } else {
            self.records
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        };
        match result {
            Ok(Ok(record)) => Ok(self.deliver(record)),
            Ok(Err(error)) => Err(self.with_exit(error)),
            Err(error) => {
                self.shutdown();
                Err(self.with_stderr(match error {
                    mpsc::RecvTimeoutError::Timeout => Error::with_code(
                        format!("运行时控制请求 {method} 超时；连接已停止，未自动重发"),
                        "timeout",
                    ),
                    mpsc::RecvTimeoutError::Disconnected => Error::with_code(
                        format!("运行时控制请求 {method} 的响应通道已关闭"),
                        "transport",
                    ),
                }))
            }
        }
    }
    /// Notifications buffered before a successful history resume are replay records.
    pub(super) fn mark_deferred_history(&mut self) {
        self.deferred_history = self.deferred_permits.len();
    }

    fn retained_deferred(&mut self, record: Value) -> Retained<Value> {
        let permit = self
            .deferred_permits
            .pop_front()
            .expect("deferred record permit");
        let mut retained = Retained::from_record(record, permit);
        if self.deferred_history > 0 {
            self.deferred_history -= 1;
            retained.mark_historical();
        }
        retained
    }

    pub(crate) fn receive(&mut self, method: &str, deadline: Instant) -> Result<Retained<Value>> {
        if let Some(record) = self.queued.pop() {
            return Ok(self.retained_deferred(record));
        }
        self.wait_for_record(method, deadline)
    }
    pub(crate) fn notify(&mut self, method: &str, params: &Value) -> Result<()> {
        self.notify_with_class(method, params, WriteClass::Ordinary)
    }
    pub(crate) fn notify_with_class(
        &mut self,
        method: &str,
        params: &Value,
        class: WriteClass,
    ) -> Result<()> {
        self.write_until_class(
            &RequestFrame {
                jsonrpc: "2.0",
                id: None,
                method,
                params,
            },
            class,
            Instant::now() + CONTROL_TIMEOUT,
        )
    }
    pub(crate) fn respond(&mut self, id: &Value, result: &Value) -> Result<()> {
        self.write_until_class(
            &ResponseFrame {
                jsonrpc: "2.0",
                id,
                result,
            },
            WriteClass::ProtocolReplyCancel,
            Instant::now() + CONTROL_TIMEOUT,
        )
    }
    pub(crate) fn reject(&mut self, id: &Value, message: &str) -> Result<()> {
        self.write_until_class(
            &RejectionFrame {
                jsonrpc: "2.0",
                id,
                error: Rejection {
                    code: -32601,
                    message,
                },
            },
            WriteClass::ProtocolReplyCancel,
            Instant::now() + CONTROL_TIMEOUT,
        )
    }
    pub(crate) fn check_failure(&mut self) -> Result<()> {
        if let Some(error) = self.failed.take() {
            return Err(error);
        }
        self.reap_writes()
    }

    pub(crate) fn poll(&mut self) -> Result<Vec<Retained<Value>>> {
        self.poll_limit(64)
    }

    pub(super) fn poll_limit(&mut self, limit: usize) -> Result<Vec<Retained<Value>>> {
        if let Some(error) = self.failed.take() {
            return Err(error);
        }
        let write_error = self.reap_writes().err();
        let mut values = self
            .queued
            .drain_batch(limit)
            .into_iter()
            .map(|record| self.retained_deferred(record))
            .collect::<Vec<_>>();
        for _ in values.len()..limit {
            let error = match self.records.try_recv() {
                Ok(Ok(record)) => {
                    values.push(self.deliver(record));
                    continue;
                }
                Ok(Err(error)) => Some(error),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Error::with_code("运行时协议连接已关闭", "transport"))
                }
            };
            if let Some(error) = error {
                let error = self.with_exit(error);
                if values.is_empty() {
                    return Err(error);
                }
                self.failed = Some(error);
            }
            break;
        }
        if let Some(error) = write_error {
            if values.is_empty() {
                return Err(error);
            }
            self.failed = Some(error);
        }
        if values.len() == limit || self.failed.is_some() {
            self.readiness.notify();
        }
        Ok(values)
    }

    pub(crate) fn finish(&mut self) {
        self.finish_after_eof(Duration::from_secs(1));
    }

    pub(crate) fn retire(&mut self) {
        self.finish_after_eof(Duration::from_secs(5));
    }

    fn finish_after_eof(&mut self, grace: Duration) {
        let input = self.input.take();
        let Some(mut child) = self.child.take() else {
            return;
        };
        let read_owner = self.read_account.clone();
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        let process_id = self.diagnostic_process_id.clone();
        crate::reaping::defer(move || {
            let _read_owner = read_owner;
            drop(input);
            let result = child.wait_for_exit(grace);
            let status = child.try_wait().ok().flatten();
            tracing::dispatcher::with_default(&dispatch, || {
                let (exit_code, signal) = diagnostic_exit_status(status.as_deref());
                tracing::info!(target: "velune_agent_runtime", event = "native_process_exit",
                    phase = if status.is_some() { "exited" } else { "exit_unconfirmed" },
                    reason = "requested_eof", process_id, exit_code, signal,
                    success = result.is_ok() && status.is_some(), item_count = 1u64);
            });
        });
    }
    pub(crate) fn shutdown(&mut self) {
        if let Some(child) = &mut self.child {
            let stopping = self.input.is_some();
            if stopping {
                tracing::info!(target: "velune_agent_runtime", event = "native_process_lifecycle",
                    phase = "stop_requested", reason = "rpc_shutdown",
                    process_id = %self.diagnostic_process_id, item_count = 1u64);
            }
            child.stop();
            if stopping && !self.exit_reported {
                self.exit_reported = true;
                let status = child.try_wait().ok().flatten();
                let (exit_code, signal) = diagnostic_exit_status(status.as_deref());
                tracing::info!(target: "velune_agent_runtime", event = "native_process_exit",
                    phase = if status.is_some() { "exited" } else { "exit_unconfirmed" },
                    reason = "requested_stop", process_id = %self.diagnostic_process_id,
                    exit_code, signal, item_count = 1u64);
            }
        }
        self.input.take();
        self.writes.clear();
    }
}

fn diagnostic_exit_status(status: Option<&str>) -> (Option<i32>, Option<i32>) {
    let status = status.unwrap_or_default();
    let exit_code = status
        .strip_prefix("exit status: ")
        .and_then(|code| code.parse().ok());
    let signal = status
        .strip_prefix("signal: ")
        .and_then(|value| value.split_whitespace().next())
        .and_then(|value| value.parse().ok());
    (exit_code, signal)
}

pub(crate) fn observe_request<T>(method: &str, request: impl FnOnce() -> Result<T>) -> Result<T> {
    let started = Instant::now();
    let result = request();
    let elapsed_ms = started.elapsed().as_millis();
    if let Err(error) = &result {
        tracing::warn!(target: "velune_agent_runtime", event = "native_rpc_failed", phase = "control_rpc",
            method, elapsed_ms, failure_kind = error.code());
    } else {
        tracing::debug!(target: "velune_agent_runtime", event = "native_rpc_completed", phase = "control_rpc",
            method, elapsed_ms);
    }
    result
}

impl Drop for RpcClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(super) fn admission_error(error: std::io::Error) -> Error {
    Error::with_code(
        format!("运行时请求尚未派发：{error}"),
        match error.kind() {
            std::io::ErrorKind::WouldBlock => "queue_full",
            std::io::ErrorKind::InvalidInput => "allocation_budget",
            std::io::ErrorKind::TimedOut => "timeout",
            _ => "transport",
        },
    )
}

#[cfg(test)]
mod admission_tests;

#[cfg(test)]
mod probe_tests;

#[cfg(test)]
use probe::receive_probe_output;
