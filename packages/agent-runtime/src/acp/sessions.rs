use super::*;

impl Client {
    pub fn create(
        &mut self,
        cwd: &Path,
        runtime_id: &str,
    ) -> Result<crate::creation::Retained<ConversationSnapshot>> {
        self.new_session(cwd, runtime_id, self.extensions.new_session_meta.clone())
    }

    pub fn permission_mode(&self) -> Option<&str> {
        match &self.config.adapter.permission(&self.options)?.value {
            ConfigValue::Select(mode) => Some(mode),
            _ => None,
        }
    }

    /// Record what the peer confirmed after all dependent settings were applied.
    pub(super) fn confirmed_turn_settings(&self) -> Option<crate::conversation::TurnSettings> {
        let model = self.current_model_id().map(str::to_owned);
        let effort = self
            .config
            .adapter
            .effort(&self.options)
            .and_then(|option| match &option.value {
                ConfigValue::Select(level) => Some(level.clone()),
                _ => None,
            });
        let permission_mode = self.permission_mode().map(str::to_owned);
        if model.is_none() && effort.is_none() && permission_mode.is_none() {
            return None;
        }
        Some(crate::conversation::TurnSettings {
            runtime_id: self
                .snapshot
                .as_ref()
                .map(|view| view.context_runtime_id.clone()),
            model_provider: None,
            model_selection: model.clone().map(|model_id| ModelSelection::Native {
                model_id,
                provider_id: None,
            }),
            model,
            effort,
            permission_mode,
        })
    }

    /// Inspect options without asking a peer to persist an empty conversation.
    pub fn probe_models(
        &mut self,
        cwd: &Path,
        runtime_id: &str,
    ) -> Result<Vec<crate::native::ModelOption>> {
        self.new_session(cwd, runtime_id, None)?;
        self.models()
    }

    fn new_session(
        &mut self,
        cwd: &Path,
        runtime_id: &str,
        meta: Option<Value>,
    ) -> Result<crate::creation::Retained<ConversationSnapshot>> {
        self.prepare_session(cwd, true)?;
        self.establishing = true;
        let mut params = json!({"cwd":cwd,"mcpServers":self.mcp_servers});
        if let Some(meta) = meta {
            params["_meta"] = meta;
        }
        let result = self.request::<wire::NewSessionResponse>("session/new", &params);
        self.establishing = false;
        let outcome = result.and_then(|response| {
            let (response, ownership) = response.into_parts();
            self._session_data = Some(crate::creation::Retained::from_parts((), ownership));
            let id = response.session_id.to_string();
            if id.is_empty() {
                return Err(Error::new("ACP 会话身份为空"));
            }
            let created_at = meta_created_unix_ms(response.meta.as_ref())
                .unwrap_or_else(crate::creation::unix_ms_now);
            self.replace_snapshot(&id, cwd, runtime_id);
            if let Some(snapshot) = &mut self.snapshot {
                snapshot.conversation.created_at_unix_ms = Some(created_at);
            }
            self.options = config::project(response.config_options.unwrap_or_default())?;
            self.options_observed_at_ms = Some(crate::creation::unix_ms_now());
            self.config_unconfirmed = false;
            for record in self.initial_updates.drain() {
                let ownership = self
                    ._initial_update_data
                    .pop_front()
                    .expect("each initial ACP update retains its data charge");
                self.handle(crate::creation::Retained::from_parts(record, ownership))?;
            }
            self.owned_snapshot()
        });
        if outcome.is_err() {
            self.discard_unconfirmed_session();
        }
        outcome
    }

