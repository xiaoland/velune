use super::*;
use serde_yaml_ng::{Mapping, Value as Yaml};
use velune_conversation::AutoCompactionSetting;

mod events;
mod models;

const COMPACTION_PLUGIN: &str = "@deepseek-ai/dsh-compaction-basic";
const COMPACTION_ID: &str = "compaction-basic";

impl NativeSession {
    pub(super) fn dsh_spawn(
        config: &NativeConfig,
        selection: Option<&RuntimeModel>,
    ) -> Result<(rpc::RpcClient, bool)> {
        let (mut command, history_overlay) = Self::dsh_command(config)?;
        command.env("DSH_HOME", &config.agent_dir);
        crate::mcp::set_environment(&mut command, &config.mcp_servers);
        if let Some(gateway) = &config.gateway {
            command.env("VELUNE_GATEWAY_TOKEN", &gateway.token);
        } else {
            command.env_remove("VELUNE_GATEWAY_TOKEN");
        }

        let patch = Self::dsh_compaction_patch(config, selection, &command)?;
        let directory = if patch.is_some() {
            let mut nonce = [0; 16];
            getrandom::fill(&mut nonce)
                .map_err(|error| Error::new(format!("DeepSeek 临时配置身份生成失败：{error}")))?;
            Some(config.execution.join_path(
                &config.projection_directory,
                Path::new(&format!(
                    "dsh-compaction-{:032x}",
                    u128::from_le_bytes(nonce)
                )),
            ))
        } else {
            None
        };
        let outcome = (|| {
            if let (Some(directory), Some(patch)) = (&directory, patch) {
                let path = config
                    .execution
                    .join_path(directory, Path::new("compaction.patch.yml"));
                config.execution.create_dir_all(directory)?;
                config.execution.write_file_atomic(&path, &patch)?;
                command.arg("--patch").arg(path);
            }
            let mut rpc = rpc::RpcClient::spawn_with_settings(
                config.session_resources.launch(&config.execution, command),
                &config.execution,
                config.os_home.as_deref(),
                &config.environment_settings,
            )?;
            let needs_http = !config.mcp_servers.is_empty()
                || config
                    .session_resources
                    .acp_servers
                    .iter()
                    .any(|server| server["type"] == "http");
            initialize(&mut rpc, needs_http)?;
            Ok((rpc, history_overlay))
        })();
        if let Some(directory) = directory {
            match (outcome, config.execution.remove_dir_all(&directory)) {
                (result, Ok(())) => result,
                (Ok(_), Err(error)) => Err(error.into()),
                (Err(error), Err(cleanup)) => Err(Error::new(format!(
                    "{error}；DeepSeek 临时压缩配置清理失败：{cleanup}"
                ))),
            }
        } else {
            outcome
        }
    }

    fn dsh_compaction_patch(
        config: &NativeConfig,
        selection: Option<&RuntimeModel>,
        command: &Command,
    ) -> Result<Option<Vec<u8>>> {
        let Some(AutoCompactionSetting::DeepSeek { threshold_percent }) = &config.auto_compaction
        else {
            return Ok(None);
        };
        let target = if let Some(gateway) = &config.gateway {
            Some(("velune-gateway", gateway.model_alias.as_str()))
        } else {
            selection.and_then(|model| Some((model.provider_id.as_deref()?, model.id.as_str())))
        };
        let Some((provider, model)) = target else {
            return Ok(None);
        };
        if !(1..=100).contains(threshold_percent) {
            return Err(Error::new("DeepSeek 自动压缩比例须为 1–100%"));
        }
        let mut dump = velune_process::command(command.get_program());
        dump.args(command.get_args())
            .arg("--dump-config")
            .env("DSH_HOME", &config.agent_dir)
            .env_remove("VELUNE_GATEWAY_TOKEN");
        let composed = config
            .execution
            .output_with_settings(
                dump,
                None,
                config.os_home.as_deref(),
                &config.environment_settings,
            )
            .map_err(|_| Error::new("DeepSeek 无法读取有效的 ACP 配置以应用自动压缩策略"))?;
        dsh_override_compaction(&composed, provider, model, *threshold_percent).map(Some)
    }

