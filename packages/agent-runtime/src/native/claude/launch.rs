use super::*;

use crate::native::SessionLaunch;

// Claude identifies -p itself. A custom entrypoint makes it permanently downgrade
// existing Code Mode sessions. -p requires the account's explicit opt-in in --settings.
pub(super) fn configure_print_session(
    command: &mut Command,
    execution: &crate::execution::ExecutionTarget,
    home: Option<&Path>,
    style: Option<&str>,
) -> Result<()> {
    let mut settings = serde_json::Map::new();
    if let Some(home) = home
        && execution.claude_code_mode(home)?
    {
        settings.insert(
            "env".into(),
            json!({"CLAUDE_CODE_EXPERIMENTAL_CODE_MODE":"1"}),
        );
    }
    if let Some(name) = style {
        settings.insert("outputStyle".into(), json!(name));
    }
    if !settings.is_empty() {
        command
            .arg("--settings")
            .arg(Value::Object(settings).to_string());
    }
    Ok(())
}

fn claude_agents(agents: &[SessionAgent]) -> Value {
    Value::Object(
        agents
            .iter()
            .map(|agent| {
                let mut definition = json!({
                    "description": agent.description,
                    "prompt": agent.instructions,
                });
                if let Some(model) = &agent.model {
                    definition["model"] = json!(model);
                }
                if let Some(effort) = agent
                    .effort
                    .as_deref()
                    .filter(|level| crate::management::CLAUDE_EFFORTS.contains(level))
                {
                    definition["effort"] = json!(effort);
                }
                if !agent.tools.is_empty() {
                    definition["tools"] = json!(agent.tools);
                }
                if !agent.skills.is_empty() {
                    definition["skills"] = json!(agent.skills);
                }
                (agent.name.clone(), definition)
            })
            .collect(),
    )
}
impl NativeSession {
    pub(in crate::native) fn claude_command(
        config: &NativeConfig,
        session: Option<&SessionLaunch<'_>>,
    ) -> Result<Command> {
        let mut command = velune_process::command(&config.binary);
        command
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env("CLAUDE_CODE_SDK_READS_SESSION_STATE", "1")
            .env("CLAUDE_CODE_BG_TASKS_REPORT_RUNNING", "0");
        if config.execution.is_local() {
            super::wakeups::configure_background_timeout(&mut command);
        }
        command.args([
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--replay-user-messages",
            "--permission-prompt-tool",
            "stdio",
        ]);
        if let Some(AutoCompactionSetting::Claude { window_tokens }) = &config.auto_compaction {
            command.arg("--autocompact").arg(window_tokens.to_string());
        }
        if let Some(effort) = session.and_then(|s| s.effort) {
            if !CLAUDE_EFFORT_LEVELS.contains(&effort) {
                return Err(Error::new("Claude Code 不接受此推理强度"));
            }
            command.arg("--effort").arg(effort);
        }
        if session.is_none() {
            // A launch with no conversation only reads what the process reports about
            // itself. Without a turn there is nothing for hooks or MCP servers to serve,
            // and a user's SessionStart hook would run on every catalog read.
            command
                .args(["--settings", r#"{"disableAllHooks":true}"#])
                .arg("--strict-mcp-config");
        }
        if let Some(mode) = session.and_then(|s| s.permission_mode) {
            let mode = claude_permission_mode(mode)
                .ok_or_else(|| Error::new("Claude Code 不接受此权限模式"))?;
            command.arg("--permission-mode").arg(mode);
        }
        if let Some(session) = session {
            let id = session.native_id;
            let start = session.claude_start;
            if !matches!(start, ClaudeStart::Side | ClaudeStart::SideContext { .. }) {
                command.arg("--allow-dangerously-skip-permissions");
            }
            match start {
                ClaudeStart::Resume => command.arg("--resume").arg(id),
                ClaudeStart::Fresh { name } => {
                    if let Some(name) = name {
                        command.arg("--name").arg(name);
                    }
                    command.arg("--session-id").arg(id)
                }
                ClaudeStart::ResumeAt { at } => command
                    .arg("--resume")
                    .arg(id)
                    .arg("--resume-session-at")
                    .arg(at),
                ClaudeStart::Fork { from, at, name } => {
                    if let Some(name) = name {
                        command.arg("--name").arg(name);
                    }
                    command.arg("--resume").arg(from);
                    if let Some(at) = at {
                        command.arg("--resume-session-at").arg(at);
                    }
                    command.arg("--fork-session").arg("--session-id").arg(id)
                }
                ClaudeStart::Side => command
                    .arg("--resume")
                    .arg(id)
                    .arg("--no-session-persistence"),
                ClaudeStart::SideContext { path } => command
                    .arg("--session-id")
                    .arg(id)
                    .arg("--no-session-persistence")
                    .arg("--append-system-prompt-file")
                    .arg(path),
            };
            if let Some(cwd) = session.cwd {
                command.current_dir(cwd);
            }
        }
        if let Some(gateway) = &config.gateway {
            if gateway.protocol != "anthropic-messages" {
                return Err(Error::new("Claude Code 需要 Anthropic Messages 网关协议"));
            }
            command
                .env("CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST", "1")
                .env(
                    "ANTHROPIC_BASE_URL",
                    gateway
                        .endpoint
                        .strip_suffix("/v1")
                        .unwrap_or(&gateway.endpoint),
                )
                .env("ANTHROPIC_AUTH_TOKEN", &gateway.token)
                .env("ANTHROPIC_API_KEY", "")
                .env("CLAUDE_CODE_OAUTH_TOKEN", "")
                .env("CLAUDE_CODE_USE_BEDROCK", "0")
                .env("CLAUDE_CODE_USE_VERTEX", "0")
                .env("CLAUDE_CODE_USE_FOUNDRY", "0")
                .env("ANTHROPIC_CUSTOM_HEADERS", "")
                .env("ANTHROPIC_MODEL", &gateway.model_alias)
                .env("ANTHROPIC_DEFAULT_SONNET_MODEL", &gateway.model_alias)
                .env("ANTHROPIC_DEFAULT_OPUS_MODEL", &gateway.model_alias)
                .env("ANTHROPIC_DEFAULT_HAIKU_MODEL", &gateway.model_alias)
                .env("ANTHROPIC_SMALL_FAST_MODEL", &gateway.model_alias)
                .env("CLAUDE_CODE_SUBAGENT_MODEL", &gateway.model_alias)
                .arg("--model")
                .arg(&gateway.model_alias);
            if !config.session_agents.is_empty() {
                command
                    .arg("--agents")
                    .arg(claude_agents(&config.session_agents).to_string());
            }
        } else {
            command.env_remove("CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST");
            if let Some(selection) = session.and_then(|s| s.selection) {
                command.arg("--model").arg(&selection.id);
            }
        }
        if let Some(session) = session {
            let primary = session.uses_resources();
            configure_print_session(
                &mut command,
                &config.execution,
                config
                    .gateway
                    .is_none()
                    .then_some(config.agent_dir.as_path()),
                config
                    .session_resources
                    .output_style
                    .as_deref()
                    .filter(|_| primary),
            )?;
            if primary {
                command.args(&config.session_resources.args);
            }
        }
        Ok(command)
    }
    pub(in crate::native) fn claude_initialize(&mut self) -> Result<()> {
        self.claude.task_refresh = None;
        self.claude.task_refresh_issue = None;
        let response = self
            .rpc
            .claude_control(json!({"subtype":"initialize","hooks":{}}))?;
        self.claude.session_state = SessionState::from_record(&response["session_state"]);
        self.claude_observe_owner(&response);
        self.claude_observe_work_in_flight(&response);
        let (models, retention) = response
            .map(|mut value| {
                value["models"]
                    .take()
                    .as_array_mut()
                    .map(std::mem::take)
                    .unwrap_or_default()
            })
            .into_parts();
        self.available_models = models;
        self.data.insert(DataOwner::Catalog, retention);
        if !self.config.mcp_servers.is_empty()
            && let Err(error) = self.claude_add_mcp_servers()
        {
            tracing::warn!(%error, "Claude did not accept Velune's MCP services; running without them");
        }
        Ok(())
    }
    pub(in crate::native) fn claude_store_model_catalog(&mut self, response: &mut Value) {
        self.available_models = response["models"]
            .take()
            .as_array_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        self.data.replace(DataOwner::Catalog);
    }

    fn claude_add_mcp_servers(&mut self) -> Result<()> {
        let existing = self.rpc.claude_control(json!({"subtype":"mcp_status"}))?;
        let existing = existing["mcpServers"]
            .as_array()
            .ok_or_else(|| Error::new("Claude MCP 服务目录无效"))?;
        for server in &self.config.mcp_servers {
            if existing.iter().any(|value| value["name"] == server.name) {
                return Err(Error::new("临时 MCP 服务与 Claude 既有服务名称冲突"));
            }
        }
        let servers: serde_json::Map<String, Value> = self
            .config
            .mcp_servers
            .iter()
            .map(|server| (server.name.clone(), server.http()))
            .collect();
        let result = self
            .rpc
            .claude_control(json!({"subtype":"mcp_set_servers","servers":servers}))?;
        if result["errors"]
            .as_object()
            .is_none_or(|errors| !errors.is_empty())
        {
            return Err(Error::new("Claude 未能添加临时 MCP 服务"));
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let status = self.rpc.claude_control(json!({"subtype":"mcp_status"}))?;
            let statuses = status["mcpServers"]
                .as_array()
                .ok_or_else(|| Error::new("Claude MCP 服务状态无效"))?;
            let mut ready = true;
            for server in &self.config.mcp_servers {
                match statuses
                    .iter()
                    .find(|value| value["name"] == server.name)
                    .and_then(|value| value["status"].as_str())
                {
                    Some("connected") => {}
                    Some("pending") => ready = false,
                    _ => return Err(Error::new("Claude 临时 MCP 服务未能连接")),
                }
            }
            if ready {
                break;
            }
            if std::time::Instant::now() >= deadline {
                return Err(Error::new("Claude 临时 MCP 服务连接超时"));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        Ok(())
    }
    pub(in crate::native) fn claude_models(&self) -> Result<Retained<Vec<ModelOption>>> {
        self.claude_models_for(None)
    }

    pub(in crate::native) fn claude_models_for(
        &self,
        requested: Option<&str>,
    ) -> Result<Retained<Vec<ModelOption>>> {
        let retention = self
            .data
            .try_clone(|owner| matches!(owner, DataOwner::Catalog))?;
        let mut models: Vec<_> = self
            .available_models
            .iter()
            .filter_map(|model| Some(claude_model_option(model, model["value"].as_str()?)))
            .collect();
        if let Some(id) = requested
            && !models.iter().any(|option| option.model.id == id)
            && let Some(alias) = self.available_models.iter().find(|model| {
                model["value"].as_str().is_some() && model["resolvedModel"].as_str() == Some(id)
            })
        {
            models.push(claude_model_option(alias, id));
        }
        Ok(Retained::from_parts(models, retention))
    }
}

fn claude_model_option(model: &Value, id: &str) -> ModelOption {
    let reasoning_efforts = if model["supportsEffort"] == false {
        Some(Vec::new())
    } else {
        model["supportedEffortLevels"].as_array().map(|levels| {
            levels
                .iter()
                .filter_map(|level| level.as_str().map(str::to_owned))
                .collect()
        })
    };
    ModelOption {
        model: RuntimeModel {
            provider_id: None,
            id: id.into(),
            name: model["displayName"].as_str().unwrap_or(id).into(),
        },
        reasoning_efforts,
        is_default: id == "default",
    }
}