    pub fn load(
        &mut self,
        native_id: &str,
        cwd: &Path,
        runtime_id: &str,
    ) -> Result<crate::creation::Retained<ConversationSnapshot>> {
        if !self.capabilities.load_session {
            return Err(unsupported("session/load"));
        }
        if native_id.is_empty() {
            return Err(Error::new("ACP 会话身份为空"));
        }
        self.prepare_session(cwd, false)?;
        self.replace_snapshot(native_id, cwd, runtime_id);
        self.replaying_history = true;
        let response = self.request::<wire::LoadSessionResponse>(
            "session/load",
            &json!({"sessionId":native_id,"cwd":cwd,"mcpServers":self.mcp_servers}),
        );
        self.replaying_history = false;
        let outcome = response.and_then(|response| {
            let (response, ownership) = response.into_parts();
            self._session_data = Some(crate::creation::Retained::from_parts((), ownership));
            if let Some(created_at) = meta_created_unix_ms(response.meta.as_ref())
                && let Some(snapshot) = &mut self.snapshot
            {
                snapshot.conversation.created_at_unix_ms = Some(created_at);
            }
            self.options = config::project(response.config_options.unwrap_or_default())?;
            self.options_observed_at_ms = Some(crate::creation::unix_ms_now());
            self.config_unconfirmed = false;
            self.complete_messages();
            self.owned_snapshot()
        });
        if outcome.is_err() {
            self.discard_unconfirmed_session();
        }
        outcome
    }

    pub fn resume(
        &mut self,
        native_id: &str,
        cwd: &Path,
        runtime_id: &str,
        last_message_position: u64,
    ) -> Result<crate::creation::Retained<ConversationSnapshot>> {
        if !self.capabilities.resume_session {
            return Err(unsupported("session/resume"));
        }
        if native_id.is_empty() {
            return Err(Error::new("ACP 会话身份为空"));
        }
        self.prepare_session(cwd, false)?;
        self.replace_snapshot(native_id, cwd, runtime_id);
        self.message_sequence = last_message_position;
        self.replaying_history = true;
        let response = self.request::<wire::ResumeSessionResponse>(
            "session/resume",
            &json!({"sessionId":native_id,"cwd":cwd,"mcpServers":self.mcp_servers}),
        );
        self.replaying_history = false;
        let outcome = response.and_then(|response| {
            let (response, ownership) = response.into_parts();
            self._session_data = Some(crate::creation::Retained::from_parts((), ownership));
            if let Some(created_at) = meta_created_unix_ms(response.meta.as_ref())
                && let Some(snapshot) = &mut self.snapshot
            {
                snapshot.conversation.created_at_unix_ms = Some(created_at);
            }
            self.options = config::project(response.config_options.unwrap_or_default())?;
            self.options_observed_at_ms = Some(crate::creation::unix_ms_now());
            self.config_unconfirmed = false;
            self.owned_snapshot()
        });
        if outcome.is_err() {
            self.discard_unconfirmed_session();
        }
        outcome
    }

    pub fn close_session(&mut self) -> Result<()> {
        self.ensure_idle()?;
        if !self.capabilities.close_session {
            return Err(unsupported("session/close"));
        }
        self.restore_auto_compaction_on_close()?;
        let id = self.session_id()?.to_owned();
        self.request::<wire::CloseSessionResponse>("session/close", &json!({"sessionId":id}))?;
        self.clear_session();
        Ok(())
    }

    pub fn list_sessions(
        &mut self,
        cwd: Option<&Path>,
        runtime_id: &str,
    ) -> Result<crate::creation::Retained<Vec<ConversationSummary>>> {
        self.list_sessions_with_pins(cwd, runtime_id)
            .map(|(rows, _)| rows)
    }

