use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use velune_process::GroupedChild;

use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::ChildStdin,
    sync::mpsc,
};
use velune_ai::NativeErrorKind;

use super::{ClaudeCodeConfig, mcp};

const MAX_LINE: usize = 8 * 1024 * 1024;

pub(super) enum Event {
    Cli(Value),
    Tool(mcp::ToolCall),
    End,
}

pub(super) struct RunControl {
    child: std::sync::Weak<Mutex<GroupedChild>>,
    bridge: tokio::task::AbortHandle,
    reader: tokio::task::AbortHandle,
}
impl RunControl {
    pub(super) fn stop(&self) {
        if let Some(child) = self.child.upgrade() {
            child.lock().unwrap().stop();
        }
        self.bridge.abort();
        self.reader.abort();
    }
}

pub(super) struct CliProcess {
    child: Arc<Mutex<GroupedChild>>,
    input: ChildStdin,
    pub(super) events: mpsc::Receiver<Event>,
    bridge: tokio::task::JoinHandle<()>,
    reader: tokio::task::JoinHandle<()>,
    _directory: RunDirectory,
}

impl Drop for CliProcess {
    fn drop(&mut self) {
        self.child.lock().unwrap().stop();
        self.bridge.abort();
        self.reader.abort();
    }
}

impl CliProcess {
    pub(super) async fn write(&mut self, value: &Value) -> Result<(), NativeErrorKind> {
        let bytes = serde_json::to_vec(value).map_err(|_| NativeErrorKind::InvalidInput)?;
        self.input
            .write_all(&bytes)
            .await
            .map_err(|_| NativeErrorKind::Transport)?;
        self.input
            .write_all(b"\n")
            .await
            .map_err(|_| NativeErrorKind::Transport)?;
        self.input
            .flush()
            .await
            .map_err(|_| NativeErrorKind::Transport)
    }

    pub(super) fn control(&self) -> RunControl {
        RunControl {
            child: Arc::downgrade(&self.child),
            bridge: self.bridge.abort_handle(),
            reader: self.reader.abort_handle(),
        }
    }

    pub(super) async fn spawn(
        config: &ClaudeCodeConfig,
        body: &Value,
        cwd: Option<&Path>,
        resume: Option<&Path>,
    ) -> Result<Self, NativeErrorKind> {
        let directory_nonce = token().map_err(|_| NativeErrorKind::Transport)?;
        let token = token().map_err(|_| NativeErrorKind::Transport)?;
        let directory = std::env::temp_dir().join(format!("velune-claude-{directory_nonce}"));
        #[cfg(unix)]
        let created = {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(&directory)
        };
        #[cfg(not(unix))]
        let created = std::fs::DirBuilder::new().create(&directory);
        created.map_err(|_| NativeErrorKind::Transport)?;
        let directory = RunDirectory(directory);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|_| NativeErrorKind::Transport)?;
        let address = listener
            .local_addr()
            .map_err(|_| NativeErrorKind::Transport)?;
        let (sender, events) = mpsc::channel(64);
        let output_sender = sender.clone();
        let (app, config_path) = mcp::bridge(body, sender, &directory.0, address, &token)?;
        let command = velune_process::command(&config.executable);
        let mut command = tokio::process::Command::from(command);
        command.args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--strict-mcp-config",
            "--tools",
            "",
            "--disallowedTools",
            "EndConversation",
            "--no-chrome",
            "--allowedTools",
            "mcp__velune__*",
            "--permission-mode",
            "dontAsk",
            "--setting-sources",
            "",
            "--settings",
            "{\"disableAllHooks\":true}",
        ]);
        if let Some(model) = body["model"].as_str() {
            command.arg("--model").arg(model);
        }
        command
            .arg("--mcp-config")
            .arg(config_path)
            .current_dir(cwd.unwrap_or(&directory.0))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        if let Some(resume) = resume {
            command.arg("--resume").arg(resume);
        } else {
            command.arg("--no-session-persistence");
        }
        command.env_clear();
        for key in ["PATH", "HOME", "USER", "LOGNAME"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        #[cfg(windows)]
        for key in ["SystemRoot", "WINDIR"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        if let Some(dir) = &config.config_dir {
            command.env("CLAUDE_CONFIG_DIR", dir);
        }
        if let Some(max) = body["max_tokens"].as_u64() {
            command.env("CLAUDE_CODE_MAX_OUTPUT_TOKENS", max.to_string());
        }
        command
            .env("CLAUDE_CODE_ENTRYPOINT", "velune")
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .env("DISABLE_AUTOUPDATER", "1");
        if !body["system"].is_null() {
            let system = match &body["system"] {
                Value::String(value) => value.clone(),
                Value::Array(values) => values
                    .iter()
                    .filter_map(|block| block["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
                _ => return Err(NativeErrorKind::InvalidInput),
            };
            let system_path = directory.0.join("system.txt");
            std::fs::write(&system_path, system).map_err(|_| NativeErrorKind::Transport)?;
            command.arg("--append-system-prompt-file").arg(system_path);
        }
        if let Some(effort) = body["output_config"]["effort"].as_str() {
            command.arg("--effort").arg(effort);
        }
        let mut child = GroupedChild::spawn(&mut command).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                NativeErrorKind::Unsupported
            } else {
                NativeErrorKind::Transport
            }
        })?;
        let input = child.take_stdin().unwrap();
        let output = child.take_stdout().unwrap();
        let bridge = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let reader = tokio::spawn(async move {
            let mut reader = BufReader::new(output);
            let mut line = Vec::new();
            loop {
                line.clear();
                match (&mut reader)
                    .take((MAX_LINE + 1) as u64)
                    .read_until(b'\n', &mut line)
                    .await
                {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if line.len() > MAX_LINE {
                            break;
                        }
                        match serde_json::from_slice(&line) {
                            Ok(value) => {
                                if output_sender.send(Event::Cli(value)).await.is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
            }
            let _ = output_sender.send(Event::End).await;
        });
        Ok(Self {
            child: Arc::new(Mutex::new(child)),
            input,
            events,
            bridge,
            reader,
            _directory: directory,
        })
    }
}

struct RunDirectory(PathBuf);

impl Drop for RunDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn token_id() -> String {
    token().unwrap_or_else(|_| {
        format!(
            "{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        )
    })
}

fn token() -> Result<String, ()> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|_| ())?;
    Ok(bytes.iter().map(|v| format!("{v:02x}")).collect())
}
