use super::*;

impl NativeSession {
    pub fn refresh_executables_on_restart(
        &mut self,
        refresh: impl Fn(&NativeConfig) -> Result<RefreshedExecutables> + Send + 'static,
    ) {
        self.refresh_executables = Some(Box::new(refresh));
    }

    pub fn connect(config: NativeConfig) -> Result<Self> {
        Self::connect_with_observed_version(config, None)
    }

    /// The caller can supply a validated version of the file selected for this launch.
    pub fn connect_with_observed_version(
        config: NativeConfig,
        version: Option<String>,
    ) -> Result<Self> {
        Self::connect_bootstrap(config, version, None)
    }

    pub(super) fn connect_bootstrap(
        mut config: NativeConfig,
        version: Option<String>,
        catalog_model: Option<&str>,
    ) -> Result<Self> {
        for path in [
            &config.binary,
            &config.agent_dir,
            &config.resources_directory,
            &config.projection_directory,
        ] {
            if config.execution.validate_path(path).is_err() {
                return Err(Error::new("运行时路径必须为绝对路径"));
            }
        }
        let actual_version = Self::launch_version(&config, version)?;
        let host_mcp_requested = !config.mcp_servers.is_empty();
        let mcp = crate::mcp::Prepared::new(
            &config.mcp_servers,
            &config.execution,
            config.os_home.as_deref(),
        )?;
        config.mcp_servers = mcp.servers.clone();
        let default_cwd = if config.execution.is_local() {
            std::env::current_dir()
                .map_err(|error| Error::new(format!("运行时默认工作目录不可用：{error}")))?
        } else if let Some(home) = &config.os_home {
            home.clone()
        } else {
            let bytes = config
                .execution
                .output(velune_process::command("pwd"), None, None)?;
            let cwd = std::str::from_utf8(&bytes)
                .map_err(|_| Error::new("远端工作目录不是有效文本"))?
                .trim_end_matches(['\r', '\n']);
            let path = PathBuf::from(cwd);
            if config.execution.validate_path(&path).is_err() {
                return Err(Error::new("远端工作目录不是绝对路径"));
            }
            path
        };
        let selected_gateway = config.gateway.take();
        let mut active = config.clone();
        let tunnel = if matches!(config.kind, NativeKind::Codex166) {
            if let Some(gateway) = selected_gateway.as_ref() {
                let tunnel =
                    crate::execution::LoopbackTunnel::open(&config.execution, &gateway.endpoint)?;
                let mut injection = gateway.clone();
                injection.endpoint = tunnel.endpoint().into();
                active.gateway = Some(injection);
                Self::codex_write_roles(&active)?;
                Some(tunnel)
            } else {
                None
            }
        } else {
            None
        };
        let (rpc, dsh_history_overlay) = Self::spawn_rpc(&active, None, catalog_model)?;
        let mut session =
            Self::with_rpc(config, default_cwd, rpc, dsh_history_overlay, tunnel, mcp)?;
        session.detached.host_mcp_requested = host_mcp_requested;
        session.claude_set_version_capabilities(&actual_version);
        session.initialize()?;
        session.config.gateway = selected_gateway;
        Ok(session)
    }