    pub fn list_sessions_with_pins(
        &mut self,
        cwd: Option<&Path>,
        runtime_id: &str,
    ) -> Result<(
        crate::creation::Retained<Vec<ConversationSummary>>,
        std::collections::BTreeSet<String>,
    )> {
        let mut pins = std::collections::BTreeSet::new();
        self.ensure_idle()?;
        if !self.capabilities.list_sessions {
            return Err(unsupported("session/list"));
        }
        if cwd.is_some_and(|cwd| self.config.execution.validate_path(cwd).is_err()) {
            return Err(Error::new("ACP 会话筛选目录必须为绝对路径"));
        }
        let mut cursor = None::<String>;
        let mut cursors = std::collections::BTreeSet::new();
        let mut ids = std::collections::BTreeSet::new();
        let mut result: Option<crate::creation::Retained<Vec<ConversationSummary>>> = None;
        loop {
            let mut params = json!({});
            if let Some(cwd) = cwd {
                params["cwd"] = json!(cwd);
            }
            if let Some(cursor) = &cursor {
                params["cursor"] = json!(cursor);
            }
            let response: crate::creation::Retained<wire::ListSessionsResponse> =
                self.request("session/list", &params)?;
            let page = response.try_map(|response| {
                let mut page = Vec::new();
                for value in response.sessions {
                    let id = value.session_id.to_string();
                    if id.is_empty() || self.config.execution.validate_path(&value.cwd).is_err() {
                        return Err(Error::new("ACP 返回的会话身份或目录无效"));
                    }
                    let cwd = value.cwd.to_string_lossy().into_owned();
                    if !ids.insert(id.clone()) {
                        return Err(Error::new("ACP 会话目录返回重复身份"));
                    }
                    if self.config.adapter == crate::acp_adapter::Adapter::Devin
                        && value
                            .meta
                            .as_ref()
                            .and_then(|meta| meta.get("cognition.ai/isPinned"))
                            == Some(&Value::Bool(true))
                    {
                        pins.insert(format!("{runtime_id}:{id}"));
                    }
                    let created_at = meta_created_unix_ms(value.meta.as_ref());
                    page.push(ConversationSummary {
                        initiator: None,
                        native_read_state: None,
                        id: format!("{runtime_id}:{id}"),
                        runtime_id: runtime_id.into(),
                        cwd: Some(cwd),
                        title: conversation_title(value.title.as_deref(), None),
                        created_at_unix_ms: created_at,
                        updated_at_unix_ms: value.updated_at.as_deref().and_then(timestamp),
                        native_activity: None,
                        content_version: None,
                        can_rename: false,
                        can_delete: self.capabilities.delete_session,
                        parent_conversation_id: None,
                        fork_parent_id: None,
                    });
                }
                Ok((page, response.next_cursor))
            })?;
            let (page, next) = page.split_map(|value| value);
            result = Some(match result.take() {
                Some(previous) => previous.zip(page).map(|(mut all, page)| {
                    all.extend(page);
                    all
                }),
                None => page,
            });
            let Some(next) = next.as_ref().clone() else {
                break;
            };
            if !cursors.insert(next.clone()) {
                return Err(Error::new("ACP 会话目录分页游标重复"));
            }
            cursor = Some(next);
        }
        Ok((
            result.expect("session list always receives a first page"),
            pins,
        ))
    }

    pub fn delete_session(&mut self, native_id: &str) -> Result<()> {
        self.ensure_idle()?;
        if !self.capabilities.delete_session {
            return Err(unsupported("session/delete"));
        }
        if native_id.is_empty() {
            return Err(Error::new("ACP 会话身份为空"));
        }
        self.request::<wire::DeleteSessionResponse>(
            "session/delete",
            &json!({"sessionId":native_id}),
        )?;
        if self.native_id.as_deref() == Some(native_id) {
            self.clear_session();
        }
        Ok(())
    }

    pub fn model_options_observed_at_ms(&self) -> Option<i64> {
        self.options_observed_at_ms
    }

    pub fn models(&self) -> Result<Vec<crate::native::ModelOption>> {
        let effort = self.config.adapter.effort(&self.options);
        let current = self.current_model_id();
        Ok(self
            .options
            .iter()
            .find(|option| option.category.as_deref() == Some("model"))
            .into_iter()
            .flat_map(|option| &option.choices)
            .map(|choice| crate::native::ModelOption {
                model: crate::native::RuntimeModel {
                    provider_id: None,
                    id: choice.value.clone(),
                    name: choice.name.clone(),
                },
                reasoning_efforts: effort
                    .filter(|_| current == Some(choice.value.as_str()))
                    .map(|option| {
                        option
                            .choices
                            .iter()
                            .map(|level| level.value.clone())
                            .collect()
                    }),
                is_default: false,
            })
            .collect())
    }

    pub fn set_conversation(
        &mut self,
        conversation: crate::creation::Retained<ConversationSummary>,
    ) {
        let (mut conversation, data) = conversation.into_parts();
        if let Some(snapshot) = &mut self.snapshot {
            conversation.created_at_unix_ms = conversation
                .created_at_unix_ms
                .or(snapshot.conversation.created_at_unix_ms);
            snapshot.conversation = conversation;
            self._conversation_data = Some(data);
        }
    }

