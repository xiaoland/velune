use super::config::CohubConfig;
use crate::native::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    io::{BufRead, BufReader, Read},
    process::Stdio,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};
use velune_conversation::authentication::{AuthenticationEvent, LoginProgress};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeAuthStatus {
    pub configured: bool,
    pub account_label: Option<String>,
    pub username: Option<String>,
    pub endpoint: String,
    pub can_login: bool,
    pub can_logout: bool,
    pub detail: Option<String>,
}

pub fn inspect(config: &CohubConfig) -> Result<RuntimeAuthStatus> {
    run_auth_operation(config, "inspect")
}

pub fn logout(config: &CohubConfig) -> Result<RuntimeAuthStatus> {
    run_auth_operation(config, "logout")
}

fn run_auth_operation(config: &CohubConfig, operation: &str) -> Result<RuntimeAuthStatus> {
    config.validate()?;
    let helper = config
        .execution
        .join_path(&config.resources_directory, "cohub_auth.mjs".as_ref());
    let mut command = velune_process::command(&config.node_binary);
    command.arg(&helper);
    let input = serde_json::to_vec(&config.helper_request(operation))
        .map_err(|error| Error::new(format!("Cohub 认证请求编码失败：{error}")))?;
    let output = config.execution.output_with_settings(
        command,
        Some(input),
        config.os_home.as_deref(),
        &config.environment_settings,
    )?;
    serde_json::from_slice(&output)
        .map_err(|error| Error::new(format!("Cohub 认证状态返回无效结果：{error}")))
}

pub struct CohubLogin {
    child: crate::process_tree::ProcessTree,
    input: Option<crate::transport::PipeWriter>,
    events: Receiver<std::result::Result<AuthenticationEvent, String>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    finished: bool,
}

impl CohubLogin {
    pub fn start(config: &CohubConfig) -> Result<Self> {
        config.validate()?;
        let helper = config
            .execution
            .join_path(&config.resources_directory, "cohub_auth.mjs".as_ref());
        let request_json = serde_json::to_string(&config.helper_request("start"))
            .map_err(|error| Error::new(format!("Cohub 登录请求编码失败：{error}")))?;
        let mut command = velune_process::command(&config.node_binary);
        command
            .arg(&helper)
            .arg("--stream-events")
            .arg("--request-json")
            .arg(request_json);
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
        let mut child = crate::process_tree::ProcessTree::spawn(&mut command)
            .map_err(|error| Error::new(format!("Cohub 登录进程启动失败：{error}")))?;
        let input = crate::transport::PipeWriter::new(
            child
                .take_stdin()
                .ok_or_else(|| Error::new("Cohub 登录输入流不可用"))?,
        )
        .map_err(|error| Error::new(format!("Cohub 登录输入管道创建失败：{error}")))?;
        if !prepared.input_prefix.is_empty() {
            input
                .write(
                    prepared.input_prefix,
                    Instant::now() + Duration::from_secs(15),
                )
                .map_err(|error| Error::new(format!("Cohub 登录启动数据写入失败：{error}")))?;
        }
        let stdout = child
            .take_stdout()
            .ok_or_else(|| Error::new("Cohub 登录输出流不可用"))?;
        let mut stderr_pipe = child
            .take_stderr()
            .ok_or_else(|| Error::new("Cohub 登录错误流不可用"))?;

        let stderr_state = Arc::new(Mutex::new(Vec::new()));
        let stderr_copy = Arc::clone(&stderr_state);
        std::thread::Builder::new()
            .name("velune-cohub-auth-stderr".into())
            .spawn(move || {
                let mut buffer = [0_u8; 4096];
                while let Ok(size) = stderr_pipe.read(&mut buffer) {
                    if size == 0 {
                        break;
                    }
                    if let Ok(mut value) = stderr_copy.lock() {
                        let remaining = 65536usize.saturating_sub(value.len());
                        value.extend_from_slice(&buffer[..size.min(remaining)]);
                    }
                }
            })
            .map_err(|error| Error::new(format!("Cohub 登录错误读取线程启动失败：{error}")))?;

        let (sender, events) = mpsc::sync_channel(32);
        std::thread::Builder::new()
            .name("velune-cohub-auth-reader".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    let mut bytes = Vec::new();
                    match reader.read_until(b'\n', &mut bytes) {
                        Ok(0) => break,
                        Ok(_) if bytes.last() == Some(&b'\n') => {
                            let event = serde_json::from_slice::<AuthenticationEvent>(&bytes)
                                .map_err(|error| error.to_string());
                            if sender.send(event).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = sender.send(Err(format!("Cohub 登录事件读取失败：{error}")));
                            break;
                        }
                        Ok(_) => {
                            let _ = sender.send(Err("Cohub 登录事件流提前结束".into()));
                            break;
                        }
                    }
                }
            })
            .map_err(|error| Error::new(format!("Cohub 登录事件读取线程启动失败：{error}")))?;

        Ok(Self {
            child,
            input: Some(input),
            events,
            stderr: stderr_state,
            finished: false,
        })
    }

    pub fn is_running(&self) -> bool {
        !self.finished
    }

    pub fn poll(&mut self) -> std::result::Result<LoginProgress, String> {
        let mut events = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            let event = event.map_err(|detail| format!("Cohub 登录事件格式无效：{detail}"))?;
            if matches!(event, AuthenticationEvent::Finished { .. }) {
                self.finished = true;
            }
            events.push(event);
        }
        if !self.finished
            && let Some(status) = self
                .child
                .try_wait()
                .map_err(|error| format!("Cohub 登录进程状态不可用：{error}"))?
        {
            match self.events.recv_timeout(Duration::from_millis(50)) {
                Ok(Ok(event)) => {
                    if matches!(event, AuthenticationEvent::Finished { .. }) {
                        self.finished = true;
                    }
                    events.push(event);
                }
                Ok(Err(detail)) => {
                    self.finished = true;
                    events.push(AuthenticationEvent::result(
                        false,
                        Some(format!("Cohub 登录失败（{status}）：{detail}")),
                        false,
                    ));
                }
                Err(_) => {
                    self.finished = true;
                    let detail = self
                        .stderr
                        .lock()
                        .ok()
                        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
                        .unwrap_or_default();
                    let msg = if detail.is_empty() {
                        format!("Cohub 登录进程已退出（{status}）")
                    } else {
                        format!("Cohub 登录失败（{status}）：{detail}")
                    };
                    events.push(AuthenticationEvent::result(false, Some(msg), false));
                }
            }
        }
        Ok(LoginProgress {
            running: !self.finished,
            events,
        })
    }

    pub fn cancel(&mut self) -> std::result::Result<(), String> {
        if let Some(input) = &self.input
            && let Ok(frame) = input.encode_json(
                &json!({"type": "cancel"}),
                crate::transport::WriteClass::ProtocolReplyCancel,
                4096,
                Instant::now() + Duration::from_secs(2),
            )
        {
            let _ = input.try_enqueue(
                frame,
                crate::transport::WriteClass::ProtocolReplyCancel,
                Instant::now() + Duration::from_secs(2),
            );
        }
        self.input.take();
        self.child.stop();
        self.finished = true;
        Ok(())
    }
}

impl Drop for CohubLogin {
    fn drop(&mut self) {
        self.input.take();
        self.child.stop();
    }
}
