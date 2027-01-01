use super::*;

impl Config {
    pub fn validate_sdk(&self) -> Result<()> {
        self.validate()?;
        let node = self
            .node_binary
            .as_ref()
            .ok_or_else(|| Error::Sdk("请配置所选运行时的 Node 可执行文件".into()))?;
        let entry = self
            .rpc_entry
            .as_ref()
            .ok_or_else(|| Error::Sdk("SDK 入口不可用".into()))?;
        let mut output = velune_process::command(node);
        output
            .arg(entry)
            .arg("--cli")
            .arg(&self.binary)
            .arg("--runtime-type")
            .arg(crate::version::RuntimeKind::Pi.id())
            .arg("--validate");
        let output = self.execution.output_with_settings(
            output,
            None,
            self.os_home.as_deref(),
            &self.environment_settings,
        );
        match output {
            Ok(_) => Ok(()),
            Err(error) => Err(Error::Sdk(format!("Pi SDK 入口验证失败：{error}"))),
        }
    }
}

impl Client {
    pub fn spawn(mut config: Config) -> Result<Self> {
        config.validate()?;
        let mcp = crate::mcp::Prepared::new(
            &config.mcp_servers,
            &config.execution,
            config.os_home.as_deref(),
        )
        .map_err(|error| Error::Sdk(error.to_string()))?;
        config.mcp_servers = mcp.servers.clone();
        let node = config
            .node_binary
            .as_ref()
            .ok_or_else(|| Error::Sdk("请配置所选运行时的 Node 可执行文件".into()))?;
        let entry = config
            .rpc_entry
            .as_ref()
            .ok_or_else(|| Error::Sdk("SDK 入口不可用".into()))?;
        let mut command = velune_process::command(node);
        command
            .arg(entry)
            .arg("--cli")
            .arg(&config.binary)
            .arg("--runtime-type")
            .arg(crate::version::RuntimeKind::Pi.id());
        for (name, path) in [
            ("--models-path", &config.models_path),
            ("--selection-file", &config.selection_file),
            ("--agent-dir", &config.agent_dir),
        ] {
            if let Some(path) = path {
                command.arg(name).arg(path);
            }
        }
        command.args(&config.session_resources.args);
        if let Some(value) = &config.provider {
            command.arg("--provider").arg(value);
        }
        if let Some(value) = &config.model {
            command.arg("--model").arg(value);
        }
        if let Some(value) = &config.session_dir {
            command.arg("--session-dir").arg(value);
        }
        if let Some(value) = &config.session {
            command.arg("--session").arg(value);
        }
        if config.side {
            command.arg("--side");
        }
        if let Some(value) = &config.name {
            command.arg("--name").arg(value);
        }
        if let Some(extension) = &config.extension {
            command.arg("--extension").arg(extension);
        }
        if let Some(dir) = &config.working_dir {
            command.current_dir(dir);
        }
        if let Some(agent_dir) = &config.agent_dir {
            command.env("PI_CODING_AGENT_DIR", agent_dir);
        }
        if let Some(token) = &config.gateway_token {
            command.env("VELUNE_GATEWAY_TOKEN", token);
        }
        let mcp_servers: serde_json::Map<String, Value> = config
            .mcp_servers
            .iter()
            .map(|server| (server.name.clone(), server.http()))
            .collect();
        command.env("VELUNE_MCP_SERVERS", Value::Object(mcp_servers).to_string());
        command.env(
            "VELUNE_PI_COMPACTION_RESERVES",
            serde_json::to_string(&config.model_compaction_reserves)?,
        );
        let prepared = config.execution.prepare_interactive(
            config.session_resources.launch(&config.execution, command),
            config.os_home.as_deref(),
            &config.environment_settings,
        )?;
        let crate::execution::InteractiveStream {
            child,
            input: stdin,
            stdout,
            stderr,
        } = prepared
            .spawn(STARTUP_TIMEOUT)
            .map_err(|error| match error {
                crate::execution::InteractiveSpawnError::Cloudflare(error) => {
                    Error::Execution(error)
                }
                crate::execution::InteractiveSpawnError::Process { source, .. } => {
                    Error::Io(source)
                }
            })?;
        let stderr = ClientStderr::new(stderr)?;
        let readiness = stdin.readiness.clone();
        let reader_readiness = readiness.clone();
        let (sender, incoming) = mpsc::sync_channel(64);
        let dispatcher = tracing::dispatcher::get_default(Clone::clone);
        let reader_span = tracing::info_span!(parent: None, "agent_runtime.rpc_reader");
        let stderr_for_reader = stderr.clone();
        thread::Builder::new()
            .name("velune-pi-rpc-reader".into())
            .spawn(move || tracing::dispatcher::with_default(&dispatcher, || {
                let _entered=reader_span.enter();
                let mut reader = BufReader::new(stdout);
                loop {
                    match read_record(&mut reader) {
                        Ok(None) => {
                            stderr_for_reader.wait_for_eof();
                            tracing::debug!(code="rpc_eof","Pi RPC reader closed");
                            let _ = reader_readiness.publish(&sender, Incoming::Closed);
                            break;
                        }
                        Ok(Some(mut line)) => {
                            if line.last() == Some(&b'\n') {
                                line.pop();
                            }
                            if line.last() == Some(&b'\r') {
                                line.pop();
                            }
                            match serde_json::from_slice::<Value>(&line) {
                                Ok(value) => {
                                    if reader_readiness.publish(&sender, Incoming::Record(value)).is_err() {
                                        break;
                                    }
                                }
                                Err(error) => {
                                    tracing::warn!(code="rpc_invalid_json","Pi RPC reader rejected invalid JSON");
                                    let _ = reader_readiness.publish(&sender, Incoming::Error(format!("invalid Pi RPC JSON record: {error}")));
                                    break;
                                }
                            }
                        }
                        Err(error) => {
                            tracing::warn!(code="rpc_read_failed",io_kind=?error.kind(),"Pi RPC reader I/O failed");
                            let _ = reader_readiness.publish(&sender, Incoming::Error(format!("Pi RPC read failed: {error}")));
                            break;
                        }
                    }
                }
            }))?;
        Ok(Self {
            port: None,
            child: Some(child),
            stdin: Some(stdin),
            readiness,
            incoming,
            pending: Default::default(),
            prepared_snapshot: None,
            startup_model: None,
            next_id: 1,
            stderr,
            terminal_error: None,
            terminal_reported: false,
            config,
            _mcp: mcp,
        })
    }

