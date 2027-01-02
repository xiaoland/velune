use super::*;

/// What a catalog read is for: the runtime and agent it runs on, and the conversation,
/// project and model that narrow it.
struct CatalogTarget<'a> {
    runtime: RuntimeInstance,
    agent: Option<CohubAgent>,
    conversation_id: Option<&'a str>,
    project: Option<&'a str>,
    model_id: Option<&'a str>,
}

impl CoreRuntime {
    pub(super) fn cohub_model_space(
        &self,
        runtime: &RuntimeInstance,
        agent: Option<&CohubAgent>,
        conversation_id: Option<&str>,
        project: Option<&str>,
    ) -> Result<Option<String>, RuntimeError> {
        match agent {
            Some(agent) => self
                .resolve_cohub_agent_space(runtime, agent, conversation_id, project)
                .map(Some),
            None => self.cohub_catalog_space(runtime, conversation_id, project),
        }
    }

    pub(super) fn observed_model_catalog(
        &self,
        runtime: &RuntimeInstance,
        space: Option<String>,
        agent: Option<CohubAgent>,
        catalog_model: Option<String>,
    ) -> Option<RuntimeModelCatalog> {
        let key = CatalogKey {
            source: Some(self.runtime_source_key(runtime).ok()?),
            space,
            agent,
            catalog_model,
        };
        let execution = self.resolve_runtime_execution(runtime).ok()?;
        let identity = Identity::new(runtime, &execution, &key);
        Some(self.model_catalogs.borrow_mut().snapshot(&key, &identity).0)
    }

    pub(crate) fn runtime_models(
        &mut self,
        runtime_id: String,
    ) -> Result<Retained<Vec<RuntimeModel>>, RuntimeError> {
        self.runtime_models_for(&runtime_id, None, None, None)
    }

    pub(crate) fn runtime_models_for(
        &mut self,
        runtime_id: &str,
        conversation_id: Option<&str>,
        project: Option<&str>,
        model_id: Option<&str>,
    ) -> Result<Retained<Vec<RuntimeModel>>, RuntimeError> {
        match self.prepare_runtime_catalog(runtime_id, conversation_id, project, model_id)? {
            RuntimeCatalog::Ready(models) => Ok(models),
            RuntimeCatalog::Load(read) => self.finish_runtime_catalog(read.load()),
        }
    }

    pub(crate) fn read_runtime_model_observation(
        &self,
        runtime_id: &str,
        conversation_id: Option<&str>,
        project: Option<&str>,
        model_id: Option<&str>,
        mode: RuntimeModelReadMode,
    ) -> Result<RuntimeModelCatalog, RuntimeError> {
        let (runtime, agent) = self
            .resolve_runtime_address(runtime_id)
            .require_available()?
            .into_execution();
        match self.prepare_target_catalog_with(
            CatalogTarget {
                runtime: runtime.instance().clone(),
                agent,
                conversation_id,
                project,
                model_id,
            },
            false,
            mode,
        )? {
            SharedRuntimeCatalog::Ready(catalog) => Ok(catalog),
            SharedRuntimeCatalog::Load(read) => self
                .finish_observed_catalog(read.load())
                .map(|(catalog, _)| catalog),
            SharedRuntimeCatalog::Join(_) | SharedRuntimeCatalog::Refresh(..) => {
                unreachable!("synchronous catalog read")
            }
        }
    }

    pub(crate) fn prepare_runtime_catalog(
        &self,
        runtime_id: &str,
        conversation_id: Option<&str>,
        project: Option<&str>,
        model_id: Option<&str>,
    ) -> Result<RuntimeCatalog, RuntimeError> {
        let (runtime, agent) = self
            .resolve_runtime_address(runtime_id)
            .require_available()?
            .into_execution();
        self.prepare_target_catalog(
            runtime.instance().clone(),
            agent,
            conversation_id,
            project,
            model_id,
        )
    }

