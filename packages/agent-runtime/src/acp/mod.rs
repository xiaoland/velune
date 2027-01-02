pub use crate::native::{Error, Result};
use crate::{
    conversation::*,
    execution::ExecutionTarget,
    native::rpc::{
        CONTROL_TIMEOUT, RpcClient,
        dependencies::{Dependencies, DependencyOwner, Setting},
        observe_request,
    },
    send_plan::{LiveChanges, RelaunchCause, SendHold, SendPlan, SendSettings},
};
use agent_client_protocol_schema::v1 as wire;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Instant,
};
mod requests;
mod timeouts;
use timeouts::{CANCEL_GRACE, request_timeout};
mod sessions;
mod settings;
mod steering;

mod auto_compaction;
mod config;
mod prompt;
pub(crate) use prompt::{FORCE_END_NOTICE, PromptConfirmation, cancel_prompt};
pub use prompt::{PromptOutcome, PromptReceipt};
mod projection;
pub use config::{ConfigChoice, ConfigOption, ConfigValue};
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    pub binary: PathBuf,
    pub adapter: crate::acp_adapter::Adapter,
    pub execution: ExecutionTarget,
    pub environment_settings: crate::execution::RuntimeEnvironmentSettings,
    pub os_home: Option<PathBuf>,
    pub mcp_servers: Vec<crate::mcp::Server>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub mcp_http: bool,
    pub load_session: bool,
    pub list_sessions: bool,
    pub resume_session: bool,
    pub close_session: bool,
    pub delete_session: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    pub name: String,
    pub title: Option<String>,
    pub version: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AuthMethod {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

struct Permission {
    rpc_id: Value,
    options: Vec<String>,
}

struct Elicitation {
    rpc_id: Value,
    params: Value,
}

pub struct Client {
    config: Config,
    rpc: RpcClient,
    dependencies: Option<Dependencies<Self>>,
    capabilities: Capabilities,
    extensions: crate::acp_adapter::Extensions,
    prompt_image: bool,
    agent_info: Option<AgentInfo>,
    auth_methods: Vec<AuthMethod>,
    options: Vec<ConfigOption>,
    options_observed_at_ms: Option<i64>,
    config_unconfirmed: bool,
    cancel_grace: std::time::Duration,
    cancel_deadline: Option<Instant>,
    auto_compaction: Option<auto_compaction::Applied>,
    snapshot: Option<ConversationSnapshot>,
    native_id: Option<String>,
    prompt_id: Option<u64>,
    steering: Option<steering::Steering>,
    prompt_confirmation: Option<PromptConfirmation>,
    permissions: BTreeMap<String, Permission>,
    elicitations: BTreeMap<String, Elicitation>,
    epoch: String,
    sequence: u64,
    message_sequence: u64,
    pending_user_echo: Option<String>,
    establishing: bool,
    replaying_history: bool,
    initial_updates: crate::transport::DeferredRecords,
    stream: Option<projection::Stream>,
    mcp_servers: Vec<Value>,
    mcp: Option<crate::mcp::Prepared>,
    _initialization_data: Option<crate::creation::Retained<()>>,
    _conversation_data: Option<crate::creation::DataRetention>,
    _session_data: Option<crate::creation::Retained<()>>,
    _options_data: Option<crate::creation::Retained<()>>,
    _snapshot_data: Vec<crate::creation::Retained<()>>,
    _interaction_data: BTreeMap<String, crate::creation::Retained<()>>,
    _initial_update_data: std::collections::VecDeque<crate::creation::DataRetention>,
}

impl DependencyOwner for Client {
    fn dependencies(&mut self) -> &mut Option<Dependencies<Self>> {
        &mut self.dependencies
    }

    fn rpc(&mut self) -> &mut RpcClient {
        &mut self.rpc
    }
}

impl Client {
    pub fn connect(config: Config) -> Result<Self> {
        Self::connect_with_resources(config, Default::default())
    }
    pub fn connect_with_resources(
        config: Config,
        resources: crate::native::SessionResources,
    ) -> Result<Self> {
        config.execution.validate()?;
        if config.execution.validate_path(&config.binary).is_err() {
            return Err(Error::new("ACP 可执行文件必须为目标机器上的绝对路径"));
        }
        let (args, environment) = config
            .adapter
            .launch(&config.execution, config.os_home.as_deref());
        if args.iter().any(|arg| arg.contains('\0'))
            || environment.iter().any(|(key, value)| {
                key.is_empty() || key.contains(['=', '\0']) || value.contains('\0')
            })
        {
            return Err(Error::new("ACP 启动参数或环境变量无效"));
        }
        if config.os_home.is_some() && environment.contains_key("HOME") {
            return Err(Error::new(
                "ACP HOME 已由运行时执行配置指定，不能在环境变量中重复指定",
            ));
        }
        let mut mcp = crate::mcp::Prepared::new(
            &config.mcp_servers,
            &config.execution,
            config.os_home.as_deref(),
        )?;
        let mut command = velune_process::command(&config.binary);
        command.args(args).envs(environment);
        let rpc = RpcClient::spawn_with_settings(
            resources.launch(&config.execution, command),
            &config.execution,
            config.os_home.as_deref(),
            &config.environment_settings,
        )?;
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes).map_err(|error| Error::new(error.to_string()))?;
        let mut client = Self {
            config,
            rpc,
            dependencies: None,
            capabilities: Capabilities::default(),
            extensions: Default::default(),
            prompt_image: false,
            agent_info: None,
            auth_methods: Vec::new(),
            options: Vec::new(),
            options_observed_at_ms: None,
            config_unconfirmed: false,
            cancel_grace: CANCEL_GRACE,
            cancel_deadline: None,
            auto_compaction: None,
            snapshot: None,
            native_id: None,
            prompt_id: None,
            steering: None,
            prompt_confirmation: None,
            permissions: BTreeMap::new(),
            elicitations: BTreeMap::new(),
            epoch: format!("{:x}", u64::from_le_bytes(bytes)),
            sequence: 0,
            message_sequence: 0,
            pending_user_echo: None,
            establishing: false,
            replaying_history: false,
            initial_updates: Default::default(),
            stream: None,
            mcp_servers: Vec::new(),
            mcp: None,
            _initialization_data: None,
            _conversation_data: None,
            _session_data: None,
            _options_data: None,
            _snapshot_data: Vec::new(),
            _interaction_data: BTreeMap::new(),
            _initial_update_data: std::collections::VecDeque::new(),
        };
        let response: crate::creation::Retained<wire::InitializeResponse> = client.request(
            "initialize",
            &json!({
                "protocolVersion":1,
                "clientInfo":{"name":"velune","version":env!("CARGO_PKG_VERSION")},
                "clientCapabilities":{"session":{"configOptions":{"boolean":{}}},"elicitation":{"form":{}}}
            }),
        )?;
        let (response, initialization_retention) = response.into_parts();
        if response.protocol_version != agent_client_protocol_schema::ProtocolVersion::V1 {
            return Err(Error::with_code(
                "ACP Agent 未协商可支持的协议版本 1",
                "unsupported",
            ));
        }
        let capabilities = &response.agent_capabilities;
        client.extensions = client.config.adapter.negotiate(capabilities.meta.as_ref());
        let sessions = &capabilities.session_capabilities;
        client.capabilities = Capabilities {
            mcp_http: capabilities.mcp_capabilities.http,
            load_session: capabilities.load_session,
            list_sessions: sessions.list.is_some(),
            resume_session: sessions.resume.is_some(),
            close_session: sessions.close.is_some(),
            delete_session: sessions.delete.is_some(),
        };
        client.prompt_image = capabilities.prompt_capabilities.image;
        client.mcp_servers = mcp.acp_servers(client.capabilities.mcp_http)?;
        client.mcp = Some(mcp);
        client.agent_info = response.agent_info.map(|info| AgentInfo {
            name: info.name,
            title: info.title,
            version: info.version,
        });
        client.auth_methods = response
            .auth_methods
            .into_iter()
            .map(|method| AuthMethod {
                id: method.id().to_string(),
                name: method.name().to_owned(),
                description: method.description().map(str::to_owned),
            })
            .collect();
        client._initialization_data = Some(crate::creation::Retained::from_parts(
            (),
            initialization_retention,
        ));
        Ok(client)
    }

    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    pub fn agent_info(&self) -> Option<&AgentInfo> {
        self.agent_info.as_ref()
    }
    pub fn auth_methods(&self) -> &[AuthMethod] {
        &self.auth_methods
    }
    pub fn config_options(&self) -> &[ConfigOption] {
        &self.options
    }
    pub fn snapshot(&self) -> Option<&ConversationSnapshot> {
        self.snapshot.as_ref()
    }
    fn snapshot_retention_copy(&self) -> Result<crate::creation::DataRetention> {
        let mut ownership = self
            ._conversation_data
            .as_ref()
            .map(crate::creation::DataRetention::try_clone)
            .transpose()
            .map_err(|error| Error::with_code(error.to_string(), "queue_full"))?
            .unwrap_or_default();
        for source in self
            ._session_data
            .iter()
            .chain(&self._options_data)
            .chain(&self._snapshot_data)
            .chain(self._interaction_data.values())
        {
            let (_, retained) = source
                .try_clone()
                .map_err(|error| Error::with_code(error.to_string(), "queue_full"))?
                .into_parts();
            ownership = ownership.merge(retained);
        }
        Ok(ownership)
    }
    pub fn owned_snapshot(&self) -> Result<crate::creation::Retained<ConversationSnapshot>> {
        let ownership = self.snapshot_retention_copy()?;
        let snapshot = self
            .snapshot
            .as_ref()
            .ok_or_else(|| Error::new("ACP 会话尚未打开"))?;
        Ok(crate::creation::Retained::from_parts(
            snapshot.clone(),
            ownership,
        ))
    }
    pub fn turn_running(&self) -> bool {
        self.prompt_id.is_some() || self.steering_deadline().is_some()
    }
    pub fn connection_closed(&self) -> bool {
        self.rpc.is_closed()
    }

    pub fn send(&mut self, text: &str, images: &[crate::TurnImage]) -> Result<()> {
        self.write_prompt(text, images)
    }

    pub fn send_planned(&mut self, input: &crate::TurnInput, plan: SendPlan) -> Result<()> {
        self.ensure_idle()?;
        self.validate_prompt(&input.text, &input.images)?;
        let SendPlan::Write {
            live_changes:
                LiveChanges::Acp {
                    model,
                    auto_compaction,
                },
        } = plan
        else {
            return Err(Error::new("ACP 会话尚未准备发送"));
        };
        let effort = input.effort.clone();
        let mode = input.permission_mode.clone();
        let input = input.clone();
        let mut chain = Dependencies::new(move |client: &mut Self, result| {
            let sent = result.and_then(|()| {
                if crate::LiveConversation::has_pending_requests(client) {
                    return Err(Error::with_code("请先处理当前运行时请求", "send_held"));
                }
                client.write_prompt(&input.text, &input.images)
            });
            if let Err(error) = sent {
                if client.prompt_confirmation.is_some() {
                    PromptConfirmation::reject(&mut client.prompt_confirmation, &error);
                } else {
                    client.notice(&error.to_string());
                }
            }
            Ok(())
        });
        if let Some(model) = model {
            if let Some(id) = self.model_change(&model)? {
                Self::write_config(&mut chain, id, ConfigValue::Select(model));
            }
        } else if self.config_unconfirmed {
            return Err(Error::new("ACP 会话配置尚未确认，请先选择会话配置或模型"));
        }
        if let Some(effort) = effort {
            // Only the answer to the model change describes the new model's choices.
            chain.then(move |client| {
                let option = client
                    .config
                    .adapter
                    .effort(&client.options)
                    .ok_or_else(|| unsupported("推理强度"))?;
                let desired = ConfigValue::Select(effort);
                if option.value == desired {
                    return Ok(None);
                }
                client
                    .config_setting(option.id.clone(), desired, |_| Ok(()))
                    .map(Some)
            });
        }
        if let Some(mode) = mode {
            chain.then(move |client| {
                let option = client
                    .config
                    .adapter
                    .permission(&client.options)
                    .ok_or_else(|| unsupported("权限模式"))?;
                let desired = ConfigValue::Select(mode);
                if option.value == desired {
                    return Ok(None);
                }
                client
                    .config_setting(option.id.clone(), desired, |_| Ok(()))
                    .map(Some)
            });
        }
        let desired = match auto_compaction {
            Some(AutoCompactionSetting::Acp { option_id, value }) => Some((option_id, value)),
            _ => None,
        };
        Self::write_auto_compaction(&mut chain, desired);
        chain.start(self)
    }

    pub fn send_with_confirmation(
        &mut self,
        input: &crate::TurnInput,
        plan: SendPlan,
    ) -> Result<PromptReceipt> {
        self.ensure_idle()?;
        let receipt = PromptConfirmation::start(&mut self.prompt_confirmation);
        self.send_planned(input, plan).inspect_err(|_| {
            self.prompt_confirmation = None;
        })?;
        Ok(receipt)
    }

    fn validate_prompt(&self, text: &str, images: &[crate::TurnImage]) -> Result<()> {
        if text.trim().is_empty() && images.is_empty() {
            return Err(Error::new("消息内容为空"));
        }
        if !images.is_empty() && !self.prompt_image {
            return Err(Error::with_code("此 ACP Agent 不接受图片", "unsupported"));
        }
        Ok(())
    }

    fn write_prompt(&mut self, text: &str, images: &[crate::TurnImage]) -> Result<()> {
        self.ensure_idle()?;
        self.validate_prompt(text, images)?;
        let request = self.enqueue_prompt(text, images)?;
        self.project_prompt(text, images, request);
        Ok(())
    }

    fn enqueue_prompt(&mut self, text: &str, images: &[crate::TurnImage]) -> Result<u64> {
        let id = self.session_id()?.to_owned();
        let prompt = (!text.is_empty())
            .then(|| json!({"type":"text","text":text}))
            .into_iter()
            .chain(images.iter().map(|image| {
                json!({"type":"image","mimeType":image.kind.media_type(),"data":image.base64()})
            }))
            .collect::<Vec<_>>();
        self.rpc.enqueue_request(
            "session/prompt",
            &json!({"sessionId":id,"prompt":prompt}),
            Instant::now() + CONTROL_TIMEOUT,
        )
    }

    fn project_prompt(&mut self, text: &str, images: &[crate::TurnImage], request: u64) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.executions.begin(ExecutionKind::UserTurn, false);
        }
        self.prompt_id = Some(request);
        let message_id = self.project_input(text, images);
        PromptConfirmation::dispatched(&mut self.prompt_confirmation, &message_id);
        self.state(RunState::Running, false, true);
    }

    fn project_input(&mut self, text: &str, images: &[crate::TurnImage]) -> String {
        self.complete_stream();
        self.stream = None;
        let message_id = self.next_message_id();
        self.pending_user_echo = Some(message_id.clone());
        self.message(Message {
            turn_settings: self.confirmed_turn_settings(),
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
            id: message_id.clone(),
            role: MessageRole::User,
            completed: true,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: (!text.is_empty())
                .then(|| MessageBlock::Text { text: text.into() })
                .into_iter()
                .chain(images.iter().map(crate::TurnImage::message_block))
                .collect(),
        });
        message_id
    }

    pub fn cancel(&mut self) -> Result<()> {
        if !self.turn_running() {
            return Ok(());
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.run_state == RunState::Stopping)
        {
            self.shutdown()?;
            self.notice_closed(FORCE_END_NOTICE);
            return Ok(());
        }
        let id = self.session_id()?.to_owned();
        if let Err(error) = self
            .cancel_permissions()
            .and_then(|()| cancel_prompt(&mut self.rpc, &id))
        {
            self.fail();
            return Err(error);
        }
        self.cancel_deadline = Some(Instant::now() + self.cancel_grace);
        self.state(RunState::Stopping, false, true);
        Ok(())
    }

    pub fn reply(&mut self, interaction_id: &str, reply: RuntimeInteractionReply) -> Result<()> {
        if let Some(elicitation) = self.elicitations.get(interaction_id) {
            let result = crate::elicitation::reply(&elicitation.params, reply)?;
            if let Err(error) = self.rpc.respond(&elicitation.rpc_id, &result) {
                self.fail();
                return Err(error);
            }
            self.elicitations.remove(interaction_id);
            self.remove_interaction(interaction_id);
            return Ok(());
        }
        let permission = self
            .permissions
            .get(interaction_id)
            .ok_or_else(|| Error::new("ACP 权限请求已失效"))?;
        let outcome = match reply {
            RuntimeInteractionReply::Decision { option_id }
                if permission.options.contains(&option_id) =>
            {
                json!({"outcome":"selected","optionId":option_id})
            }
            RuntimeInteractionReply::Cancel => json!({"outcome":"cancelled"}),
            _ => return Err(Error::new("ACP 权限回复不属于当前公布的选项")),
        };
        if let Err(error) = self
            .rpc
            .respond(&permission.rpc_id, &json!({"outcome":outcome}))
        {
            self.fail();
            return Err(error);
        }
        self.permissions.remove(interaction_id);
        self.remove_interaction(interaction_id);
        Ok(())
    }

    fn remove_interaction(&mut self, interaction_id: &str) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot
                .pending_interactions
                .retain(|interaction| interaction.id != interaction_id);
            snapshot.revision += 1;
        }
        self._interaction_data.remove(interaction_id);
    }

    pub fn withdraw_unwritten_input(&mut self) {
        Dependencies::abort(self, Error::new("原 ACP 连接关闭前，输入尚未写出"));
    }

    pub(crate) fn has_pending_metadata(&self) -> bool {
        self.dependencies.is_some() || self.rpc.has_pending_writes()
    }

    pub(crate) fn register_waker(&self, waker: &std::task::Waker) {
        self.rpc.readiness.register(waker);
    }

    pub(crate) fn next_poll_deadline(&self) -> Option<Instant> {
        if self.connection_closed() {
            return None;
        }
        self.dependencies
            .as_ref()
            .and_then(Dependencies::next_deadline)
            .into_iter()
            .chain(self.rpc.next_write_deadline())
            .chain(self.cancel_deadline)
            .chain(self.steering_deadline())
            .min()
    }

    pub fn poll(&mut self) -> Result<()> {
        if self.connection_closed() {
            return Ok(());
        }
        if self
            .cancel_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.cancel_deadline = None;
            if self.turn_running()
                && self
                    .snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.run_state == RunState::Stopping)
            {
                // The agent never answered `session/cancel`: end the turn
                // ourselves rather than leave it stopping forever.
                self.shutdown()?;
                self.notice_closed(FORCE_END_NOTICE);
                return Ok(());
            }
        }
        let outcome = self.rpc.poll().and_then(|records| {
            for record in records {
                if let Some(record) = Dependencies::route(self, record) {
                    self.handle(record)?;
                }
            }
            self.expire_steering();
            if self.dependencies.is_some() {
                self.rpc.check_failure()?;
                Dependencies::advance(self)?;
            }
            Ok(())
        });
        if outcome.is_err() {
            self.fail();
        }
        outcome
    }

    fn fail(&mut self) {
        self.rpc.shutdown();
        self.end_connection(RunState::Failed);
        self.notice_closed("ACP 控制连接已终止。");
    }
    fn notice_closed(&mut self, reason: &str) {
        let recovery = if self.capabilities.resume_session || self.capabilities.load_session {
            "发送新消息时将恢复原会话。"
        } else {
            "此 ACP Agent 不支持重新加载会话，已收到的消息仍可查看。"
        };
        self.notice(&format!("{reason}{recovery}"));
    }
    fn end_connection(&mut self, state: RunState) {
        Dependencies::abort(self, Error::new("ACP 连接已关闭"));
        self.mcp = None;
        self.prompt_id = None;
        self.prompt_confirmation = None;
        self.finish(state);
    }
    fn finish(&mut self, state: RunState) {
        // A disconnect may leave the insert unconfirmed even though the
        // original prompt has already returned its terminal outcome.
        let state = match self.retire_steering() {
            Some(end) => end.finish(self.snapshot.as_mut()),
            None => state,
        };
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.executions.finish(None);
        }
        self.permissions.clear();
        self.elicitations.clear();
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.pending_interactions.clear();
        }
        self.complete_messages();
        self.stream = None;
        self.pending_user_echo = None;
        self.state(
            state,
            !self.connection_closed()
                || self.capabilities.resume_session
                || self.capabilities.load_session,
            false,
        );
    }
}