    pub(super) fn dsh_command(config: &NativeConfig) -> Result<(Command, bool)> {
        let path = if let Some(gateway) = &config.gateway {
            let api = match gateway.protocol.as_str() {
                "openai-completions" => "openai-completions",
                "openai-responses" => "openai-responses",
                "anthropic-messages" => "anthropic-messages",
                _ => return Err(Error::new("DeepSeek 运行时不支持此网关协议")),
            };
            config
                .execution
                .create_dir_all(&config.projection_directory)?;
            let mut model = json!({"id":gateway.model_alias,"name":gateway.model_alias});
            if let Some(value) = gateway.context_window {
                model["contextWindow"] = json!(value);
            }
            if let Some(value) = gateway.max_output_tokens {
                model["maxTokens"] = json!(value);
            }
            let path = config.execution.join_path(
                &config.projection_directory,
                Path::new("deepseek-gateway.patch.yml"),
            );
            let mut models = if config.execution.path_exists(&path)? {
                let previous: Value = serde_json::from_slice(&config.execution.read_file(&path)?)
                    .map_err(|error| {
                    Error::new(format!("应用的 DeepSeek 模型投影无效：{error}"))
                })?;
                previous[0]["config"]["providers"]["velune-gateway"]["models"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            models.retain(|old| old["id"] != model["id"]);
            models.push(model);
            let patch = json!([
                {"id":"llm-pi-ai","config":{"providers":{"velune-gateway":{
                    "api":api,"baseURL":gateway.endpoint,"apiKeyEnv":"VELUNE_GATEWAY_TOKEN","models":models
                }}}}
            ]);
            config.execution.write_file_atomic(
                &path,
                &serde_json::to_vec(&patch)
                    .map_err(|error| Error::new(format!("网关配置编码失败：{error}")))?,
            )?;
            Some(path)
        } else {
            let path = config.execution.join_path(
                &config.projection_directory,
                Path::new("deepseek-gateway.patch.yml"),
            );
            if config.execution.path_exists(&path)? {
                let mut metadata: Value = serde_json::from_slice(
                    &config.execution.read_file(&path)?,
                )
                .map_err(|error| Error::new(format!("应用的 DeepSeek 模型投影无效：{error}")))?;
                let provider = metadata[0]["config"]["providers"]["velune-gateway"]
                    .as_object_mut()
                    .ok_or_else(|| Error::new("应用的 DeepSeek 模型投影缺少提供商"))?;
                provider.insert("baseURL".into(), json!("http://127.0.0.1:0"));
                let path = config.execution.join_path(
                    &config.projection_directory,
                    Path::new("deepseek-native-history.patch.yml"),
                );
                config.execution.write_file_atomic(
                    &path,
                    &serde_json::to_vec(&metadata)
                        .map_err(|error| Error::new(error.to_string()))?,
                )?;
                Some(path)
            } else {
                None
            }
        };
        let mut command = if let Some(node) = &config.node_binary {
            if config.execution.validate_path(node).is_err() {
                return Err(Error::new("Node 可执行文件必须为绝对路径"));
            }
            let mut command = velune_process::command(node);
            command.arg(&config.binary);
            command
        } else {
            velune_process::command(&config.binary)
        };
        command.args(["--profile", "acp"]);
        let has_overlay = path.is_some();
        if let Some(path) = path {
            command.arg("--patch").arg(path);
        }
        Ok((command, has_overlay))
    }

    fn dsh_close_active(&mut self) -> Result<()> {
        if let Some(id) = &self.native_id {
            self.rpc
                .request("session/close", &json!({"sessionId":id}))?;
            self.native_id = None;
        }
        Ok(())
    }

    pub(super) fn dsh_create(&mut self, cwd: Option<&Path>, runtime_id: &str) -> Result<()> {
        let cwd = cwd
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.default_cwd.clone());
        self.validate_creation_cwd(Some(&cwd))?;
        self.dsh_close_active()?;
        let result = self.rpc.request(
            "session/new",
            &json!({"cwd":cwd,"mcpServers":self.dsh_mcp_servers()}),
        )?;
        let id = result["sessionId"]
            .as_str()
            .ok_or_else(|| Error::new("DeepSeek 未返回原生会话身份"))?;
        self.replace_snapshot(id, Some(&cwd), runtime_id, Vec::new());
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.conversation.created_at_unix_ms = Some(crate::creation::unix_ms_now());
        }
        self.receive_native_record(result, |session, result| {
            session.data.replace(DataOwner::Identity);
            session.dsh_configure_model(&result)
        })
    }

    pub(super) fn dsh_open(
        &mut self,
        id: &str,
        cwd: Option<&Path>,
        runtime_id: &str,
    ) -> Result<()> {
        let cwd = cwd
            .map(Path::to_path_buf)
            .ok_or_else(|| Error::new("DeepSeek 原生会话缺少已保存的工作目录，无法恢复"))?;
        self.dsh_close_active()?;
        let result = self.rpc.request(
            "session/resume",
            &json!({"sessionId":id,"cwd":cwd,"mcpServers":self.dsh_mcp_servers()}),
        )?;
        self.rpc.mark_deferred_history();
        self.replace_snapshot(id, Some(&cwd), runtime_id, Vec::new());
        self.receive_native_record(result, |session, result| {
            session.data.replace(DataOwner::Identity);
            session.dsh_configure_model(&result)
        })
    }

