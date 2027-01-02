use super::*;

impl Client {
    pub(crate) fn plan_send(&self, settings: &SendSettings<'_>) -> SendPlan {
        if self.connection_closed() {
            return SendPlan::Launch;
        }
        if self.dependencies.is_some() {
            return SendPlan::Hold {
                reason: SendHold::PendingWrite,
            };
        }
        if self.turn_running() {
            return SendPlan::Hold {
                reason: SendHold::Foreground,
            };
        }
        if crate::LiveConversation::has_pending_requests(self) {
            return SendPlan::Hold {
                reason: SendHold::Interaction,
            };
        }
        if settings.preparation_changed {
            return SendPlan::Relaunch {
                cause: RelaunchCause::PreparationChanged,
            };
        }
        let model = match settings.selection {
            Some(ModelSelection::Native { model_id, .. }) => Some(model_id.clone()),
            _ => None,
        };
        let current = self
            .current_model_id()
            .map(|model_id| ModelSelection::Native {
                model_id: model_id.to_owned(),
                provider_id: None,
            });
        SendPlan::Write {
            live_changes: LiveChanges::Acp {
                model,
                auto_compaction: settings
                    .auto_compaction(settings.selection.or(current.as_ref()))
                    .cloned(),
            },
        }
    }

    pub fn select_model(&mut self, value: &str) -> Result<()> {
        self.ensure_idle()?;
        let Some(id) = self.model_change(value)? else {
            return Ok(());
        };
        self.set_config_option(&id, ConfigValue::Select(value.into()))
    }

    pub(super) fn model_change(&self, value: &str) -> Result<Option<String>> {
        if !self.config_unconfirmed && self.current_model_id() == Some(value) {
            return Ok(None);
        }
        self.options
            .iter()
            .find(|option| option.category.as_deref() == Some("model"))
            .map(|option| Some(option.id.clone()))
            .ok_or_else(|| unsupported("模型选择"))
    }

    pub fn set_config_option(&mut self, config_id: &str, value: ConfigValue) -> Result<()> {
        self.ensure_idle()?;
        Dependencies::wait(
            self,
            |chain| Self::write_config(chain, config_id.to_owned(), value),
            Self::handle,
        )
    }

    pub fn begin_config_option(
        &mut self,
        config_id: String,
        value: ConfigValue,
    ) -> Result<std::sync::mpsc::Receiver<Result<Vec<ConfigOption>>>> {
        self.ensure_idle()?;
        let (send, receive) = std::sync::mpsc::channel();
        let mut chain = Dependencies::new(move |client: &mut Self, result| {
            let _ = send.send(result.map(|()| client.options.clone()));
            Ok(())
        });
        Self::write_config(&mut chain, config_id, value);
        chain.start(self)?;
        Ok(receive)
    }

    pub(super) fn write_config(
        chain: &mut Dependencies<Self>,
        config_id: String,
        value: ConfigValue,
    ) {
        let (id, desired) = (config_id.clone(), value.clone());
        chain.then(move |client| {
            let switches_model = client
                .options
                .iter()
                .find(|option| option.category.as_deref() == Some("model"))
                .is_some_and(|option| {
                    option.id == id && option.value != desired && option.accepts(&desired)
                });
            if switches_model {
                client.restore_auto_compaction()
            } else {
                Ok(None)
            }
        });
        chain.then(move |client| {
            client
                .config_setting(config_id, value, |_| Ok(()))
                .map(Some)
        });
    }

    pub(super) fn config_setting(
        &self,
        config_id: String,
        value: ConfigValue,
        confirmed: impl FnOnce(&mut Self) -> Result<()> + Send + 'static,
    ) -> Result<Setting<Self>> {
        let id = self.session_id()?.to_owned();
        let option = self
            .options
            .iter()
            .find(|option| option.id == config_id)
            .ok_or_else(|| Error::new(format!("ACP 会话未公布配置项 {config_id}")))?;
        let mut params = json!({"sessionId":id,"configId":config_id});
        if !option.accepts(&value) {
            return Err(Error::new(format!(
                "ACP 配置项 {config_id} 的值不属于当前公布的选项或类型"
            )));
        }
        match &value {
            ConfigValue::Select(value) => params["value"] = json!(value),
            ConfigValue::Boolean(value) => {
                params["type"] = json!("boolean");
                params["value"] = json!(value);
            }
        }
        Ok(Setting::config(params, move |client: &mut Self, result| {
            if let Ok(record) = &result
                && let Some(error) = record.get("error")
            {
                return Err(rpc_error(error).inspect_err(|_| client.config_unconfirmed = true)?);
            }
            let result = result.and_then(|record| {
                record.try_map(|mut record| {
                    serde_json::from_value::<wire::SetSessionConfigOptionResponse>(
                        record["result"].take(),
                    )
                    .map_err(|error| Error::new(format!("ACP 配置回执无效：{error}")))
                    .and_then(|response| config::project(response.config_options))
                })
            });
            if result.is_err() {
                client.config_unconfirmed = true;
            }
            let (options, ownership) = result?.into_parts();
            client.options = options;
            client.options_observed_at_ms = Some(crate::creation::unix_ms_now());
            client._options_data = Some(crate::creation::Retained::from_parts((), ownership));
            client.config_unconfirmed = false;
            if client
                .options
                .iter()
                .find(|option| option.id == config_id)
                .is_none_or(|option| option.value != value)
            {
                return Err(Error::new(format!(
                    "ACP Agent 未确认配置项 {config_id} 的所选值"
                )));
            }
            confirmed(client)
        }))
    }
}