fn project_permission_option(option: wire::PermissionOption) -> InteractionOption {
    InteractionOption {
        id: option.option_id.to_string(),
        label: option.name,
        approval_kind: approval_option_kind(option.kind),
    }
}

pub(crate) fn approval_option_kind(kind: wire::PermissionOptionKind) -> Option<ApprovalOptionKind> {
    use wire::PermissionOptionKind;
    Some(match kind {
        PermissionOptionKind::AllowOnce => ApprovalOptionKind::AllowOnce,
        PermissionOptionKind::RejectOnce => ApprovalOptionKind::RejectOnce,
        PermissionOptionKind::AllowAlways => ApprovalOptionKind::AllowAlways,
        PermissionOptionKind::RejectAlways => ApprovalOptionKind::RejectAlways,
        _ => return None,
    })
}

fn unsupported(method: &str) -> Error {
    Error::with_code(format!("此 ACP Agent 未公布 {method} 能力"), "unsupported")
}
fn rpc_error(error: &Value) -> Result<Error> {
    let error: wire::Error = serde_json::from_value(error.clone())
        .map_err(|error| Error::new(format!("ACP 错误响应无效：{error}")))?;
    let category = match error.code {
        wire::ErrorCode::MethodNotFound => "unsupported",
        wire::ErrorCode::AuthRequired => "authentication_required",
        _ => "rpc",
    };
    let failure = Error::with_code(
        format!("ACP 请求失败（{}）：{error}", i32::from(error.code)),
        category,
    );
    Ok(if error.code == wire::ErrorCode::AuthRequired {
        failure.with_user_message(&error.message)
    } else {
        failure
    })
}
fn meta_created_unix_ms(meta: Option<&wire::Meta>) -> Option<i64> {
    meta.and_then(|meta| meta.get("cognition.ai/createdAt"))
        .and_then(|value| {
            value.as_str().and_then(timestamp).or_else(|| {
                value.as_i64().map(|at| {
                    if at < 1_000_000_000_000 {
                        at.saturating_mul(1000)
                    } else {
                        at
                    }
                })
            })
        })
}

fn timestamp(value: &str) -> Option<i64> {
    time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
        .ok()
        .and_then(|time| i64::try_from(time.unix_timestamp_nanos() / 1_000_000).ok())
}

#[cfg(test)]
mod resilience_tests;
#[cfg(test)]
mod tests;