    pub(super) fn prepare_target_catalog(
        &self,
        runtime: RuntimeInstance,
        agent: Option<CohubAgent>,
        conversation_id: Option<&str>,
        project: Option<&str>,
        model_id: Option<&str>,
    ) -> Result<RuntimeCatalog, RuntimeError> {
        match self.prepare_target_catalog_with(
            CatalogTarget {
                runtime,
                agent,
                conversation_id,
                project,
                model_id,
            },
            false,
            RuntimeModelReadMode::Automatic,
        )? {
            SharedRuntimeCatalog::Ready(catalog) => {
                if let Some(failure) = catalog.failure {
                    return Err(failure.cause.into());
                }
                Ok(RuntimeCatalog::Ready(Retained::from_parts(
                    catalog
                        .last_good
                        .map(|known| known.models)
                        .unwrap_or_default(),
                    DataRetention::default(),
                )))
            }
            SharedRuntimeCatalog::Load(read) => Ok(RuntimeCatalog::Load(read)),
            SharedRuntimeCatalog::Refresh(..) | SharedRuntimeCatalog::Join(_) => {
                unreachable!("only shared reads refresh or join")
            }
        }
    }

    /// The service's entry: stale observations answer at once and reads are shared
    /// between clients. Callers that finish a read themselves use the plain form.
    pub(crate) fn prepare_shared_runtime_catalog(
        &self,
        runtime_id: &str,
        conversation_id: Option<&str>,
        project: Option<&str>,
        model_id: Option<&str>,
        mode: RuntimeModelReadMode,
    ) -> Result<SharedRuntimeCatalog, RuntimeError> {
        let (runtime, agent) = self
            .resolve_runtime_address(runtime_id)
            .require_available()?
            .into_execution();
        self.prepare_target_catalog_with(
            CatalogTarget {
                runtime: runtime.instance().clone(),
                agent,
                conversation_id,
                project,
                model_id,
            },
            true,
            mode,
        )
    }

    pub(crate) fn publish_data_change(&self, topic: velune_application_api::DataTopic) {
        self.data_changes.publish(topic);
    }

    pub(in crate::local) fn invalidate_model_catalog(&self, id: &str) {
        self.model_catalogs.borrow_mut().invalidate_runtime(id);
        self.publish_data_change(velune_application_api::DataTopic::RuntimeModels);
    }

    #[cfg(test)]
    pub(crate) fn set_catalog_clock(&self, clock: (std::time::Instant, i64)) {
        self.model_catalogs.borrow_mut().set_clock(clock);
    }

    pub(super) fn claude_catalog_model(
        &self,
        runtime: &RuntimeInstance,
        conversation_id: Option<&str>,
    ) -> Option<String> {
        let id = conversation_id.filter(|_| runtime.type_id == RuntimeKind::ClaudeCode)?;
        let settings = if self.session.presents(id) {
            self.conversation_head()?.settings
        } else {
            let snapshot = self
                .parked
                .iter()
                .find(|session| session.presents(id))?
                .projected()?;
            velune_conversation::ConversationHead::from_snapshot(snapshot).settings
        };
        let turn = settings.runtimes.get(&runtime.id)?.latest_model.as_ref()?;
        let id = match &turn.model_selection {
            Some(ModelSelection::Native {
                provider_id: None,
                model_id,
            }) => model_id,
            None => turn.model.as_ref()?,
            _ => return None,
        };
        (!id.trim().is_empty() && !id.chars().any(char::is_control)).then(|| id.clone())
    }

