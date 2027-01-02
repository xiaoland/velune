use super::*;

/// Only an existing session can reuse a projection. Observers borrow the
/// cancellation flag for startup and cannot supply a composition target.
pub enum CohubOpen<'a> {
    Draft {
        space_id: Option<&'a str>,
        model: Option<String>,
    },
    Resume {
        native_id: &'a str,
        space_id: Option<&'a str>,
        model: Option<String>,
        seed: Option<&'a CohubResumeSeed>,
    },
    Observe {
        native_id: &'a str,
        cancelled: &'a AtomicBool,
        seed: Option<&'a CohubResumeSeed>,
    },
}

impl CohubSession {
    pub fn open(config: &CohubConfig, runtime_id: &str, target: CohubOpen<'_>) -> Result<Self> {
        let (native_id, space_id, model_selection, seed, cancelled) = match target {
            CohubOpen::Draft { space_id, model } => (None, space_id, model, None, None),
            CohubOpen::Resume {
                native_id,
                space_id,
                model,
                seed,
            } => (Some(native_id), space_id, model, seed, None),
            CohubOpen::Observe {
                native_id,
                cancelled,
                seed,
            } => (Some(native_id), None, None, seed, Some(cancelled)),
        };
        if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            return Err(Error::new("Cohub 会话观察已关闭"));
        }
        config.validate()?;
        let helper = config
            .execution
            .join_path(&config.resources_directory, "cohub_rpc.mjs".as_ref());
        let mut command = velune_process::command(&config.node_binary);
        command.arg(&helper);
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
            .map_err(|error| Error::new(format!("Cohub RPC 进程启动失败：{error}")))?;
        let stdin = crate::transport::PipeWriter::new(
            child
                .take_stdin()
                .ok_or_else(|| Error::new("Cohub RPC stdin 不可用"))?,
        )
        .map_err(|error| Error::new(format!("Cohub RPC 输入管道创建失败：{error}")))?;
        if !prepared.input_prefix.is_empty() {
            stdin
                .write(prepared.input_prefix, Instant::now() + STARTUP_TIMEOUT)
                .map_err(|error| Error::new(format!("Cohub RPC 启动数据写入失败：{error}")))?;
        }
        let stdout = child
            .take_stdout()
            .ok_or_else(|| Error::new("Cohub RPC stdout 不可用"))?;
        let stderr_pipe = child
            .take_stderr()
            .ok_or_else(|| Error::new("Cohub RPC stderr 不可用"))?;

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
            .name("velune-cohub-rpc-stderr".into())
            .spawn(move || {
                let mut pipe = stderr_pipe;
                let mut chunk = [0_u8; 8192];
                loop {
                    match pipe.read(&mut chunk) {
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
            })
            .map_err(|error| Error::new(format!("Cohub RPC stderr 线程启动失败：{error}")))?;

        let readiness = stdin.readiness.clone();
        let reader_readiness = readiness.clone();
        let (sender, incoming) = mpsc::sync_channel(128);
        let stderr_for_reader = Arc::clone(&stderr);
        thread::Builder::new()
            .name("velune-cohub-rpc-reader".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    let mut line = String::new();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            let (state, ready) = &*stderr_for_reader;
                            if let Ok(state) = state.lock() {
                                let _ = ready.wait_timeout_while(
                                    state,
                                    Duration::from_millis(100),
                                    |state| !state.done,
                                );
                            }
                            let _ = reader_readiness.publish(&sender, Incoming::Closed);
                            break;
                        }
                        Ok(_) => match serde_json::from_str::<Value>(line.trim_end()) {
                            Ok(value) => {
                                if reader_readiness
                                    .publish(&sender, Incoming::Record(value))
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            Err(error) => {
                                let _ = reader_readiness.publish(
                                    &sender,
                                    Incoming::Error(format!("Cohub RPC 返回无效 JSON：{error}")),
                                );
                                break;
                            }
                        },
                        Err(error) => {
                            let _ = reader_readiness.publish(
                                &sender,
                                Incoming::Error(format!("Cohub RPC 读取失败：{error}")),
                            );
                            break;
                        }
                    }
                }
            })
            .map_err(|error| Error::new(format!("Cohub RPC reader 线程启动失败：{error}")))?;

        let mut session = Self {
            child,
            stdin: Some(stdin),
            readiness,
            incoming,
            pending: Default::default(),
            queued_prompts: VecDeque::new(),
            pending_prompts: VecDeque::new(),
            prompt_results: Vec::new(),
            prompt_deadline: None,
            next_prompt_ticket: 1,
            next_id: 1,
            stderr,
            terminal_error: None,
            projection: TranscriptProjection::default(),
            base_messages: Vec::new(),
            base_executions: Executions::default(),
            dirty_message: 0,
            dirty_execution: 0,
            snapshot: None,
            conversation: seed.map(|seed| seed.conversation.clone()),
            draft_initiator: None,
            runtime_id: runtime_id.to_owned(),
            turn_agent: None,
            prompt_scope: (None, None),
            model_selection,
            space_id: space_id.map(str::to_owned),
            session_id: None,
            native_id: native_id.map(str::to_owned),
            deferred_native_id: None,
            turn_running: false,
            historical_active_turn: None,
            revision: 0,
            retained_usage: Default::default(),
            session_cost_micro_usd: seed.and_then(|seed| seed.session_cost),
            observed_costs: Default::default(),
            head_sequence: seed.and_then(|seed| seed.basis.head_sequence),
        };

        let mut helper_cfg = config.helper_request("rpc");
        helper_cfg["runtimeId"] = Value::String(runtime_id.to_owned());
        let seed = seed.map(CohubResumeSeed::bridge_value);
        let timeout = if native_id.is_some() && seed.is_none() {
            HISTORY_TIMEOUT
        } else {
            STARTUP_TIMEOUT
        };
        let data = session.request(
            json!({
                "type": "init",
                "config": helper_cfg,
                "spaceId": space_id,
                "nativeId": native_id,
                "seed": seed,
                "streamUpdates": true,
            }),
            timeout,
            cancelled,
        )?;
        if let Some(id) = data["spaceId"].as_str() {
            session.space_id = Some(id.to_owned());
        }
        if let Some(id) = data["sessionId"].as_str() {
            session.session_id = Some(id.to_owned());
        }
        if let Some(id) = data["nativeId"].as_str() {
            session.native_id = Some(id.to_owned());
        }
        session.drain_events()?;
        Ok(session)
    }
}