    fn dsh_mcp_servers(&self) -> Vec<Value> {
        self.config
            .mcp_servers
            .iter()
            .map(crate::mcp::Server::acp_http)
            .chain(self.config.session_resources.acp_servers.iter().cloned())
            .collect()
    }

    fn dsh_configure_model(&mut self, result: &Value) -> Result<()> {
        let outcome = self.dsh_apply_model(result);
        if outcome.is_err() {
            let _ = self.dsh_close_active();
            self.native_id = None;
            self.settle(RunState::Failed);
        }
        outcome
    }

    pub(super) fn dsh_send_after_model(
        &mut self,
        text: String,
        provider: String,
        model: String,
    ) -> Result<()> {
        use crate::acp::PromptConfirmation;
        let mut chain = Dependencies::new(move |session: &mut Self, setting| {
            let result = setting.and_then(|()| {
                if session.has_pending_requests() {
                    return Err(Error::with_code("请先处理当前运行时请求", "send_held"));
                }
                session.dsh_send(&text)
            });
            if let Err(error) = result {
                if session.deepseek_prompt_confirmation.is_some() {
                    PromptConfirmation::reject(&mut session.deepseek_prompt_confirmation, &error);
                } else {
                    session.notice(&error.to_string());
                }
            }
            Ok(())
        });
        chain.then(move |session| session.dsh_model_setting(provider, model));
        chain.start(self)
    }

    fn dsh_set_model(&mut self, provider: &str, model: &str) -> Result<()> {
        let provider = provider.to_owned();
        let model = model.to_owned();
        Dependencies::wait(
            self,
            |chain| {
                chain.then(move |session| session.dsh_model_setting(provider, model));
            },
            Self::dsh_receive_record,
        )
    }

    pub fn send_deepseek_with_confirmation(
        &mut self,
        input: &crate::TurnInput,
        plan: SendPlan,
    ) -> Result<crate::acp::PromptReceipt> {
        if self.config.kind != NativeKind::DeepSeek {
            return Err(Error::new("当前连接不是 DeepSeek"));
        }
        self.ensure_idle()?;
        let receipt = crate::acp::PromptConfirmation::start(&mut self.deepseek_prompt_confirmation);
        self.send_planned(input, plan, None).inspect_err(|_| {
            self.deepseek_prompt_confirmation = None;
        })?;
        Ok(receipt)
    }

    pub(super) fn dsh_send(&mut self, text: &str) -> Result<()> {
        if self.config.gateway.is_none() && self.dsh_current_model().is_none() {
            return Err(Error::with_code(
                "请先确认 DeepSeek 会话模型",
                "settings_not_applied",
            ));
        }
        let id = self.rpc.enqueue_request(
            "session/prompt",
            &json!({"sessionId":self.native_id,"prompt":[{"type":"text","text":text}]}),
            std::time::Instant::now() + rpc::CONTROL_TIMEOUT,
        )?;
        self.turn_id = Some(id.to_string());
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.executions.begin(ExecutionKind::UserTurn, false);
        }
        let message_id = format!("{}:user:{id}", self.epoch);
        crate::acp::PromptConfirmation::dispatched(
            &mut self.deepseek_prompt_confirmation,
            &message_id,
        );
        self.message(Message {
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
            completed: true,
            id: message_id,
            role: crate::conversation::MessageRole::User,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![MessageBlock::Text { text: text.into() }],
        });
        self.running();
        Ok(())
    }

    pub(super) fn dsh_cancel(&mut self) -> Result<()> {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.run_state == RunState::Stopping)
        {
            self.shutdown()?;
            self.notice(crate::acp::FORCE_END_NOTICE);
            return Ok(());
        }
        let id = self.native_id.as_deref().expect("DeepSeek active session");
        crate::acp::cancel_prompt(&mut self.rpc, id)?;
        self.stopping(true);
        Ok(())
    }
}

