use super::config::CohubConfig;
use crate::{
    native::{Error, Result},
    probe::ProbeBudget,
    process_tree::ProcessTree,
    transport::PipeWriter,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Read},
    process::{ExitStatus, Stdio},
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const MAX_IN_FLIGHT: usize = 4;
const REUSE_IDLE: Duration = Duration::from_secs(85);
type PoolEntry = (CohubConfig, Entry);
static POOL: Mutex<Vec<PoolEntry>> = Mutex::new(Vec::new());

enum Entry {
    Worker(Arc<Worker>),
    LegacyUntil(Instant),
}

const STDERR_TAIL_BYTES: usize = 1024;
const STDERR_TAIL_LINES: usize = 3;
const STDERR_LINE_CHARS: usize = 160;

struct State {
    ready: bool,
    closed: bool,
    // Why the helper stopped, shown to every request it was still serving.
    ended: Option<String>,
    handshake_deadline: Instant,
    last_response: Instant,
    next_id: u64,
    pending: HashMap<u64, mpsc::Sender<Value>>,
}

struct Worker {
    child: Mutex<ProcessTree>,
    stdin: PipeWriter,
    state: Mutex<State>,
    changed: Condvar,
    stderr: Mutex<Option<thread::JoinHandle<Vec<u8>>>>,
}

/// Keeps only the last few bytes of helper stderr, without ever storing the rest.
fn read_stderr_tail(mut stderr: impl Read) -> Vec<u8> {
    let mut tail = Vec::new();
    let mut chunk = [0_u8; 512];
    while let Ok(read) = stderr.read(&mut chunk)
        && read > 0
    {
        tail.extend_from_slice(&chunk[..read]);
        if tail.len() > STDERR_TAIL_BYTES {
            tail.drain(..tail.len() - STDERR_TAIL_BYTES);
        }
    }
    tail
}

/// Stderr may carry credentials, so lines that mention them are dropped and any long
/// token-like run is masked before the tail can reach a problem record.
fn describe_stderr(tail: &[u8]) -> String {
    const SENSITIVE: [&str; 6] = [
        "token",
        "secret",
        "password",
        "authorization",
        "bearer",
        "cookie",
    ];
    let text = String::from_utf8_lossy(tail);
    let lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let lines = lines[lines.len().saturating_sub(STDERR_TAIL_LINES)..]
        .iter()
        .map(|line| {
            let lower = line.to_lowercase();
            if SENSITIVE.iter().any(|word| lower.contains(word)) {
                return "（含敏感词，已省略）".to_owned();
            }
            let mut masked = String::new();
            let mut run = String::new();
            for ch in line.chars().chain(std::iter::once(' ')) {
                if ch.is_ascii_alphanumeric() || "_-.=+/".contains(ch) {
                    run.push(ch);
                    continue;
                }
                masked.push_str(if run.len() >= 24 { "…" } else { &run });
                run.clear();
                masked.push(ch);
            }
            masked.pop();
            masked.chars().take(STDERR_LINE_CHARS).collect()
        })
        .collect::<Vec<String>>();
    if lines.is_empty() {
        String::new()
    } else {
        format!("；stderr 末尾：{}", lines.join(" | "))
    }
}

fn describe_exit(status: Option<ExitStatus>) -> String {
    let Some(status) = status else {
        return "退出状态不可用".into();
    };
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return format!("信号 {signal}");
    }
    status
        .code()
        .map_or_else(|| "退出状态不可用".into(), |code| format!("退出码 {code}"))
}

fn transport(error: impl std::fmt::Display) -> Error {
    Error::with_code(format!("Cohub 历史进程通信失败：{error}"), "transport")
}

fn timed_out(stage: &str) -> Error {
    Error::with_code(format!("{stage}超时"), "timeout")
}

