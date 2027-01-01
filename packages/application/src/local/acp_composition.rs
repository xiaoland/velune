use super::*;
use crate::conversation::ConversationSnapshot;
use execution_workers::{ExecutionCommandKind, ExecutionSuccess, ExecutionTicket};
use velune_agent_runtime::acp::{Client, Config};

pub(super) struct AcpConfigWrite {
    receipt:
        std::sync::mpsc::Receiver<velune_agent_runtime::acp::Result<Vec<crate::AcpConfigOption>>>,
    ticket: ExecutionTicket,
}

pub(super) struct PreparedAcpSession {
    client: Client,
    execution: execution::SessionExecution,
    selection: Option<crate::ModelSelection>,
}

impl CoreRuntime {
    fn acp_client(&self, runtime: &RuntimeInstance) -> Result<Client, RuntimeError> {
        self.resolve_runtime_address(&runtime.id)
            .require_available()?;
        let config = self.acp_configuration(runtime, Vec::new())?;
        self.prepare_runtime_location(runtime)?;
        let (client, capabilities) = connect_acp(config, self.telemetry.as_ref())?;
        self.acp_capability_cache
            .borrow_mut()
            .insert(runtime.id.clone(), capabilities);
        Ok(client)
    }

    pub(super) fn acp_configuration(
        &self,
        runtime: &RuntimeInstance,
        mcp_servers: Vec<velune_agent_runtime::mcp::Server>,
    ) -> Result<Config, RuntimeError> {
        use velune_agent_runtime::acp_adapter::Adapter;
        let adapter = match runtime.type_id {
            RuntimeKind::Devin => Adapter::Devin,
            _ => {
                let launch = runtime.acp_launch()?;
                Adapter::Generic {
                    args: launch.args,
                    environment: launch.environment,
                }
            }
        };
        let resolved = self.resolve_runtime_execution(runtime)?;
        let (execution, os_home) = self.runtime_location_from(runtime, &resolved)?;
        Ok(Config {
            binary: setting_path(self.checked_runtime(runtime)?.as_ref(), "binary")?,
            adapter,
            execution,
            environment_settings: resolved.environment_settings,
            os_home,
            mcp_servers,
        })
    }

    pub(crate) fn acp_launch(&self, runtime_id: String) -> Result<crate::AcpLaunch, RuntimeError> {
        Ok(self
            .resolve_runtime_address(&runtime_id)
            .require_configured()?
            .instance()
            .acp_launch()?)
    }

