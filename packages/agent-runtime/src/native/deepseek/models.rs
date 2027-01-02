use super::*;

impl NativeSession {
    pub fn dsh_current_model(&self) -> Option<(String, String)> {
        if self.config.kind != NativeKind::DeepSeek {
            return None;
        }
        let current = self
            .available_models
            .iter()
            .find(|option| option["id"] == "model")?["currentValue"]
            .as_str()?;
        let [provider, model] = serde_json::from_str::<[String; 2]>(current).ok()?;
        (!provider.is_empty() && !model.is_empty() && provider != "velune-gateway")
            .then_some((provider, model))
    }

    pub(in crate::native) fn dsh_live_model(
        &self,
        settings: &SendSettings<'_>,
    ) -> std::result::Result<LiveChanges, ()> {
        let current = self.dsh_current_model();
        let default_selection = current
            .as_ref()
            .map(|(provider, model)| ModelSelection::Native {
                provider_id: Some(provider.clone()),
                model_id: model.clone(),
            });
        let desired = settings.selection.or(default_selection.as_ref());
        let auto_compaction = settings.auto_compaction(desired);
        let changes_model =
            settings.selection.is_some() && settings.selection != default_selection.as_ref();
        if auto_compaction != self.config.auto_compaction.as_ref()
            || changes_model && auto_compaction.is_some()
        {
            return Err(());
        }
        match desired {
            Some(ModelSelection::Native {
                provider_id: Some(provider_id),
                model_id,
            }) if changes_model => Ok(LiveChanges::DeepSeekModel {
                provider_id: provider_id.clone(),
                model_id: model_id.clone(),
            }),
            _ => Ok(LiveChanges::None),
        }
    }

