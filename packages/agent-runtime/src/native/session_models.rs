use super::*;

impl NativeSession {
    pub fn probe_model_catalog(
        config: NativeConfig,
        model: Option<&str>,
    ) -> Result<Retained<Vec<ModelOption>>> {
        let mut session = Self::connect_bootstrap(config, None, model)?;
        let result = match model {
            Some(model) if session.config.kind == NativeKind::ClaudeCode => {
                session.claude_models_for(Some(model))
            }
            _ => session.models(),
        };
        let shutdown = session.shutdown();
        let models = result?;
        shutdown?;
        Ok(models)
    }

    pub fn set_auto_compaction(&mut self, setting: Option<AutoCompactionSetting>) {
        if self.config.auto_compaction != setting {
            self.config.auto_compaction = setting;
            self.restart_required |= self.native_id.is_some();
        }
    }

    pub fn set_default_model_auto_compactions(&mut self, entries: Vec<ModelAutoCompaction>) {
        self.codex.default_model_auto_compactions = entries;
    }

    pub fn select_model(&mut self, injection: GatewayInjection) -> Result<()> {
        self.ensure_idle()?;
        if self.config.gateway.as_ref() != Some(&injection) {
            self.restart_required = true;
        }
        self.config.gateway = Some(injection);
        self.codex.default_model_auto_compactions.clear();
        Ok(())
    }
    pub fn select_native_model(
        &mut self,
        selection: Retained<(Option<String>, String)>,
    ) -> Result<()> {
        self.ensure_idle()?;
        let ((provider_id, model_id), retention) = selection.into_parts();
        if model_id.trim().is_empty()
            || model_id.chars().any(char::is_control)
            || provider_id
                .as_deref()
                .is_some_and(|id| id.trim().is_empty() || id.chars().any(char::is_control))
        {
            return Err(Error::new("原生模型身份不能为空"));
        }
        if self.config.kind == NativeKind::ClaudeCode && provider_id.is_some() {
            return Err(Error::new(
                "Claude Code 使用运行时既有提供商，不能指定另一份提供商身份",
            ));
        }
        if self.config.kind == NativeKind::DeepSeek && provider_id.is_none() {
            return Err(Error::new("DeepSeek 原生模型选择必须包含提供商身份"));
        }
        let model_id = if matches!(self.config.kind, NativeKind::Codex166) {
            let (base, tier) = velune_conversation::model_variant::split_codex_speed(&model_id)
                .map(|(base, tier)| (base, Some(tier)))
                .unwrap_or((model_id, None));
            self.codex.service_tier = tier;
            self.codex.model_origin = codex::ModelOrigin::Selected;
            base
        } else {
            model_id
        };
        self.data.insert(DataOwner::Selection, retention);
        self.native_selection = Some(RuntimeModel {
            provider_id,
            name: model_id.clone(),
            id: model_id,
        });
        self.config.gateway = None;
        self.codex.default_model_auto_compactions.clear();
        Ok(())
    }
    pub fn models(&mut self) -> Result<Retained<Vec<ModelOption>>> {
        self.ensure_idle()?;
        match self.config.kind {
            NativeKind::Codex166 => self.codex_models(),
            NativeKind::DeepSeek => self.dsh_models(),
            NativeKind::ClaudeCode => self.claude_models(),
        }
    }

    pub fn cached_models(&self) -> Option<Retained<Vec<ModelOption>>> {
        (self.config.kind == NativeKind::ClaudeCode)
            .then(|| self.claude_models().ok())
            .flatten()
    }
}