    fn prepare_target_catalog_with(
        &self,
        target: CatalogTarget<'_>,
        shared: bool,
        mode: RuntimeModelReadMode,
    ) -> Result<SharedRuntimeCatalog, RuntimeError> {
        let CatalogTarget {
            runtime,
            agent,
            conversation_id,
            project,
            model_id,
        } = target;
        let execution = self.resolve_runtime_execution(&runtime)?;
        let catalog_model = if runtime.type_id != RuntimeKind::ClaudeCode {
            None
        } else if let Some(id) = model_id {
            if !velune_application_api::claude_model_id_is_valid(id) {
                return Err(RuntimeError::invalid("Claude Code 模型 ID 无效"));
            }
            Some(id.to_owned())
        } else {
            self.claude_catalog_model(&runtime, conversation_id)
        };
        let key = CatalogKey {
            source: self.runtime_source_key(&runtime).ok(),
            space: if runtime.type_id == RuntimeKind::Cohub {
                self.cohub_model_space(&runtime, agent.as_ref(), conversation_id, project)?
            } else {
                None
            },
            agent,
            catalog_model,
        };
        let identity = Identity::new(&runtime, &execution, &key);
        let (snapshot, cooling) = self.model_catalogs.borrow_mut().snapshot(&key, &identity);
        if mode == RuntimeModelReadMode::Observe {
            return Ok(SharedRuntimeCatalog::Ready(snapshot));
        }
        if runtime.type_id.uses_acp_client()
            && let ActiveState::Acp(session) = &self.session.active_state
            && self.session.execution_runtime_id() == Some(&runtime.id)
            && session.snapshot().is_some()
            && session
                .config_options()
                .iter()
                .any(|option| option.category.as_deref() == Some("model"))
        {
            let native = session
                .models()
                .map_err(|error| RuntimeError::context("ACP 模型目录", error));
            let models = native.map(|native| {
                native
                    .into_iter()
                    .map(|mut option| {
                        option.reasoning_efforts = None;
                        runtime_model(runtime.type_id, option)
                    })
                    .collect::<Vec<_>>()
            });
            if mode != RuntimeModelReadMode::Refresh
                && snapshot
                    .fresh_models()
                    .is_some_and(|known| models.as_ref().is_ok_and(|models| known == models))
            {
                return Ok(SharedRuntimeCatalog::Ready(snapshot));
            }
            let permission = self
                .model_catalogs
                .borrow()
                .default_permission(&runtime, &execution);
            let attempt = self.model_catalogs.borrow_mut().begin(&key, &identity);
            let catalog = self.settle_catalog(
                &runtime,
                &key,
                &identity,
                attempt,
                models.map_err(Into::into),
                permission,
            )?;
            return Ok(SharedRuntimeCatalog::Ready(catalog));
        }
        if shared && snapshot.attempt.is_some() {
            if snapshot.last_good.is_some()
                || runtime.type_id.uses_acp_client()
                || mode == RuntimeModelReadMode::Refresh
            {
                return Ok(SharedRuntimeCatalog::Ready(snapshot));
            }
            return Ok(SharedRuntimeCatalog::Join(snapshot));
        }
        if mode != RuntimeModelReadMode::Refresh
            && (snapshot.fresh_models().is_some() || shared && cooling)
        {
            return Ok(SharedRuntimeCatalog::Ready(snapshot));
        }
        let attempt = self.model_catalogs.borrow_mut().begin(&key, &identity);
        self.refresh_remote_same_account(&runtime);
        let prepared = self.prepare_catalog_reader(&runtime, &key);
        let (reader, preparation) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                let catalog = self.settle_catalog(
                    &runtime,
                    &key,
                    &identity,
                    attempt,
                    Err(error.into()),
                    None,
                )?;
                return Ok(SharedRuntimeCatalog::Ready(catalog));
            }
        };
        let background = shared
            && (snapshot.last_good.is_some()
                || runtime.type_id.uses_acp_client()
                || mode == RuntimeModelReadMode::Refresh);
        let reading = self.model_catalogs.borrow_mut().snapshot(&key, &identity).0;
        let read = Box::new(RuntimeCatalogRead {
            runtime: runtime.clone(),
            execution,
            preparation,
            reader,
            catalog: (key, identity, attempt),
        });
        if background {
            Ok(SharedRuntimeCatalog::Refresh(reading, read))
        } else {
            Ok(SharedRuntimeCatalog::Load(read))
        }
    }

    fn prepare_catalog_reader(
        &self,
        runtime: &RuntimeInstance,
        key: &CatalogKey,
    ) -> Result<(CatalogReader, runtime_execution::ExecutionPreparation), RuntimeError> {
        Ok(if runtime.type_id == RuntimeKind::Cohub {
            let source = self.runtime_source_key(runtime)?;
            let reader = source.reader();
            let runtime_source::Reader::Cohub(config) = reader else {
                unreachable!("Cohub catalog source");
            };
            let preparation = self.history_preparation(runtime, reader)?;
            (
                CatalogReader::Cohub(
                    config.as_ref().clone(),
                    key.space.clone(),
                    key.agent.clone(),
                ),
                preparation,
            )
        } else if runtime.type_id.uses_acp_client() {
            let config = self.acp_configuration(runtime, Vec::new())?;
            let preparation =
                self.history_preparation(runtime, &runtime_source::Reader::Acp(config.clone()))?;
            (
                CatalogReader::Acp(config, self.options.home_directory.clone()),
                preparation,
            )
        } else {
            let (context, preparation) = self.execution_preparation(runtime)?;
            let reader = if runtime.type_id == RuntimeKind::Pi {
                CatalogReader::Pi(
                    pi_composition::PiUse::Native
                        .configuration(self.checked_runtime(runtime)?.as_ref(), &context)?,
                )
            } else {
                CatalogReader::Native(
                    Self::native_config_at(self.checked_runtime(runtime)?.as_ref(), context, None)?,
                    key.catalog_model.clone(),
                )
            };
            (reader, preparation)
        })
    }

    /// The managed gateway's models join the runtime's own at settlement.
    pub(super) fn with_managed_models(
        &self,
        runtime: &RuntimeInstance,
        mut models: Vec<RuntimeModel>,
    ) -> Result<Vec<RuntimeModel>, RuntimeError> {
        if runtime.type_id == RuntimeKind::Cohub
            || runtime.type_id.uses_acp_client()
            || !self
                .resolve_runtime_execution(runtime)?
                .allows_host_loopback()
        {
            return Ok(models);
        }
        if let Some(gateway) = self
            .gateways
            .iter()
            .find(|gateway| gateway.id == runtime.gateway_id)
        {
            for (provider, model) in gateway
                .providers
                .iter()
                .flat_map(|provider| provider.models.iter().map(move |model| (provider, model)))
            {
                models.push(RuntimeModel::managed(
                    &provider.name,
                    &model.into(),
                    self.configured_reasoning_efforts(runtime, &model.record_key)
                        .ok()
                        .flatten(),
                ));
            }
            for route in &gateway.routes {
                models.push(RuntimeModel {
                    selection: ModelSelection::Managed {
                        model_record_key: route.record_key.clone(),
                    },
                    name: route.name.clone(),
                    provider_model_id: None,
                    // A route without members stays listed with its reason and must not
                    // take the rest of the catalog down with it.
                    reasoning_efforts: self
                        .reasoning_efforts(runtime, &route.record_key)
                        .ok()
                        .flatten(),
                    is_default: false,
                    managed_unavailable: None,
                });
            }
            let summary = crate::GatewaySummary::from(gateway);
            for model in &mut models {
                if let ModelSelection::Managed { model_record_key } = &model.selection {
                    model.managed_unavailable =
                        velune_application_api::managed_model_unavailability(
                            &summary.providers,
                            &summary.routes,
                            model_record_key,
                        );
                }
            }
        }
        Ok(models)
    }

    pub(crate) fn finish_runtime_catalog(
        &self,
        loaded: LoadedRuntimeCatalog,
    ) -> Result<Retained<Vec<RuntimeModel>>, RuntimeError> {
        let (catalog, retention) = self.finish_observed_catalog(loaded)?;
        if let Some(failure) = catalog.failure {
            return Err(failure.cause.into());
        }
        Ok(Retained::from_parts(
            catalog
                .last_good
                .map(|known| known.models)
                .unwrap_or_default(),
            retention,
        ))
    }

    fn settle_catalog(
        &self,
        runtime: &RuntimeInstance,
        key: &CatalogKey,
        identity: &Identity,
        attempt: u64,
        result: Result<Vec<RuntimeModel>, crate::Failure>,
        permission: Option<String>,
    ) -> Result<RuntimeModelCatalog, RuntimeError> {
        let result = result
            .and_then(|models| {
                self.with_managed_models(runtime, models)
                    .map_err(Into::into)
            })
            .map_err(|mut failure| {
                failure.message = velune_conversation::redact_credentials(&failure.message);
                failure.external_message = failure
                    .external_message
                    .as_deref()
                    .map(velune_conversation::redact_credentials);
                failure.diagnostics = Default::default();
                failure
            });
        let mut catalogs = self.model_catalogs.borrow_mut();
        if !catalogs.settle(identity, attempt, result, permission) {
            return Err(stale_catalog());
        }
        let snapshot = catalogs.snapshot(key, identity).0;
        drop(catalogs);
        self.data_changes
            .publish(velune_application_api::DataTopic::RuntimeModels);
        Ok(snapshot)
    }

    pub(crate) fn finish_observed_catalog(
        &self,
        loaded: LoadedRuntimeCatalog,
    ) -> Result<(RuntimeModelCatalog, DataRetention), RuntimeError> {
        let (key, identity, attempt) = loaded.catalog;
        if !self.model_catalogs.borrow().is_current(&identity, attempt) {
            return Err(stale_catalog());
        }
        let current = (|| {
            let runtime = self
                .resolve_runtime_address(&loaded.runtime.id)
                .configured_instance()?;
            if !self.runtime_execution_enabled(runtime)
                || Identity::new(runtime, &loaded.execution, &key) != identity
                || self.resolve_runtime_execution(runtime).ok().as_ref() != Some(&loaded.execution)
            {
                return Err(stale_catalog());
            }
            if let (Some(expected), Ok(current)) = (&key.source, self.runtime_source_key(runtime))
                && *expected != current
            {
                return Err(stale_catalog());
            }
            if let Some(agent) = &key.agent {
                self.resolve_runtime_address(&agent.id())
                    .require_available()?;
                self.check_cohub_space_registration(
                    runtime,
                    agent,
                    key.space.as_deref().expect("derived catalog has a Space"),
                )?;
            }
            Ok(runtime)
        })();
        let runtime = current.inspect_err(|_| {
            self.model_catalogs
                .borrow_mut()
                .invalidate_matching(|id| *id == identity);
            self.publish_data_change(velune_application_api::DataTopic::RuntimeModels);
        })?;
        if let Some(key) = loaded.prepared_resources {
            self.prepared_remote_resources.borrow_mut().insert(key);
        }
        let mut retention = DataRetention::default();
        let result = loaded.models.and_then(|native| {
            if key.source.is_some() {
                self.runtime_source_key(runtime)?;
            }

            let (native, held) = native.into_parts();
            retention = held;
            Ok(native
                .into_iter()
                .map(|option| runtime_model(runtime.type_id, option))
                .collect())
        });
        let catalog = self.settle_catalog(
            runtime,
            &key,
            &identity,
            attempt,
            result.map_err(Into::into),
            loaded.permission_mode,
        )?;
        Ok((catalog, retention))
    }
}

fn stale_catalog() -> RuntimeError {
    crate::Failure::new(
        crate::FailureClass::Stale,
        "读取期间运行时配置已改变，请重新读取模型目录",
    )
    .into()
}