impl Worker {
    fn spawn(config: &CohubConfig, budget: &ProbeBudget) -> Result<Arc<Self>> {
        let mut command = super::history::helper_command(config);
        command.arg("--serve");
        let prepared = config.execution.prepare_with_settings(
            command,
            config.os_home.as_deref(),
            &config.environment_settings,
        )?;
        let mut command = prepared.command;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = ProcessTree::spawn(&mut command).map_err(transport)?;
        let stdin = PipeWriter::new(child.take_stdin().expect("piped stdin")).map_err(transport)?;
        if !prepared.input_prefix.is_empty() {
            stdin
                .write(prepared.input_prefix, Instant::now() + budget.remaining())
                .map_err(transport)?;
        }
        let stdout = child.take_stdout().expect("piped stdout");
        let stderr = child.take_stderr().expect("piped stderr");
        let handshake_timeout = if config.execution.is_local() {
            Duration::from_millis(750)
        } else {
            Duration::from_secs(3)
        };
        let worker = Arc::new(Self {
            child: Mutex::new(child),
            stdin,
            state: Mutex::new(State {
                ready: false,
                closed: false,
                ended: None,
                handshake_deadline: Instant::now() + handshake_timeout.min(budget.remaining()),
                last_response: Instant::now(),
                next_id: 0,
                pending: HashMap::new(),
            }),
            changed: Condvar::new(),
            stderr: Mutex::new(None),
        });
        *worker.stderr.lock().unwrap() = Some(
            thread::Builder::new()
                .name("velune-cohub-history-stderr".into())
                .spawn(move || read_stderr_tail(stderr))
                .map_err(transport)?,
        );
        let reader = Arc::downgrade(&worker);
        thread::Builder::new()
            .name("velune-cohub-history-reader".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Some(worker) = reader.upgrade() else {
                        return;
                    };
                    let frame = line.and_then(|line| {
                        serde_json::from_str::<Value>(&line).map_err(io::Error::other)
                    });
                    let Ok(frame) = frame else {
                        worker.close("进程输出了无法识别的数据");
                        break;
                    };
                    let mut state = worker.state.lock().unwrap();
                    if state.closed {
                        break;
                    }
                    if !state.ready && frame["type"] == "ready" && frame["protocol"] == 1 {
                        state.ready = true;
                    } else if state.ready
                        && let Some(id) = frame["id"].as_u64()
                    {
                        state.last_response = Instant::now();
                        if let Some(waiter) = state.pending.remove(&id) {
                            let _ = waiter.send(frame);
                        }
                    } else {
                        drop(state);
                        worker.close("进程输出了无法识别的数据");
                        break;
                    }
                    worker.changed.notify_all();
                }
                if let Some(worker) = reader.upgrade() {
                    let status = {
                        let mut child = worker.child.lock().unwrap();
                        child.stop();
                        child.status()
                    };
                    let stderr = worker.stderr.lock().unwrap().take();
                    let tail = stderr.and_then(|reader| reader.join().ok()).unwrap_or_default();
                    worker.stop(&format!(
                        "进程已退出（{}）{}",
                        describe_exit(status),
                        describe_stderr(&tail)
                    ));
                    if worker.state.lock().unwrap().ready {
                        POOL.lock().unwrap().retain(|(_, entry)| {
                            !matches!(entry, Entry::Worker(current) if Arc::ptr_eq(current, &worker))
                        });
                    }
                }
            })
            .map_err(transport)?;
        Ok(worker)
    }

    /// Fails every request still waiting on this helper; the first reason wins.
    fn close(&self, reason: &str) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        state.ended.get_or_insert_with(|| reason.to_owned());
        state.pending.clear();
        self.changed.notify_all();
    }

    fn stop(&self, reason: &str) {
        self.close(reason);
        self.child.lock().unwrap().stop();
    }

    fn reusable(&self) -> bool {
        let state = self.state.lock().unwrap();
        !state.closed && (!state.pending.is_empty() || state.last_response.elapsed() < REUSE_IDLE)
    }

    fn ready(&self, budget: &ProbeBudget) -> Result<bool> {
        let state = self.state.lock().unwrap();
        let remaining = state
            .handshake_deadline
            .saturating_duration_since(Instant::now());
        let (mut state, _) = self
            .changed
            .wait_timeout_while(state, remaining.min(budget.remaining()), |state| {
                !state.ready && !state.closed
            })
            .unwrap();
        if budget.finished() {
            return Err(timed_out("等待历史助手握手"));
        }
        if !state.ready {
            state.closed = true;
            self.changed.notify_all();
        }
        Ok(state.ready)
    }

    fn forget_request(&self, id: u64) {
        self.state.lock().unwrap().pending.remove(&id);
        self.changed.notify_all();
    }

    fn request(&self, request: &Value, budget: &ProbeBudget) -> Result<Option<Value>> {
        let (id, receiver) = {
            let state = self.state.lock().unwrap();
            let (mut state, _) = self
                .changed
                .wait_timeout_while(state, budget.remaining(), |state| {
                    !state.closed && state.pending.len() >= MAX_IN_FLIGHT
                })
                .unwrap();
            if budget.finished() {
                return Err(timed_out("等待历史助手接纳请求"));
            }
            if state.closed
                || (state.pending.is_empty() && state.last_response.elapsed() >= REUSE_IDLE)
            {
                return Ok(None);
            }
            state.next_id += 1;
            let id = state.next_id;
            let (sender, receiver) = mpsc::channel();
            state.pending.insert(id, sender);
            (id, receiver)
        };
        let mut frame =
            serde_json::to_vec(&json!({ "id": id, "request": request })).expect("JSON request");
        frame.push(b'\n');
        if let Err(error) = self.stdin.write(frame, Instant::now() + budget.remaining()) {
            if error.kind() == io::ErrorKind::TimedOut {
                self.forget_request(id);
                return Err(timed_out("写入历史请求"));
            }
            self.stop("写入请求失败，进程已被回收");
            return Err(transport(error));
        }
        match receiver.recv_timeout(budget.remaining()) {
            Ok(value) => Ok(Some(value)),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.forget_request(id);
                Err(timed_out("等待历史助手响应"))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(transport(
                self.state
                    .lock()
                    .unwrap()
                    .ended
                    .as_deref()
                    .unwrap_or("进程已停止"),
            )),
        }
    }
}