    fn launch_version(config: &NativeConfig, observed: Option<String>) -> Result<String> {
        if let Some(version) = observed {
            let adapter = crate::version::variant(config.kind.runtime_kind());
            if adapter.versions.contains(&version) {
                return Ok(version);
            }
            return Err(Error::new("已确认的运行时版本与当前运行时类型不兼容"));
        }
        // The `--version` process is a launch of its own. The answer holds until the
        // executable changes, which a new modification time or an expiry shows.
        static KNOWN: std::sync::Mutex<
            Option<std::collections::HashMap<String, (std::time::Instant, String)>>,
        > = std::sync::Mutex::new(None);
        const KNOWN_FOR: std::time::Duration = std::time::Duration::from_secs(600);
        let modified = config
            .execution
            .is_local()
            .then(|| {
                std::fs::metadata(&config.binary)
                    .and_then(|meta| meta.modified())
                    .ok()
            })
            .flatten();
        let key = format!(
            "{:?}",
            (
                config.kind.runtime_kind(),
                &config.binary,
                &config.node_binary,
                &config.execution,
                &config.os_home,
                &config.environment_settings,
                modified,
            )
        );
        if let Some((at, version)) = KNOWN
            .lock()
            .expect("version memo")
            .get_or_insert_default()
            .get(&key)
            && at.elapsed() < KNOWN_FOR
        {
            return Ok(version.clone());
        }
        let version = crate::version::check_version_at(
            config.kind.runtime_kind(),
            &config.binary,
            config.node_binary.as_deref(),
            &config.execution,
            config.os_home.as_deref(),
            &config.environment_settings,
        )?;
        KNOWN
            .lock()
            .expect("version memo")
            .get_or_insert_default()
            .insert(key, (std::time::Instant::now(), version.clone()));
        Ok(version)
    }

