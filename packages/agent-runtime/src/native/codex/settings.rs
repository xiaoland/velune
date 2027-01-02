use super::*;

// Codex merges per-session overrides into the native configuration. A same-name
// HTTP override would leave the stdio command in place and invalidate the config.
fn bundled_local_mcp(server: &Value) -> bool {
    let Some(command) = server["command"].as_str() else {
        return false;
    };
    let Some(args) = server["args"].as_array() else {
        return false;
    };
    Path::new(command).ends_with("Contents/Helpers/velune")
        && (matches!(args.as_slice(), [mcp] if mcp == "mcp")
            || matches!(args.as_slice(), [mcp, flag, path] if mcp == "mcp" && flag == "--socket" && path.is_string()))
}

impl NativeSession {
    pub(in crate::native) fn codex_capture_provider(&mut self, cwd: Option<&Path>) -> Result<()> {
        let source = self
            .rpc
            .request("config/read", &json!({"includeLayers":false,"cwd":cwd}))?;
        for server in &self.config.mcp_servers {
            if source["config"]["mcp_servers"].get(&server.name).is_some() {
                tracing::warn!(server = %server.name, "Codex already has an MCP service of this name; running without Velune's");
                self.shadowed_mcp_servers.insert(server.name.clone());
            }
        }
        self.codex.disable_local_mcp = self.config.mcp_servers.iter().any(|s| s.name == "velune")
            && !self.shadowed_mcp_servers.contains("velune")
            && bundled_local_mcp(&source["config"]["mcp_servers"][crate::mcp::LOCAL_SERVER_NAME]);
        let (source, retention) = source.into_parts();
        let (selection, retention) = retention.split();
        if self.native_selection.is_none() {
            self.data.insert(DataOwner::Selection, selection);
        }
        let (instructions, provider) = retention.split();
        self.data.insert(DataOwner::Instructions, instructions);
        self.data.insert(DataOwner::Provider, provider);
        self.codex.developer_instructions = source["config"]["developer_instructions"]
            .as_str()
            .map(str::to_owned);
        self.codex.title.mcp_servers = source["config"]["mcp_servers"]
            .as_object()
            .into_iter()
            .flat_map(|servers| servers.keys().cloned())
            .chain(
                self.config
                    .mcp_servers
                    .iter()
                    .map(|server| server.name.clone()),
            )
            .collect();
        self.native_provider = Some(
            source["config"]["model_provider"]
                .as_str()
                .unwrap_or("openai")
                .into(),
        );
        self.codex.profile_model = source["config"]["model"].as_str().map(str::to_owned);
        if self.native_selection.is_none()
            && let Some(model) = &self.codex.profile_model
        {
            self.native_selection = Some(RuntimeModel {
                provider_id: self.native_provider.clone(),
                id: model.clone(),
                name: model.clone(),
            });
        }
        Ok(())
    }

    pub(in crate::native) fn codex_live_model(
        &self,
        settings: &SendSettings<'_>,
    ) -> std::result::Result<Option<String>, ()> {
        let active_provider = self
            .native_selection
            .as_ref()
            .and_then(|model| model.provider_id.as_ref())
            .or(self.native_provider.as_ref());
        let (provider, model) = match settings.selection {
            Some(ModelSelection::Native {
                provider_id,
                model_id,
            }) => (provider_id.as_ref(), Some(model_id)),
            _ => (
                self.native_provider.as_ref(),
                self.codex.profile_model.as_ref().or_else(|| {
                    self.native_selection
                        .as_ref()
                        .filter(|_| {
                            settings.previous_selection == PreviousSelection::RuntimeDefault
                        })
                        .map(|model| &model.id)
                }),
            ),
        };
        if provider.or(active_provider) != active_provider
            || (model.is_none()
                && settings.selection_changed()
                && matches!(settings.previous_selection, PreviousSelection::Selected(_)))
        {
            return Err(());
        }
        let default_selection = (settings.selection.is_none())
            .then(|| {
                model.map(|model_id| ModelSelection::Native {
                    provider_id: provider.cloned(),
                    model_id: model_id.clone(),
                })
            })
            .flatten();
        let desired = settings.auto_compaction(settings.selection.or(default_selection.as_ref()));
        let applied = self
            .config
            .auto_compaction
            .as_ref()
            .or_else(|| self.codex_default_auto_compaction());
        if desired != applied {
            return Err(());
        }
        // Observing the native default supplies capability context, not a user
        // override. An explicit transition away from a selected model still
        // requires the native profile model to restore the runtime default.
        Ok(model
            .filter(|_| {
                settings.selection.is_some()
                    || self.codex.model_origin == ModelOrigin::Restored
                    || matches!(settings.previous_selection, PreviousSelection::Selected(_))
            })
            .cloned())
    }

    fn codex_role_path(config: &NativeConfig, name: &str) -> PathBuf {
        config.execution.join_path(
            &config.projection_directory,
            Path::new(&format!("agents/{name}.toml")),
        )
    }

    pub(in crate::native) fn codex_write_roles(config: &NativeConfig) -> Result<()> {
        for agent in &config.session_agents {
            crate::management::validate_name(&agent.name)
                .map_err(|error| Error::new(error.to_string()))?;
            let path = Self::codex_role_path(config, &agent.name);
            if let Some(parent) = path.parent() {
                config.execution.create_dir_all(parent)?;
            }
            let effort = agent
                .effort
                .as_deref()
                .filter(|level| crate::management::CODEX_EFFORTS.contains(level));
            config.execution.write_file_atomic(
                &path,
                &crate::management::codex_agent(
                    &agent.name,
                    &agent.description,
                    &agent.instructions,
                    &agent.model,
                    effort,
                ),
            )?;
        }
        Ok(())
    }