pub(super) fn request(
    config: &CohubConfig,
    payload: &Value,
    budget: &ProbeBudget,
) -> Result<Option<Value>> {
    if matches!(
        config.execution,
        crate::execution::ExecutionTarget::CloudflareSandbox(_)
    ) {
        return Ok(None);
    }
    loop {
        if budget.finished() {
            return Err(timed_out("分配历史助手"));
        }
        let worker = {
            let mut pool = POOL.lock().unwrap();
            pool.retain(|(_, entry)| match entry {
                Entry::Worker(worker) => worker.reusable(),
                Entry::LegacyUntil(until) => *until > Instant::now(),
            });
            match pool.iter().find(|(key, _)| key == config) {
                Some((_, Entry::Worker(worker))) => Arc::clone(worker),
                Some((_, Entry::LegacyUntil(_))) => return Ok(None),
                None => {
                    let Ok(worker) = Worker::spawn(config, budget) else {
                        return Ok(None);
                    };
                    pool.push((config.clone(), Entry::Worker(Arc::clone(&worker))));
                    worker
                }
            }
        };

        if !worker.ready(budget)? {
            let mut pool = POOL.lock().unwrap();
            if let Some((_, entry)) = pool.iter_mut().find(|(key, _)| key == config)
                && matches!(entry, Entry::Worker(current) if Arc::ptr_eq(current, &worker))
            {
                *entry = Entry::LegacyUntil(Instant::now() + REUSE_IDLE);
            }
            drop(pool);
            worker.stop("握手未完成，改用单次进程");
            return Ok(None);
        }

        if let Some(mut frame) = worker.request(payload, budget)? {
            if frame["ok"] == true {
                return Ok(Some(frame["data"].take()));
            }
            let code = match frame["code"].as_str() {
                Some("not_authenticated") => "not_authenticated",
                Some("auth_expired") => "auth_expired",
                Some("auth_refresh_failed") => "auth_refresh_failed",
                Some("fork_created") => "fork_created",
                _ => "cohub_history_failed",
            };
            let detail = frame["error"].as_str().unwrap_or("Cohub 历史请求失败");
            return Err(Error::with_code(detail, code));
        }
    }
}
