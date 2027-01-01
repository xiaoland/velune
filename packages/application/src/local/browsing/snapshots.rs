use super::*;

impl CoreRuntime {
    pub(in crate::local) fn validate_session_model(
        &self,
        runtime: &RuntimeInstance,
        key: &str,
    ) -> Result<(), RuntimeError> {
        let allows_host_loopback = self
            .resolve_runtime_execution(runtime)?
            .allows_host_loopback();
        self.validate_managed_model(runtime, key, allows_host_loopback)
    }

    pub(in crate::local) fn validate_managed_model(
        &self,
        runtime: &RuntimeInstance,
        key: &str,
        allows_host_loopback: bool,
    ) -> Result<(), RuntimeError> {
        if !allows_host_loopback {
            return Err(RuntimeError::unsupported(
                "此运行环境不支持连接 Velune 托管网关".into(),
            ));
        }
        let gateway = self
            .gateways
            .iter()
            .find(|g| g.id == runtime.gateway_id)
            .ok_or_else(|| RuntimeError::not_found("网关", &runtime.gateway_id))?;
        let provider = gateway
            .resolve_dispatch(key)
            .map_err(|error| {
                RuntimeError::invalid(match error {
                    "provider is disabled" => "所选模型所属的提供商已停用，请启用提供商或重新选择",
                    "model route is disabled" => "所选模型路由已停用，请启用路由或重新选择",
                    "model route has no available target" => {
                        "所选模型路由没有可用成员，请检查成员模型"
                    }
                    _ => "所选会话模型已不存在，请重新选择",
                })
            })?
            .provider();
        let protocols = crate::config::runtime_provider_protocols(runtime.type_id);
        if !protocols.contains(&provider.protocol) {
            return Err(RuntimeError::invalid("所选模型协议不适用于此运行时版本"));
        }
        Ok(())
    }

    pub(in crate::local) fn invalidate_execution(&mut self) -> Result<(), RuntimeError> {
        self.ensure_work_ended()?;
        let cloud_turn = self.session.turn_running() && !self.session.holds_host_runtime();
        let mut snapshot = if cloud_turn {
            self.owned_native_snapshot()?
        } else {
            self.owned_history_for_release()?
        };
        let source = snapshot
            .as_ref()
            .map(|view| view.conversation.runtime_id.clone());
        let shutdown_result = self.shutdown_active();
        self.session.cohub_observation = live::CohubObservation::None;
        if let Some(runtime) = source
            .as_deref()
            .and_then(|id| self.resolve_runtime_address(id).configured_instance().ok())
            .filter(|runtime| self.runtime_availability_for(runtime).execution_enabled)
        {
            if let Some(view) = snapshot.as_mut() {
                if view
                    .model_record_key
                    .as_deref()
                    .is_some_and(|key| self.validate_session_model(runtime, key).is_err())
                {
                    view.model_record_key = None;
                }
                if cloud_turn {
                    view.actions.can_send = view.conversation.parent_conversation_id.is_none();
                } else {
                    view.run_state = RunState::Idle;
                }
                view.actions.can_switch = true;
                view.revision = view.revision.saturating_add(1);
                self.session.model_record_key = view.model_record_key.clone();
            }
            if let Some(snapshot) = snapshot {
                if self
                    .session
                    .history_window
                    .as_ref()
                    .is_some_and(|window| window.source.is_current(self))
                {
                    self.session.set_retained_history(snapshot);
                } else {
                    self.session.set_history(snapshot);
                }
            }
        }
        shutdown_result
    }

    pub(in crate::local) fn prepare_snapshot(
        &mut self,
        snapshot: &Retained<ConversationSnapshot>,
        key: &str,
        start: super::super::model_selection::ConversationStart,
        project: Option<&Retained<velune_agent_runtime::projects::NativeProject>>,
    ) -> Result<(), RuntimeError> {
        use super::super::model_selection::ConversationStart;
        let is_new = matches!(start, ConversationStart::New);
        let previous = self.owned_history_for_release()?;
        let previous_runtime = self.next_turn_runtime_id.clone();
        let runtime_id = snapshot.conversation.runtime_id.clone();
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .configured_instance()?
            .clone();
        self.validate_session_model(&runtime, key)?;
        let cwd = snapshot.conversation.cwd.as_deref().map(PathBuf::from);
        let gateway = self
            .gateways
            .iter()
            .find(|g| g.id == runtime.gateway_id)
            .expect("configured gateway");
        let configured = gateway.members(key).iter().any(|member| {
            gateway
                .providers
                .iter()
                .find(|p| p.models.iter().any(|m| &m.record_key == member))
                .is_some_and(|p| p.authentication.description().configured)
        });
        if !configured {
            return Err(RuntimeError::invalid(
                "此模型的提供商尚未配置认证，请先完成提供商配置",
            ));
        }
        if runtime.type_id == RuntimeKind::Pi {
            runnable_pi_model(gateway, key)?;
        }
        gateway.to_gateway_config()?;
        let result = (|| {
            self.prepare_runtime(&runtime_id, key, cwd.as_deref().filter(|_| is_new))?;
            if runtime.type_id != RuntimeKind::Pi {
                match start {
                    ConversationStart::New => self.native_create(cwd.as_deref(), key, project)?,
                    ConversationStart::Resume => self.native_resume(snapshot, key)?,
                    ConversationStart::ForkConnection => {}
                }
                return Ok(());
            }
            let config = self.session.pi()?.config();
            velune_agent_runtime::version::check_version_at(
                runtime.type_id,
                &config.binary,
                config.node_binary.as_deref(),
                &config.execution,
                config.os_home.as_deref(),
                &config.environment_settings,
            )
            .map_err(|error| RuntimeError::context("运行时版本检查", error))?;
            self.start_pi_for_session(cwd.as_deref(), (!is_new).then_some(snapshot), Some(key))?;
            if self.session.side.is_some() {
                self.session.pi()?.restore_context(snapshot);
            }
            self.sync_projection()?;
            Ok(())
        })();
        if let Err(error) = result {
            let _ = self.shutdown_active();
            self.next_turn_runtime_id = previous_runtime;
            self.session.model_record_key =
                previous.as_ref().and_then(|s| s.model_record_key.clone());
            if let Some(mut view) = previous {
                let failure_id = format!("prepare-failed:{}", view.revision);
                view.messages.push(Message {
                    turn_settings: None,
                    turn_usage: None,
                    branch_point: None,
                    agent_source: None,
                    phase: None,
                    delivery: Default::default(),
                    completed: true,
                    id: failure_id,
                    role: velune_conversation::MessageRole::System,
                    timestamp_unix_ms: None,
                    blocks: vec![MessageBlock::Notice {
                        text: "运行时准备失败；会话内容已保留，可修正配置后重试。".into(),
                    }],
                });
                view.revision = view.revision.saturating_add(1);
                self.session.set_retained_history(view);
            }
            return Err(error);
        }
        Ok(())
    }
}