    pub(super) fn with_rpc(
        config: NativeConfig,
        default_cwd: PathBuf,
        rpc: rpc::RpcClient,
        dsh_history_overlay: bool,
        tunnel: Option<crate::execution::LoopbackTunnel>,
        mcp: crate::mcp::Prepared,
    ) -> Result<Self> {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes)
            .map_err(|error| Error::new(format!("运行时会话身份生成失败：{error}")))?;
        Ok(Self {
            config,
            refresh_executables: None,
            default_cwd,
            rpc,
            dependencies: None,
            snapshot: None,
            native_id: None,
            turn_id: None,
            deepseek_prompt_confirmation: None,
            interactions: BTreeMap::new(),
            available_models: Vec::new(),
            data: NativeData::default(),
            interaction_sequence: 0,
            live_interaction_sequence: 0,
            failed: false,
            native_selection: None,
            native_provider: None,
            shadowed_mcp_servers: std::collections::BTreeSet::new(),
            compaction_message_id: None,
            compacting: false,
            sub_agents: std::collections::BTreeSet::new(),
            restart_required: false,
            reported: None,
            process_ended: false,
            gateway_turn: tunnel.is_some(),
            dsh_history_overlay,
            projecting_history: false,
            dsh_usage_anchor: None,
            usage_reads: Default::default(),
            resumed_user: None,
            resumed_execution_members: Vec::new(),
            side: false,
            codex: Default::default(),
            claude: Default::default(),
            detached: Default::default(),
            tunnel,
            _mcp: mcp,
            _creation_cleanup: None,
            epoch: format!("{:x}", u64::from_le_bytes(bytes)),
        })
    }

    pub(super) fn claude_set_version_capabilities(&mut self, actual_version: &str) {
        if self.config.kind == NativeKind::ClaudeCode
            && let Ok(version) = semver::Version::parse(actual_version)
        {
            self.claude.task_stop_capable = version >= semver::Version::new(2, 1, 292);
            self.claude.background_followup_capable = version >= semver::Version::new(2, 1, 327);
        }
    }

    fn spawn_rpc(
        config: &NativeConfig,
        session: Option<&SessionLaunch<'_>>,
        catalog_model: Option<&str>,
    ) -> Result<(rpc::RpcClient, bool)> {
        let mut command = match config.kind {
            NativeKind::Codex166 => {
                let mut command = velune_process::command(&config.binary);
                command.arg("app-server");
                if let Some(gateway) = &config.gateway {
                    command.args([
                        "-c",
                        "model_provider=\"velune\"",
                        "-c",
                        "model_providers.velune.name=\"Velune LLM Gateway\"",
                        "-c",
                        "model_providers.velune.env_key=\"VELUNE_GATEWAY_TOKEN\"",
                        "-c",
                        "model_providers.velune.wire_api=\"responses\"",
                        "-c",
                        "model_providers.velune.requires_openai_auth=false",
                    ]);
                    command.arg("-c").arg(format!(
                        "model_providers.velune.base_url={}",
                        json!(gateway.endpoint)
                    ));
                }
                command.args(&config.session_resources.args);
                command.env("CODEX_HOME", &config.agent_dir);
                command
            }
            NativeKind::DeepSeek => {
                return Self::dsh_spawn(config, session.and_then(|s| s.selection));
            }
            NativeKind::ClaudeCode => {
                let mut command = Self::claude_command(config, session)?;
                if let Some(model) = catalog_model {
                    command.arg(format!("--model={model}"));
                }
                command
            }
        };
        crate::mcp::set_environment(&mut command, &config.mcp_servers);
        if let Some(gateway) = &config.gateway {
            command.env("VELUNE_GATEWAY_TOKEN", &gateway.token);
        } else {
            command.env_remove("VELUNE_GATEWAY_TOKEN");
        }
        let rpc = match config.kind {
            NativeKind::ClaudeCode => {
                let launch = claude::prepare_session(config, command, session);
                rpc::RpcClient::spawn_prepared(config.execution.prepare_claude(
                    launch,
                    config.os_home.as_deref(),
                    &config.environment_settings,
                )?)
            }
            _ => rpc::RpcClient::spawn_with_settings(
                config.session_resources.launch(&config.execution, command),
                &config.execution,
                config.os_home.as_deref(),
                &config.environment_settings,
            ),
        }?;
        Ok((rpc, false))
    }
    pub(super) fn initialize(&mut self) -> Result<()> {
        match self.config.kind {
            NativeKind::Codex166 => self.codex_initialize(),
            NativeKind::DeepSeek => Ok(()),
            NativeKind::ClaudeCode => self.claude_initialize(),
        }
    }

    pub fn restart_needed(&self) -> bool {
        (self.config.gateway.is_some() && !self.gateway_turn) || self.restart_required
    }

    pub fn prepare_fork_turn(&mut self) -> Result<()> {
        self.ensure_idle()?;
        self.prepare_turn(None, None)
    }

    pub(super) fn prepare_turn(
        &mut self,
        effort: Option<&str>,
        permission_mode: Option<&str>,
    ) -> Result<()> {
        let plan = self.plan_current(effort, permission_mode);
        self.apply_send_plan(plan, effort, permission_mode, false)
    }

    pub(super) fn prepare_turn_with_owner(
        &mut self,
        effort: Option<&str>,
        permission_mode: Option<&str>,
        allow_detached: bool,
    ) -> Result<()> {
        if self.side && matches!(self.config.kind, NativeKind::Codex166) {
            return Err(Error::new("侧聊不能更换模型"));
        }
        let (saved, saved_retention) = self
            .retained_snapshot()?
            .ok_or_else(|| Error::new("没有活动会话"))?
            .into_parts();
        let id = self
            .native_id
            .clone()
            .ok_or_else(|| Error::new("没有原生会话身份"))?;
        let cwd = saved.conversation.cwd.as_deref().map(PathBuf::from);
        let mut active = self.config.clone();
        if let Some(refresh) = &self.refresh_executables {
            let refreshed = refresh(&active)?;
            active.binary = refreshed.binary;
            active.node_binary = refreshed.node;
            let version = Self::launch_version(&active, refreshed.binary_version)?;
            self.claude_set_version_capabilities(&version);
        }
        // Resuming the same native writer requires the former connection to finish first.
        crate::reaping::ordered(|| self.terminate_detached_process())?;
        self.claude.bound_session_id = None;
        self.codex.commands.next_generation()?;
        if self.config.kind == NativeKind::ClaudeCode {
            self.claude.result_is_terminal = false;
            self.claude.release_when_idle = false;
            self.claude.task_inventory_settled = false;
            self.claude.task_issue = None;
            self.claude.task_notifications = Default::default();
            self.claude.foreground = None;
            self.claude.session_state = Default::default();
        }
        crate::reaping::ordered(|| {
            self.rpc.shutdown();
            self.tunnel = None;
        });
        let title_eligible = self.codex.title.eligible;
        self.codex.title = Default::default();
        self.codex.title.eligible = title_eligible;
        if let Some(gateway) = active.gateway.as_mut() {
            let tunnel =
                crate::execution::LoopbackTunnel::open(&active.execution, &gateway.endpoint)?;
            gateway.endpoint = tunnel.endpoint().to_owned();
            self.tunnel = Some(tunnel);
        }
        self.codex_reset_activity();
        self.process_ended = false;
        let launch = SessionLaunch {
            native_id: &id,
            cwd: cwd.as_deref(),
            claude_start: &self.claude.start,
            selection: self.native_selection.as_ref(),
            effort,
            permission_mode,
        };
        if allow_detached && self.can_launch_detached() {
            self.rpc = self.detached.launch(&active, &launch)?;
        } else {
            (self.rpc, self.dsh_history_overlay) = Self::spawn_rpc(&active, Some(&launch), None)?;
        }
        if self.codex.commands.enabled {
            self.rpc.defer_cleanup();
        }
        self.config.binary = active.binary;
        self.config.node_binary = active.node_binary;
        let desired = self.config.gateway.take();
        self.config.gateway = active.gateway;
        self.gateway_turn = self.config.gateway.is_some();
        let usage_reads = std::mem::take(&mut self.usage_reads);
        let resumed_user = self.resumed_user.take();
        let resumed_execution_members = std::mem::take(&mut self.resumed_execution_members);
        let sub_agents = std::mem::take(&mut self.sub_agents);
        let outcome = (|| {
            self.initialize()?;
            self.native_id = None;
            match self.config.kind {
                NativeKind::Codex166 => {
                    self.codex_resume_thread(&id, cwd.as_deref())?;
                    let rollout_path = self.codex.rollout_path.take();
                    self.set_native_thread(&id, &saved.context_runtime_id, &saved.messages);
                    self.codex.rollout_path = rollout_path;
                }
                NativeKind::DeepSeek => {
                    self.dsh_open(&id, cwd.as_deref(), &saved.context_runtime_id)?
                }
                NativeKind::ClaudeCode => {
                    self.native_id = Some(id.clone());
                    self.claude.bound_session_id = Some(id.clone());
                    self.claude.launched_effort = effort.map(str::to_owned);
                    self.claude
                        .applied_effort
                        .clone_from(&self.claude.launched_effort);
                    self.claude.effort_confirmed = true;
                    self.claude.model_unconfirmed = false;
                    self.claude.permission_unconfirmed = false;
                    self.claude.applied_model =
                        self.native_selection.as_ref().map(|model| model.id.clone());
                    self.claude.permission_mode = permission_mode
                        .and_then(claude::claude_permission_mode)
                        .map(str::to_owned);
                }
            }
            Ok(())
        })();
        self.config.gateway = desired;
        self.snapshot = Some(saved);
        self.resumed_user = resumed_user;
        self.resumed_execution_members = resumed_execution_members;
        self.sub_agents.extend(sub_agents);
        self.usage_reads = usage_reads;
        self.install_history_data(saved_retention);
        self.prune_native_data();
        self.restart_required = false;
        if let Err(error) = &outcome {
            let _ = self.terminate_detached_process();
            self.fail_connection(error);
        }
        outcome
    }

    pub fn requires_failure_cleanup(&self) -> bool {
        self.failed && !self.process_ended
    }

    pub fn register_waker(&self, waker: &std::task::Waker) {
        self.rpc.readiness.register(waker);
    }

    pub fn next_poll_deadline(&self) -> Option<std::time::Instant> {
        if self.failed || self.process_ended {
            return None;
        }
        let dependencies = self
            .dependencies
            .as_ref()
            .and_then(Dependencies::next_deadline);
        let deadlines = match self.config.kind {
            NativeKind::ClaudeCode => [
                dependencies,
                self.claude
                    .composed_prompt
                    .as_ref()
                    .and_then(|prompt| prompt.next_deadline()),
                self.claude
                    .task_refresh
                    .as_ref()
                    .map(|refresh| refresh.deadline),
                self.claude
                    .task_stops
                    .values()
                    .map(|(_, at)| *at + std::time::Duration::from_secs(10))
                    .min(),
                self.claude_probe_deadline()
                    .or_else(|| self.claude_terminal_deadline()),
                self.claude.cancel.deadline,
                None,
            ],
            NativeKind::Codex166 => [
                dependencies,
                self.codex.commands.next_deadline(),
                (!self.codex.commands.starting_turn())
                    .then(|| self.codex.retry.next_deadline())
                    .flatten(),
                self.codex.activity.next_deadline(),
                self.codex.terminals.next_deadline(),
                self.codex
                    .handoff_summary
                    .as_ref()
                    .and_then(|job| job.next_deadline()),
                self.codex.title.next_deadline(),
            ],
            NativeKind::DeepSeek => [dependencies, None, None, None, None, None, None],
        };
        deadlines
            .into_iter()
            .flatten()
            .chain(self.rpc.next_write_deadline())
            .min()
    }

    pub fn poll(&mut self) -> Result<()> {
        self.poll_turn_usage();
        if self.failed || self.process_ended {
            if self.failed && !self.process_ended {
                let _ = self.codex_harvest_commands();
            }
            return Ok(());
        }
        let revision = self.snapshot.as_ref().map(|s| s.revision);
        let outcome: Result<()> = (|| {
            if self.poll_detached_cleanup()? {
                return Ok(());
            }
            // Expose the settled execution before projecting its successor.
            if self.claude_later_pending() && self.claude.result_is_terminal {
                self.claude_finish_received_result()?;
                self.rpc.readiness.notify();
                return Ok(());
            }
            let records = if self.claude_later_pending() {
                self.rpc.poll_limit(1)?
            } else {
                self.rpc.poll()?
            };
            for record in records {
                let Some(record) = Dependencies::route(self, record) else {
                    continue;
                };
                match self.config.kind {
                    NativeKind::Codex166 => self.codex_receive_record(record)?,
                    NativeKind::DeepSeek => self.dsh_receive_record(record)?,
                    NativeKind::ClaudeCode => self.claude_receive_record(record)?,
                }
            }
            if self.dependencies.is_some() {
                self.rpc.check_failure()?;
                Dependencies::advance(self)?;
            }
            if self.config.kind == NativeKind::ClaudeCode {
                self.claude_poll_composed_send();
                self.claude_poll_later_write();
                self.claude_expire_background_controls();
                self.claude_check_terminal_timeout();
                self.claude_check_interrupt_timeout();
            }
            if matches!(self.config.kind, NativeKind::Codex166) {
                self.codex_poll_commands()?;
                self.codex_poll_maintenance_receipts()?;
                if !self.codex.commands.starting_turn() {
                    self.codex_poll_retry()?;
                }
                self.codex_poll_title();
                self.codex_handoff_summary_poll()?;
                self.codex_poll_activity()?;
                self.codex_poll_terminals();
            }
            if let Some(snapshot) = &mut self.snapshot
                && revision != Some(snapshot.revision)
            {
                snapshot
                    .executions
                    .confirm(&snapshot.message_identity_confirmations);
                snapshot.executions.retain_with_ids(
                    &snapshot.messages,
                    self.resumed_execution_members.iter().map(String::as_str),
                );
            }
            self.end_spent_process();
            Ok(())
        })();
        if let Err(error) = &outcome {
            Dependencies::abort(self, Error::new(error.to_string()));
            self.fail_connection(error);
        }
        outcome
    }

    /// `reason` is the concrete cause (exit code or signal, write failure,
    /// protocol error, timeout); it goes into the notice so the record explains itself.
    pub(super) fn fail_connection(&mut self, reason: impl std::fmt::Display) {
        let reason = crate::creation::detail(reason);
        if self.config.kind == NativeKind::ClaudeCode {
            self.claude.task_refresh = None;
            self.claude.task_refresh_issue = None;
            self.claude.task_issue = Some(format!("Claude Code 后台任务连接已中断（{reason}）。"));
        }
        self.claude_unconfirm_inputs();
        self.deepseek_prompt_confirmation = None;
        let _ = self.codex_harvest_commands();
        self.codex
            .commands
            .invalidate("Codex connection failed; delivery indeterminate, not replayed");
        if matches!(self.config.kind, NativeKind::Codex166) && !self.compacting {
            self.codex_recovery_failure_notice(format!(
                "运行时控制连接已终止（{reason}）；自动恢复已停止，未重新派发。"
            ));
            self.codex_end_recovery(None, false);
        }
        let compacting = self.compacting;
        let pending_compaction = self.snapshot.as_ref().and_then(|snapshot| {
            snapshot
                .messages
                .iter()
                .find(|message| {
                    !message.completed && Some(&message.id) == self.compaction_message_id.as_ref()
                })
                .map(|message| message.id.clone())
        });
        if !self.codex.commands.enabled {
            self.rpc.shutdown();
            self.tunnel = None;
            self.process_ended = true;
        }
        self.codex_reset_activity();
        // Pending permission/question requests have no expiry timer (the user may
        // simply be away), but a dead connection cannot honour an answer: say so.
        let expired = self.interactions.len();
        self.clear_requests();
        if self.claude.result_is_terminal {
            let _ = self.claude_finish_received_result();
        }
        if self.detached_handle().is_some() {
            self.failed = true;
            self.settle(RunState::Idle);
            return;
        }
        self.failed = true;
        if !compacting && let Some(snapshot) = &mut self.snapshot {
            snapshot.executions.finish(None);
        }
        self.settle(RunState::Failed);
        let mut text = format!("运行时控制连接已终止（{reason}），请重新连接；已有消息仍保留。");
        if expired > 0 {
            text.push_str(&format!(
                "{expired} 个待处理的权限或提问请求已失效，未被自动批准或拒绝。"
            ));
        }
        if compacting {
            self.message(Message {
                id: pending_compaction
                    .unwrap_or_else(|| format!("compaction-connection-{}", self.epoch)),
                role: MessageRole::System,
                blocks: vec![MessageBlock::ContextCompaction {
                    text: format!("上下文压缩已中断：{text}"),
                }],
                completed: true,
                timestamp_unix_ms: None,
                timestamp_is_observed: false,
                turn_settings: None,
                turn_usage: None,
                branch_point: None,
                agent_source: None,
                phase: None,
                delivery: Default::default(),
            });
        } else {
            self.notice(&text);
        }
    }

    pub fn release_override(&mut self) -> Result<()> {
        self.terminate_detached_process()?;
        Dependencies::abort(self, Error::new("运行时连接已关闭"));
        let _ = self.codex_harvest_commands();
        self.codex
            .commands
            .invalidate("Codex connection released; delivery unconfirmed");
        self.rpc.shutdown();
        self.tunnel = None;
        self.process_ended = true;
        self.codex_clear_failed_writes();
        self.codex_reset_activity();
        self.gateway_turn = false;
        Ok(())
    }
    pub fn shutdown(&mut self) -> Result<()> {
        self.terminate_detached_process()?;
        if self.claude_later_pending() {
            self.claude_unconfirm_inputs();
        }
        let _ = self.codex_harvest_commands();
        self.codex
            .commands
            .invalidate("Codex connection closed; delivery unconfirmed");
        if matches!(self.config.kind, NativeKind::Codex166) {
            self.codex_end_recovery(Some(TurnOutcome::Cancelled), false);
        }
        if self.side && self.config.kind == NativeKind::ClaudeCode {
            self.rpc.retire();
        } else {
            self.rpc.shutdown();
        }
        self.tunnel = None;
        self.process_ended = true;
        self.codex_clear_failed_writes();
        self.codex_reset_activity();
        self.clear_requests();
        self.deepseek_prompt_confirmation = None;
        if let claude::ClaudeStart::SideContext { path } = &self.claude.start
            && let Some(directory) = path.parent()
        {
            let _ = self.config.execution.remove_dir_all(directory);
        }
        self.settle(RunState::Idle);
        Ok(())
    }

    pub(super) fn finish_turn(&mut self, state: RunState) -> Result<()> {
        if self.codex.commands.enabled {
            self.codex_harvest_commands()?;
            self.rpc.check_failure()?;
        }
        self.settle(state);
        Ok(())
    }
    pub(super) fn settle(&mut self, state: RunState) {
        self.claude_finish_unconfirmed_composed_send();
        self.claude_settle_retry(Some(RuntimeRetry::Cancelled));
        if let Some(snapshot) = &mut self.snapshot {
            snapshot
                .executions
                .finish((state == RunState::Failed).then_some(TurnOutcome::Failed));
        }
        if self.config.kind == NativeKind::ClaudeCode {
            self.claude.release_when_idle = true;
        }
        self.turn_id = None;
        self.codex.activity.clear_foreground();
        self.codex.live_usage = None;
        self.codex.usage_snapshot = None;
        self.dsh_usage_anchor = None;
        let background = self
            .interactions
            .iter()
            .filter(|(_, pending)| {
                pending.background
                    || (self.config.kind == NativeKind::Codex166
                        && self.codex.commands.enabled
                        && !self.failed)
            })
            .map(|(id, _)| id.clone())
            .collect::<std::collections::BTreeSet<_>>();
        self.interactions.retain(|id, _| background.contains(id));
        if let Some(snapshot) = &mut self.snapshot {
            for message in &mut snapshot.messages {
                if !message.completed {
                    for block in &mut message.blocks {
                        if let MessageBlock::ContextCompaction { text } = block {
                            *text = if snapshot.run_state == RunState::Stopping {
                                "上下文压缩已取消"
                            } else if state == RunState::Failed {
                                "上下文压缩失败"
                            } else {
                                "上下文压缩已结束（未收到完成确认）"
                            }
                            .into();
                        }
                    }
                }
                message.completed = true;
            }
            snapshot.run_state = if self.compacting && !self.failed {
                RunState::Idle
            } else {
                state
            };
            snapshot.pending_interactions.retain(|interaction| {
                !interaction.requires_live_reply() || background.contains(&interaction.id)
            });
            snapshot.actions = ConversationActions {
                input_access: Default::default(),
                can_send: !self.failed,
                can_cancel: false,
                can_switch: true,
            };
            snapshot.revision += 1;
        }
        self.compacting = false;
        self.codex.cancel_pending = false;
    }
    pub(super) fn end_spent_process(&mut self) {
        if self.config.kind != NativeKind::ClaudeCode || !self.claude.release_when_idle {
            return;
        }
        if self.process_ended
            || self.turn_running()
            || self.claude_later_pending()
            || self.claude.session_state != claude::SessionState::Idle
            || self.has_background_work()
            || self.claude.task_notifications.pending()
            || self.has_pending_requests()
            || self.claude.task_refresh.is_some()
            || self.dependencies.is_some()
            || self.rpc.has_pending_writes()
            || self.detached.replaying
        {
            return;
        }
        if self.start_detached_cleanup() {
            return;
        }
        self.rpc.finish();
        self.tunnel = None;
        self.claude_settle_task_inventory();
        self.process_ended = true;
    }
}