    pub(crate) fn acp_runtime_info(
        &self,
        runtime_id: String,
    ) -> Result<crate::AcpRuntimeInfo, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .require_configured()?
            .instance();
        if self.session.execution_runtime_id() == Some(&runtime.id)
            && let ActiveState::Acp(session) = &self.session.active_state
        {
            return Ok(acp_runtime_info(session));
        }
        let mut session = self.acp_client(runtime)?;
        let info = acp_runtime_info(&session);
        session
            .shutdown()
            .map_err(|error| RuntimeError::context("ACP 关闭", error))?;
        Ok(info)
    }

    pub(super) fn validate_acp_handoff_target(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<(), RuntimeError> {
        if !runtime.type_id.uses_acp_client() {
            return Ok(());
        }
        let mut session = self.acp_client(runtime)?;
        let supported = session.capabilities().load_session;
        session
            .shutdown()
            .map_err(|error| RuntimeError::context("ACP 关闭", error))?;
        if !supported {
            return Err(RuntimeError::unsupported(
                "目标 ACP Agent 不提供历史加载，无法建立重启后可恢复的跨运行时会话".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn refresh_acp_capabilities(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<(), RuntimeError> {
        if runtime.type_id.uses_acp_client() {
            self.acp_client(runtime)?
                .shutdown()
                .map_err(|error| RuntimeError::context("ACP 关闭", error))?;
        }
        Ok(())
    }

    pub(super) fn prepare_acp_snapshot(
        &mut self,
        snapshot: &ConversationSnapshot,
        selection: Option<&crate::ModelSelection>,
        is_new: bool,
    ) -> Result<(), RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&snapshot.conversation.runtime_id)
            .configured_instance()?
            .clone();
        let cwd = snapshot
            .conversation
            .cwd
            .as_deref()
            .map(PathBuf::from)
            .ok_or_else(|| RuntimeError::invalid("ACP 会话必须指定执行机器上的工作目录"))?;
        let resume = if is_new {
            None
        } else {
            let native_id = snapshot
                .conversation
                .id
                .strip_prefix(&format!("{}:", runtime.id))
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    RuntimeError::invalid_conversation_id(&snapshot.conversation.id, &runtime.id)
                })?;
            let prefix = format!("acp:{native_id}:position:");
            let last_position = snapshot
                .messages
                .iter()
                .filter_map(|message| message.id.strip_prefix(&prefix)?.parse().ok())
                .max()
                .unwrap_or(0);
            Some((native_id.to_owned(), last_position))
        };
        let prepare = self.acp_session_preparation(
            runtime,
            cwd,
            resume,
            selection.cloned(),
            snapshot.conversation.created_at_unix_ms,
        )?;
        self.install_prepared_acp(prepare()?)
    }

    pub(super) fn acp_session_preparation(
        &mut self,
        runtime: RuntimeInstance,
        cwd: PathBuf,
        resume: Option<(String, u64)>,
        selection: Option<crate::ModelSelection>,
        created_at_unix_ms: Option<i64>,
    ) -> Result<impl FnOnce() -> Result<PreparedAcpSession, RuntimeError> + use<>, RuntimeError>
    {
        self.resolve_runtime_address(&runtime.id)
            .require_available()?;
        self.validate_model_selection(&runtime, selection.as_ref())?;
        let servers = self.collaboration_servers(&self.runtime_location(&runtime)?.0);
        let uses_host_collaboration = !servers.is_empty();
        let config = self.acp_configuration(&runtime, servers)?;
        let preparation = self.runtime_preparation(&runtime)?;
        let capture = self.capture_session_execution(&runtime)?;
        let assembly = self.native_assembly_context(&runtime, Some(&cwd), selection.as_ref());
        let conversation = resume
            .as_ref()
            .map(|(id, _)| format!("{}:{id}", runtime.id));
        let overlay = self.overlay_plan(&assembly, conversation.as_deref())?;
        let resource_context = overlay
            .needs_devin_context(runtime.type_id)
            .then(|| self.execution_preparation(&runtime).map(|v| v.0))
            .transpose()?;
        let execution = execution::SessionExecution::native(runtime)
            .with_assembly(assembly)
            .with_capture(capture)
            .with_collaboration(uses_host_collaboration);
        let owner = self.telemetry.clone();
        Ok(move || {
            preparation.prepare()?;
            let resources =
                overlay.acp_resources(execution.runtime.type_id, resource_context.as_ref())?;
            let (mut client, _) = connect_acp_session(config, owner.as_ref(), resources)?;
            let runtime_id = &execution.runtime.id;
            match resume {
                Some((id, position)) if client.capabilities().resume_session => {
                    client.resume(&id, &cwd, runtime_id, position)
                }
                Some((id, position)) => client.load(&id, &cwd, runtime_id).inspect(|_| {
                    client.reserve_message_positions_through(position);
                }),
                None => client.create(&cwd, runtime_id),
            }
            .map_err(|error| RuntimeError::context("ACP 会话准备", error))?;
            client.preserve_conversation_created(created_at_unix_ms);
            if let Some(crate::ModelSelection::Native { model_id, .. }) = &selection {
                client
                    .select_model(model_id)
                    .map_err(|error| RuntimeError::context("ACP 模型选择", error))?;
            }
            Ok(PreparedAcpSession {
                client,
                execution,
                selection,
            })
        })
    }

    pub(super) fn install_prepared_acp(
        &mut self,
        prepared: PreparedAcpSession,
    ) -> Result<(), RuntimeError> {
        let PreparedAcpSession {
            client,
            execution,
            selection,
        } = prepared;
        if !self.session_execution_source(&execution)?.is_current(self) {
            return Err(RuntimeError::invalid("ACP 会话准备期间运行时来源已改变"));
        }
        self.shutdown_active()?;
        self.acp_capability_cache
            .borrow_mut()
            .insert(execution.runtime.id.clone(), acp_capabilities(&client));
        self.install_execution(ActiveState::Acp(Box::new(client)), execution);
        self.session.model_selection = Some(selection);
        self.session.pending_native_fork = None;
        Ok(())
    }

    pub(crate) fn acp_session_config(
        &mut self,
        runtime_id: &str,
        id: &str,
        update: Option<(String, crate::AcpConfigValue)>,
    ) -> Result<Vec<crate::AcpConfigOption>, RuntimeError> {
        let source = self.conversation_operation_runtime_id(runtime_id, id)?;
        self.ensure_active(&source)?;
        if self
            .current_snapshot()
            .is_none_or(|snapshot| snapshot.conversation.id != id)
        {
            return Err(RuntimeError::invalid("ACP 配置不属于当前会话"));
        }
        let ticket = self.execution_control_ticket(ExecutionCommandKind::AcpConfig)?;
        let ActiveState::Acp(session) = &mut self.session.active_state else {
            return Err(RuntimeError::unsupported("当前会话不是通用 ACP".into()));
        };
        if let Some((config_id, value)) = update {
            if self.session.acp_config_write.is_some() {
                return Err(RuntimeError::busy());
            }
            if let Some(ticket) = ticket {
                let receipt = session
                    .begin_config_option(config_id, value)
                    .map_err(|error| RuntimeError::context("ACP 配置选择", error))?;
                self.session.acp_config_write = Some(AcpConfigWrite { receipt, ticket });
                self.mark_execution_started(ticket);
                return Ok(Vec::new());
            }
            session
                .set_config_option(&config_id, value)
                .map_err(|error| RuntimeError::context("ACP 配置选择", error))?;
            self.session.model_selection = Some(None);
        }
        Ok(session.config_options().to_vec())
    }

    pub(super) fn advance_acp_config_write(&mut self, retiring: bool) {
        let Some(pending) = self.session.acp_config_write.take() else {
            return;
        };
        let result = match pending.receipt.try_recv() {
            Ok(result) => result.map_err(|error| RuntimeError::context("ACP 配置选择", error)),
            Err(std::sync::mpsc::TryRecvError::Empty) if !retiring => {
                self.session.acp_config_write = Some(pending);
                return;
            }
            Err(_) => Err(RuntimeError::operation_indeterminate(
                "原 ACP 连接关闭，配置更新未确认",
            )),
        };
        if result.is_ok() {
            self.session.model_selection = Some(None);
        }
        self.execution_results
            .insert(pending.ticket, result.map(ExecutionSuccess::AcpConfig));
    }

    pub(super) fn delete_acp_conversation(
        &mut self,
        runtime: &RuntimeInstance,
        id: &str,
    ) -> Result<super::conversations::NativeManagement, RuntimeError> {
        use super::conversations::{
            NativeManagement, deletion_confirmation_error, native_management_error,
        };
        use velune_application_api::DeletionEvidence;
        let native_id = id
            .strip_prefix(&format!("{}:", runtime.id))
            .filter(|id| !id.is_empty())
            .ok_or_else(|| RuntimeError::invalid_conversation_id(id, &runtime.id))?;
        let mut session = self.acp_client(runtime)?;
        if !session.capabilities().delete_session {
            return Err(RuntimeError::unsupported(
                "此 ACP Agent 不支持删除会话".into(),
            ));
        }
        if session.capabilities().list_sessions {
            let listed = session.list_sessions(None, &runtime.id).map_err(|error| {
                deletion_confirmation_error(RuntimeError::context("ACP 会话列表", error))
            })?;
            if listed.as_ref().iter().all(|summary| summary.id != id) {
                let closed = session
                    .shutdown()
                    .map_err(|error| RuntimeError::context("ACP 关闭", error));
                return Ok(NativeManagement::Deleted(
                    DeletionEvidence::ConfirmedAbsent,
                    closed,
                ));
            }
        }
        if self
            .native_snapshot()
            .is_some_and(|snapshot| snapshot.conversation.id == id)
        {
            self.shutdown_active()?;
            self.ensure_writer_reaped(&runtime.id, id)?;
            self.session.unsubmitted_draft = None;
        }
        session
            .delete_session(native_id)
            .map_err(|error| native_management_error("ACP 会话删除", error.into()))?;
        let finished = if !self.owner_wakers.is_empty()
            && let Some(reaper) = &mut self.execution_workers.reaper
        {
            reaper.submit(None, None, None, move || {
                reaping::close_execution(
                    ActiveState::Acp(Box::new(session)),
                    None,
                    reaping::CloseMode::Stop,
                    Vec::new(),
                )
            });
            Ok(())
        } else {
            session
                .shutdown()
                .map_err(|error| RuntimeError::context("ACP 关闭", error))
        };
        Ok(NativeManagement::Deleted(
            DeletionEvidence::NativeApplied,
            finished,
        ))
    }
}

pub(super) fn connect_acp(
    config: Config,
    telemetry: Option<&Arc<velune_telemetry::ClientTelemetry>>,
) -> Result<(Client, crate::AcpCapabilities), RuntimeError> {
    connect_acp_session(config, telemetry, Default::default())
}
pub(super) fn connect_acp_session(
    config: Config,
    telemetry: Option<&Arc<velune_telemetry::ClientTelemetry>>,
    mut resources: velune_agent_runtime::native::SessionResources,
) -> Result<(Client, crate::AcpCapabilities), RuntimeError> {
    let servers = std::mem::take(&mut resources.acp_servers);
    let mut client = telemetry::observe(telemetry, "harness.start", || {
        Client::connect_with_resources(config, resources)
    })
    .map_err(|error| RuntimeError::context("ACP 初始化", error))?;
    client
        .add_session_servers(servers)
        .map_err(|error| RuntimeError::context("ACP 会话资源", error))?;
    let capabilities = acp_capabilities(&client);
    Ok((client, capabilities))
}

pub(super) const ACP_AUTHENTICATION_REQUIRED: &str = "authentication_required";

pub(super) fn acp_authentication_required(
    detail: &str,
    user_message: Option<&str>,
) -> RuntimeError {
    let mut failure = velune_application_api::Failure::new(
        velune_application_api::FailureClass::NeedsAuth,
        detail,
    );
    failure.code = ACP_AUTHENTICATION_REQUIRED.into();
    failure.external_message = user_message.map(str::to_owned);
    RuntimeError::from(failure)
}

pub(super) fn is_acp_authentication_required(error: &RuntimeError) -> bool {
    matches!(error, RuntimeError::Contract(failure) if failure.code == ACP_AUTHENTICATION_REQUIRED)
}

pub(super) fn list_acp_sessions(
    mut session: Client,
    runtime_id: &str,
) -> Result<
    (
        velune_agent_runtime::creation::Retained<Vec<ConversationSummary>>,
        std::collections::BTreeSet<String>,
    ),
    RuntimeError,
> {
    if !session.capabilities().list_sessions {
        return Err(RuntimeError::unsupported(
            "此 ACP Agent 不提供会话列表；当前会话仍可使用，已知会话可按 load 能力显式打开".into(),
        ));
    }
    let summaries = session
        .list_sessions_with_pins(None, runtime_id)
        .map_err(|error| {
            if error.code() == ACP_AUTHENTICATION_REQUIRED {
                acp_authentication_required(&format!("ACP 会话列表：{error}"), error.user_message())
            } else {
                RuntimeError::context("ACP 会话列表", error)
            }
        });
    let closed = session
        .shutdown()
        .map_err(|error| RuntimeError::context("ACP 关闭", error));
    let summaries = summaries?;
    closed?;
    Ok(summaries)
}

pub(super) fn load_acp_history(
    config: Config,
    runtime_id: &str,
    native_id: &str,
    cwd: &Path,
    resume_only_head: Option<velune_agent_runtime::creation::Retained<ConversationSnapshot>>,
) -> Result<
    (
        velune_agent_runtime::creation::Retained<ConversationSnapshot>,
        crate::AcpCapabilities,
    ),
    RuntimeError,
> {
    let mut session =
        Client::connect(config).map_err(|error| RuntimeError::context("ACP 初始化", error))?;
    let capabilities = acp_capabilities(&session);
    let snapshot = if capabilities.load_session {
        session
            .load(native_id, cwd, runtime_id)
            .map_err(|error| RuntimeError::context("ACP 原生历史加载", error))
    } else if capabilities.resume_session
        && let Some(head) = resume_only_head
    {
        Ok(head)
    } else {
        Err(RuntimeError::unsupported(
            "此 ACP Agent 不提供会话历史加载；持久跨运行时接续需要可重读的原生历史".into(),
        ))
    };
    let closed = session
        .shutdown()
        .map_err(|error| RuntimeError::context("ACP 关闭", error));
    let snapshot = snapshot?;
    closed?;
    Ok((snapshot, capabilities))
}

pub(super) fn acp_capabilities(session: &Client) -> crate::AcpCapabilities {
    let capabilities = session.capabilities();
    crate::AcpCapabilities {
        load_session: capabilities.load_session,
        list_sessions: capabilities.list_sessions,
        resume_session: capabilities.resume_session,
        close_session: capabilities.close_session,
        delete_session: capabilities.delete_session,
    }
}

fn acp_runtime_info(session: &Client) -> crate::AcpRuntimeInfo {
    crate::AcpRuntimeInfo {
        capabilities: acp_capabilities(session),
        agent_info: session.agent_info().map(|info| crate::AcpAgentInfo {
            name: info.name.clone(),
            title: info.title.clone(),
            version: info.version.clone(),
        }),
        auth_methods: session
            .auth_methods()
            .iter()
            .map(|method| crate::AcpAuthMethod {
                id: method.id.clone(),
                name: method.name.clone(),
                description: method.description.clone(),
            })
            .collect(),
    }
}