    #[cfg(test)]
    pub(crate) fn test_reader_failure_batch(&mut self, records: Vec<Value>) {
        let (sender, incoming) = mpsc::sync_channel(64);
        for record in records {
            sender.send(Incoming::Record(record)).unwrap();
        }
        sender
            .send(Incoming::Error("synthetic reader failure".into()))
            .unwrap();
        self.incoming = incoming;
    }

    fn child_exit_error(&mut self) -> Error {
        let detail = self.stderr.detail(true);
        let status = self
            .child
            .as_mut()
            .and_then(|child| child.try_wait().ok().flatten())
            .map(|status| format!("；进程状态：{status}"))
            .unwrap_or_default();
        if detail.is_empty() && status.is_empty() {
            Error::ChildExited
        } else if detail.is_empty() {
            Error::Transport(format!("Pi RPC child exited before responding{status}"))
        } else {
            Error::Transport(format!(
                "Pi RPC child exited before responding{status}；原始错误：{detail}"
            ))
        }
    }

    pub(super) fn terminate(&mut self, cause: Option<String>) -> Error {
        if let Some(error) = &self.terminal_error {
            return Error::Transport(error.clone());
        }
        self.stdin.take();
        if let Some(child) = &mut self.child {
            child.stop();
        }
        let exit = match self.child_exit_error() {
            Error::Transport(detail) => detail,
            error => error.to_string(),
        };
        let detail = cause.map_or_else(|| exit.clone(), |cause| format!("{cause}；{exit}"));
        self.terminal_error = Some(detail.clone());
        Error::Transport(detail)
    }
}