fn dsh_override_compaction(
    composed: &[u8],
    provider: &str,
    model: &str,
    percent: u8,
) -> Result<Vec<u8>> {
    const LOCAL_EXPRESSION: &str = "!velune-dsh-compaction-expression";
    let composed =
        std::str::from_utf8(composed).map_err(|_| Error::new("DeepSeek ACP 配置不是 UTF-8"))?;
    if composed.contains(LOCAL_EXPRESSION) {
        return Err(Error::new("DeepSeek ACP 配置包含无法保留的表达式标记"));
    }
    let normalized = composed
        .replace("!<tag:yaml.org,2002:js>", LOCAL_EXPRESSION)
        .replace("!!js", LOCAL_EXPRESSION);
    let root: Vec<Yaml> = serde_yaml_ng::from_str(&normalized)
        .map_err(|_| Error::new("DeepSeek 返回的有效 ACP 配置不是可读取的 YAML"))?;
    let mut stack = vec![root.as_slice()];
    let mut entry = None;
    while let Some(rows) = stack.pop() {
        for row in rows {
            if row["disabled"].as_bool() == Some(true) {
                continue;
            }
            if row["group"].as_bool() == Some(true)
                && let Some(children) = row["config"].as_sequence()
            {
                stack.push(children.as_slice());
            }
            if row["id"].as_str() == Some(COMPACTION_ID)
                && row["name"].as_str() == Some(COMPACTION_PLUGIN)
                && entry.replace(row).is_some()
            {
                return Err(Error::new("DeepSeek ACP 配置中有多个基础压缩插件"));
            }
        }
    }
    let entry = entry.ok_or_else(|| Error::new("DeepSeek ACP 未启用基础压缩插件"))?;
    let mut config = if entry["config"].is_null() {
        Mapping::new()
    } else {
        entry["config"]
            .as_mapping()
            .ok_or_else(|| Error::new("DeepSeek 压缩配置须为可合并的映射"))?
            .clone()
    };
    let inherited_retention = dsh_retain_ratio(&config, Some(0.16));
    let policies = config
        .entry(Yaml::from("modelPolicies"))
        .or_insert_with(|| Yaml::Sequence(Vec::new()))
        .as_sequence_mut()
        .ok_or_else(|| Error::new("DeepSeek 按模型压缩策略须为可合并的列表"))?;
    let mut matching = policies.iter_mut().filter(|policy| {
        policy["provider"].as_str() == Some(provider) && policy["model"].as_str() == Some(model)
    });
    let policy = matching.next();
    if matching.next().is_some() {
        return Err(Error::new("DeepSeek ACP 对所选模型重复配置了压缩策略"));
    }
    let threshold = f64::from(percent) / 100.0;
    let retention = policy
        .as_ref()
        .and_then(|value| value.as_mapping())
        .map_or(inherited_retention, |value| {
            dsh_retain_ratio(value, inherited_retention)
        });
    if retention.is_some_and(|ratio| ratio >= threshold) {
        return Err(Error::new(
            "DeepSeek 自动压缩比例必须高于此模型的原生近期上下文保留比例",
        ));
    }
    let ratio = Yaml::from(threshold);
    if let Some(policy) = policy {
        policy["thresholdRatio"] = ratio;
    } else {
        policies.push(Yaml::Mapping(Mapping::from_iter([
            (Yaml::from("provider"), Yaml::from(provider)),
            (Yaml::from("model"), Yaml::from(model)),
            (Yaml::from("thresholdRatio"), ratio),
        ])));
    }

    let patch = [Mapping::from_iter([
        (Yaml::from("id"), Yaml::from(COMPACTION_ID)),
        (Yaml::from("name"), Yaml::from(COMPACTION_PLUGIN)),
        (Yaml::from("config"), Yaml::Mapping(config)),
    ])];
    let encoded = serde_yaml_ng::to_string(&patch)
        .map_err(|_| Error::new("DeepSeek 压缩策略无法编码为启动配置"))?;
    Ok(encoded.replace(LOCAL_EXPRESSION, "!!js").into_bytes())
}

fn dsh_retain_ratio(config: &Mapping, fallback: Option<f64>) -> Option<f64> {
    if config.contains_key(Yaml::from("retainTokens")) {
        return None;
    }
    config
        .get(Yaml::from("retainRatio"))
        .map_or(fallback, Yaml::as_f64)
}

fn initialize(rpc: &mut rpc::RpcClient, require_http_mcp: bool) -> Result<()> {
    let result = rpc.request(
        "initialize",
        &json!({
            "protocolVersion":1,"clientInfo":{"name":"velune","version":"0.1.0-beta.1"},
            "clientCapabilities":{}
        }),
    )?;
    if result["protocolVersion"] != 1
        || result["agentCapabilities"]["sessionCapabilities"]
            .get("resume")
            .is_none_or(|resume| !resume.is_object())
    {
        return Err(Error::new("DeepSeek ACP 协议或恢复能力与适配器不匹配"));
    }
    if require_http_mcp && result["agentCapabilities"]["mcpCapabilities"]["http"] != true {
        return Err(Error::new("DeepSeek ACP 未公布 HTTP MCP 能力"));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod question_reconciliation_tests;

#[cfg(all(test, unix))]
mod tests;