    pub fn preserve_conversation_created(&mut self, created_at_unix_ms: Option<i64>) {
        if let Some(created_at_unix_ms) = created_at_unix_ms
            && let Some(snapshot) = &mut self.snapshot
            && snapshot.conversation.created_at_unix_ms.is_none()
        {
            snapshot.conversation.created_at_unix_ms = Some(created_at_unix_ms);
        }
    }

    pub fn shutdown(&mut self) -> Result<()> {
        Dependencies::abort(self, Error::new("ACP 连接已关闭"));
        let outcome = if !self.connection_closed() && !self.turn_running() {
            self.restore_auto_compaction_on_close().and_then(|()| {
                if let Some(id) = self
                    .native_id
                    .clone()
                    .filter(|_| self.capabilities.close_session)
                {
                    self.request::<wire::CloseSessionResponse>(
                        "session/close",
                        &json!({"sessionId":id}),
                    )
                    .map(|_| ())
                } else {
                    Ok(())
                }
            })
        } else {
            Ok(())
        };
        if outcome.is_ok() && !self.connection_closed() && !self.turn_running() {
            self.rpc.finish();
        } else {
            self.rpc.shutdown();
        }
        self.end_connection(if outcome.is_ok() {
            RunState::Idle
        } else {
            RunState::Failed
        });
        outcome
    }

    pub(super) fn ensure_idle(&self) -> Result<()> {
        if self.connection_closed() {
            return Err(Error::new("ACP 连接已关闭，请重新连接"));
        }
        if self.dependencies.is_some() {
            return Err(Error::with_code(
                "ACP 正在确认会话设置",
                "operation_pending",
            ));
        }
        if self.turn_running() {
            return Err(Error::new("ACP 会话仍在执行"));
        }
        Ok(())
    }

    pub(super) fn session_id(&self) -> Result<&str> {
        self.native_id
            .as_deref()
            .ok_or_else(|| Error::new("尚未创建或加载 ACP 会话"))
    }

    fn prepare_session(&mut self, cwd: &Path, require_existing_cwd: bool) -> Result<()> {
        self.ensure_idle()?;
        self.config.execution.validate_path(cwd)?;
        if require_existing_cwd && !self.config.execution.is_directory(cwd)? {
            return Err(Error::new("ACP 工作目录必须是目标机器上的已有目录"));
        }
        if self.native_id.is_some() {
            if !self.capabilities.close_session {
                return Err(Error::new(
                    "此 ACP Agent 不支持关闭会话，请为新会话创建连接",
                ));
            }
            return self.close_session();
        }
        self.clear_session();
        Ok(())
    }

    fn clear_session(&mut self) {
        self.native_id = None;
        self.snapshot = None;
        self.options.clear();
        self.options_observed_at_ms = None;
        self.auto_compaction = None;
        self.stream = None;
        self.initial_updates.drain();
        self.permissions.clear();
        self.elicitations.clear();
        self.pending_user_echo = None;
        self.prompt_confirmation = None;
        self._conversation_data = None;
        self._session_data = None;
        self._options_data = None;
        self._snapshot_data.clear();
        self._interaction_data.clear();
        self._initial_update_data.clear();
    }

    fn discard_unconfirmed_session(&mut self) {
        self.clear_session();
        self.fail();
    }
}

impl Client {
    /// Session-scoped definitions are separate from the host's authenticated loopback server.
    pub fn add_session_servers(&mut self, servers: Vec<Value>) -> Result<()> {
        for server in &servers {
            if server["type"] == "http" && !self.capabilities.mcp_http {
                return Err(Error::new("此 ACP 代理没有声明 HTTP MCP 支持"));
            }
            if server["name"] == crate::mcp::LOCAL_SERVER_NAME
                || self
                    .mcp_servers
                    .iter()
                    .any(|old| old["name"] == server["name"])
            {
                return Err(Error::new("会话 MCP 与内置服务重名"));
            }
        }
        self.mcp_servers.extend(servers);
        Ok(())
    }
}