    pub(in crate::native) fn codex_options(&self, cwd: Option<&Path>) -> Value {
        let mut options = json!({"approvalPolicy":"on-request","sandbox":"workspace-write"});
        if let Some(gateway) = &self.config.gateway {
            options["model"] = json!(gateway.model_alias);
            options["modelProvider"] = json!("velune");
            options["config"] = json!({
                "model_provider":"velune",
                "model_providers":{"velune":{"name":"Velune LLM Gateway","base_url":self.tunnel.as_ref().map(|t| t.endpoint()).unwrap_or(&gateway.endpoint),"env_key":"VELUNE_GATEWAY_TOKEN","wire_api":"responses","requires_openai_auth":false}},
                "features":{"responses_websockets":false,"responses_websockets_v2":false}
            });
            if !self.config.session_agents.is_empty() {
                options["config"]["agents"] = Value::Object(
                    self.config
                        .session_agents
                        .iter()
                        .map(|agent| {
                            (
                                agent.name.clone(),
                                json!({
                                    "description": agent.description,
                                    "config_file": Self::codex_role_path(&self.config, &agent.name),
                                }),
                            )
                        })
                        .collect(),
                );
            }
        } else {
            let provider = self
                .native_selection
                .as_ref()
                .and_then(|m| m.provider_id.as_ref())
                .or(self.native_provider.as_ref());
            options["modelProvider"] = json!(provider);
            options["config"] = json!({"model_provider":provider});
            if let Some(model) = &self.native_selection
                && self.codex.model_origin == ModelOrigin::Selected
            {
                options["model"] = json!(model.id);
            }
        }
        let auto_compaction = self
            .config
            .auto_compaction
            .as_ref()
            .or_else(|| self.codex_default_auto_compaction());
        if let Some(AutoCompactionSetting::Codex { token_limit }) = auto_compaction {
            options["config"]["model_auto_compact_token_limit"] = json!(token_limit);
        }
        if let Some(cwd) = cwd {
            options["cwd"] = json!(cwd);
        }
        if !self.config.mcp_servers.is_empty() {
            options["config"]["mcp_servers"] = Value::Object(
                self.config
                    .mcp_servers
                    .iter()
                    .enumerate()
                    .filter(|(_, server)| !self.shadowed_mcp_servers.contains(&server.name))
                    .map(|(index, server)| {
                        (
                            server.name.clone(),
                            json!({"url":server.endpoint,"bearer_token_env_var":crate::mcp::token_environment(index)}),
                        )
                    })
                    .collect(),
            );
        }
        if self.codex.disable_local_mcp {
            options["config"]["mcp_servers"][crate::mcp::LOCAL_SERVER_NAME] =
                json!({"enabled":false});
        }
        if let Some(context) = &self.codex.side_context {
            options["developerInstructions"] =
                json!(match self.codex.developer_instructions.as_deref() {
                    Some(existing) if !existing.trim().is_empty() =>
                        format!("{existing}\n\n{context}"),
                    _ => context.clone(),
                });
        }
        options
    }

    fn codex_default_auto_compaction(&self) -> Option<&AutoCompactionSetting> {
        if self.config.gateway.is_some() {
            return None;
        }
        let model = self.native_selection.as_ref()?;
        self.codex
            .default_model_auto_compactions
            .iter()
            .find(|entry| {
                matches!(&entry.model, ModelSelection::Native { provider_id, model_id }
                    if provider_id == &model.provider_id && model_id == &model.id)
            })
            .map(|entry| &entry.setting)
    }
}

pub fn resume_provider_matches(
    config: &crate::history::HistoryConfig,
    id: &str,
    selection: Option<&ModelSelection>,
    cwd: Option<&str>,
) -> Result<bool> {
    resume_provider_comparison(config, id, selection, cwd, Some("openai"))?
        .ok_or_else(|| Error::new("Codex 会话缺少提供商身份"))
}

/// Editing may retain the native resume defaults when a provider is unobserved.
pub fn observed_resume_provider_matches(
    config: &crate::history::HistoryConfig,
    id: &str,
    selection: Option<&ModelSelection>,
    cwd: Option<&str>,
) -> Result<Option<bool>> {
    resume_provider_comparison(config, id, selection, cwd, None)
}

fn resume_provider_comparison(
    config: &crate::history::HistoryConfig,
    id: &str,
    selection: Option<&ModelSelection>,
    cwd: Option<&str>,
    default_provider: Option<&str>,
) -> Result<Option<bool>> {
    let mut rpc = history_client_at(config)?;
    let metadata = rpc.request("thread/read", &json!({"threadId":id,"includeTurns":false}))?;
    let Some(saved) = metadata["thread"]["modelProvider"].as_str() else {
        return Ok(None);
    };
    let selected = match selection {
        Some(ModelSelection::Managed { .. }) => Some("velune".to_owned()),
        Some(ModelSelection::Native {
            provider_id: Some(provider),
            ..
        }) => Some(provider.clone()),
        _ => {
            let config = rpc.request("config/read", &json!({"includeLayers":false,"cwd":cwd}))?;
            config["config"]["model_provider"]
                .as_str()
                .or(default_provider)
                .map(str::to_owned)
        }
    };
    Ok(selected.map(|selected| saved == selected))
}