    pub(super) fn dsh_apply_model(&mut self, result: &Value) -> Result<()> {
        self.data.replace(DataOwner::Catalog);
        self.available_models = result["configOptions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if self.config.gateway.is_none()
            && self.native_selection.is_none()
            && let Some((provider, model)) = self.dsh_current_model()
        {
            let selection_retention = self
                .data
                .try_clone(|owner| matches!(owner, DataOwner::Catalog))?;
            self.data.insert(DataOwner::Selection, selection_retention);
            self.native_selection = Some(RuntimeModel {
                provider_id: Some(provider),
                id: model.clone(),
                name: model,
            });
        }
        let (provider, alias) = if let Some(gateway) = &self.config.gateway {
            ("velune-gateway".to_owned(), gateway.model_alias.clone())
        } else if let Some(model) = &self.native_selection {
            (
                model.provider_id.clone().expect("DeepSeek model provider"),
                model.id.clone(),
            )
        } else {
            return Ok(());
        };
        self.dsh_set_model(&provider, &alias)
    }

    pub(super) fn dsh_model_setting(
        &self,
        provider: String,
        alias: String,
    ) -> Result<Option<rpc::dependencies::Setting<Self>>> {
        let option = self
            .available_models
            .iter()
            .find(|option| option["id"] == "model")
            .ok_or_else(|| Error::new("DeepSeek 未提供模型选择能力"))?;
        let values = option["options"]
            .as_array()
            .ok_or_else(|| Error::new("DeepSeek 模型目录无效"))?;
        let advertised = values
            .iter()
            .flat_map(|group| group["options"].as_array().into_iter().flatten())
            .filter_map(|value| value["value"].as_str())
            .find(|value| {
                serde_json::from_str::<Vec<String>>(value)
                    .is_ok_and(|pair| pair.len() == 2 && pair[0] == provider && pair[1] == alias)
            })
            .ok_or_else(|| Error::new(format!("DeepSeek 未公布所选模型（{provider}/{alias}）")))?;
        if option["currentValue"].as_str() == Some(advertised) {
            return Ok(None);
        }
        let advertised = advertised.to_owned();
        Ok(Some(rpc::dependencies::Setting::config(
            json!({"sessionId":self.native_id,"configId":"model","value":advertised}),
            move |session: &mut Self, response| {
                let rejected = response
                    .as_ref()
                    .is_ok_and(|record| record.get("error").is_some());
                let response = response
                    .and_then(|record| {
                        session
                            .rpc
                            .response_result(record, |_| Some("setting_rejected"))
                    })
                    .and_then(|response| {
                        response.try_map(|mut value| {
                            value["configOptions"]
                                .as_array_mut()
                                .map(std::mem::take)
                                .ok_or_else(|| Error::new("DeepSeek 未返回会话配置"))
                        })
                    });
                if response.is_err() && !rejected {
                    session.dsh_forget_current_model();
                }
                let (models, retention) = response?.into_parts();
                session.available_models = models;
                session.data.insert(DataOwner::Catalog, retention);
                if session
                    .available_models
                    .iter()
                    .find(|option| option["id"] == "model")
                    .and_then(|option| option["currentValue"].as_str())
                    != Some(advertised.as_str())
                {
                    return Err(Error::new("DeepSeek 未确认所选模型"));
                }
                let retention = session
                    .data
                    .try_clone(|owner| matches!(owner, DataOwner::Catalog))?;
                session.data.insert(DataOwner::Selection, retention);
                if session.config.gateway.is_none() {
                    session.native_selection = Some(RuntimeModel {
                        provider_id: Some(provider),
                        name: alias.clone(),
                        id: alias,
                    });
                }
                Ok(())
            },
        )))
    }

    fn dsh_forget_current_model(&mut self) {
        if let Some(option) = self
            .available_models
            .iter_mut()
            .find(|option| option["id"] == "model")
        {
            option["currentValue"] = Value::Null;
        }
    }

    pub(in crate::native) fn dsh_models(&mut self) -> Result<Retained<Vec<ModelOption>>> {
        if self.native_id.is_none() {
            let (models, retention) = self.dsh_discover_models()?.into_parts();
            self.available_models = models;
            self.data.insert(DataOwner::Catalog, retention);
        }
        let retention = self
            .data
            .try_clone(|owner| matches!(owner, DataOwner::Catalog))?;
        let models = self
            .available_models
            .iter()
            .find(|option| option["id"] == "model")
            .and_then(|option| option["options"].as_array());
        let mut result = Vec::new();
        for value in models
            .into_iter()
            .flatten()
            .flat_map(|group| group["options"].as_array().into_iter().flatten())
        {
            let Some(value_id) = value["value"].as_str() else {
                continue;
            };
            let Ok(pair) = serde_json::from_str::<Vec<String>>(value_id) else {
                continue;
            };
            if pair.len() == 2 && pair[0] != "velune-gateway" {
                result.push(ModelOption {
                    model: RuntimeModel {
                        provider_id: Some(pair[0].clone()),
                        id: pair[1].clone(),
                        name: value["name"].as_str().unwrap_or(&pair[1]).into(),
                    },
                    reasoning_efforts: Some(Vec::new()),
                    is_default: false,
                });
            }
        }
        Ok(Retained::from_parts(result, retention))
    }

    fn dsh_discover_models(&self) -> Result<Retained<Vec<Value>>> {
        let directory = self.config.execution.join_path(
            &self.config.projection_directory,
            Path::new(&format!("dsh-catalog-{}", self.epoch)),
        );
        self.config.execution.create_dir_all(&directory)?;
        let outcome = (|| {
            let patch = self
                .config
                .execution
                .join_path(&directory, Path::new("catalog.patch.json"));
            self.config.execution.write_file_atomic(
                &patch,
                &serde_json::to_vec(&json!([
                    {"id":"session-persistence-jsonl","config":{"root":self.config.execution.join_path(&directory, Path::new("sessions"))}},
                    {"id":"storage-json","config":{"root":self.config.execution.join_path(&directory, Path::new("storages"))}},
                    {"id":"session-query-sqlite","config":{"path":":memory:","openAt":"never"}}
                ]))
                .map_err(|error| Error::new(error.to_string()))?,
            )?;
            let mut config = self.config.clone();
            config.gateway = None;
            let (mut command, _) = Self::dsh_command(&config)?;
            command
                .arg("--patch")
                .arg(&patch)
                .env("DSH_HOME", &config.agent_dir)
                .env_remove("VELUNE_GATEWAY_TOKEN");
            let mut rpc = rpc::RpcClient::spawn_with_settings(
                command,
                &config.execution,
                config.os_home.as_deref(),
                &config.environment_settings,
            )?;
            let result = (|| {
                initialize(&mut rpc, false)?;
                let response = rpc.request(
                    "session/new",
                    &json!({"cwd":self.default_cwd,"mcpServers":[]}),
                )?;
                let id = response["sessionId"]
                    .as_str()
                    .ok_or_else(|| Error::new("DeepSeek 模型目录未返回临时会话身份"))?;
                rpc.request("session/close", &json!({"sessionId":id}))?;
                response.try_map(|mut value| {
                    value["configOptions"]
                        .take()
                        .as_array_mut()
                        .map(std::mem::take)
                        .ok_or_else(|| Error::new("DeepSeek 模型目录格式无效"))
                })
            })();
            rpc.finish();
            result
        })();
        let cleanup = self.config.execution.remove_dir_all(&directory);
        match (outcome, cleanup) {
            (Ok(models), Ok(())) => Ok(models),
            (Err(error), Ok(())) => Err(error),
            (Ok(_), Err(error)) => Err(error.into()),
            (Err(error), Err(cleanup)) => Err(Error::new(format!(
                "{error}；DeepSeek 临时模型目录清理失败：{cleanup}"
            ))),
        }
    }

    pub(in crate::native) fn dsh_receive_record(&mut self, record: Retained<Value>) -> Result<()> {
        self.receive_native_record(record, Self::dsh_handle_record)
    }
}
