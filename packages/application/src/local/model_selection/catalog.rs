use super::*;

impl CoreRuntime {
    fn cohub_catalog_key(
        &self,
        runtime: &RuntimeInstance,
        agent: Option<CohubAgent>,
        conversation_id: Option<&str>,
        project: Option<&str>,
    ) -> Result<CatalogKey, RuntimeError> {
        Ok(CatalogKey {
            source: self.runtime_source_key(runtime)?,
            space: self.cohub_model_space(runtime, agent.as_ref(), conversation_id, project)?,
            agent,
            catalog_model: None,
        })
    }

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
    ) -> CatalogLookup {
        let (Ok(source), Ok(execution)) = (
            self.runtime_source_key(runtime),
            self.resolve_runtime_execution(runtime),
        ) else {
            return CatalogLookup::Unknown;
        };
        let key = CatalogKey {
            source,
            space,
            agent,
            catalog_model,
        };
        let identity = Identity::new(runtime, &execution, &key);
        let mut catalogs = self.model_catalogs.borrow_mut();
        if catalogs.flight(&key).is_some() {
            return CatalogLookup::Unknown;
        }
        catalogs.lookup(&key, &identity, std::time::Instant::now())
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
            runtime,
            agent,
            conversation_id,
            project,
            model_id,
            false,
        )? {
            SharedRuntimeCatalog::Ready(models, _) => Ok(RuntimeCatalog::Ready(models)),
            SharedRuntimeCatalog::Failed(_) => unreachable!("only shared reads see failures"),
            SharedRuntimeCatalog::Load(read) => Ok(RuntimeCatalog::Load(read)),
            SharedRuntimeCatalog::Probing(_) => {
                unreachable!("only shared reads probe in the background")
            }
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
    ) -> Result<SharedRuntimeCatalog, RuntimeError> {
        let (runtime, agent) = self
            .resolve_runtime_address(runtime_id)
            .require_available()?
            .into_execution();
        self.prepare_target_catalog_with(
            runtime.instance().clone(),
            agent,
            conversation_id,
            project,
            model_id,
            true,
        )
    }

    /// A refresh nobody was waiting for failed: the remembered list stays, marked.
    pub(crate) fn record_catalog_failure(
        &self,
        identity: &Identity,
        failure: velune_application_api::Failure,
    ) {
        self.model_catalogs
            .borrow_mut()
            .record_failure(identity, failure);
    }

    pub(crate) fn publish_data_change(&self, topic: velune_application_api::DataTopic) {
        self.data_changes.publish(topic);
    }

    pub(crate) fn end_catalog_flight(&self, id: u64) {
        self.model_catalogs.borrow_mut().end_flight(id);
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
        runtime: RuntimeInstance,
        agent: Option<CohubAgent>,
        conversation_id: Option<&str>,
        project: Option<&str>,
        model_id: Option<&str>,
        shared: bool,
    ) -> Result<SharedRuntimeCatalog, RuntimeError> {
        if runtime.type_id.uses_acp_client() {
            let mut models = Vec::new();
            if let ActiveState::Acp(session) = &self.session.active_state
                && self.session.execution_runtime_id() == Some(&runtime.id)
                && session.snapshot().is_some()
                // A session may omit the model selector. It then says nothing about
                // the agent's catalog. Keep the last observation or probe normally.
                && session.config_options().iter().any(|option| {
                    option.category.as_deref() == Some("model")
                })
            {
                let native = session
                    .models()
                    .map_err(|error| RuntimeError::context("ACP 模型目录", error))?;
                models.extend(
                    native
                        .into_iter()
                        .map(|option| runtime_model(runtime.type_id, option)),
                );
                // What a live session offers is what the agent offers: keep it for the
                // times no session is open.
                if let Ok(source) = self.runtime_source_key(&runtime) {
                    let key = CatalogKey {
                        source,
                        space: None,
                        agent: None,
                        catalog_model: None,
                    };
                    let execution = self.resolve_runtime_execution(&runtime)?;
                    let identity = Identity::new(&runtime, &execution, &key);
                    let mut catalogs = self.model_catalogs.borrow_mut();
                    let permission = catalogs.default_permission(&runtime, &execution);
                    catalogs.insert(key, identity, models.clone(), permission);
                }
                return Ok(SharedRuntimeCatalog::Ready(
                    Retained::from_parts(models, DataRetention::default()),
                    Observation::default(),
                ));
            }
        }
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
        let key = if runtime.type_id == RuntimeKind::Cohub {
            Some(self.cohub_catalog_key(&runtime, agent, conversation_id, project)?)
        } else {
            // Without a source identity the read still works, it just is not remembered.
            self.runtime_source_key(&runtime)
                .ok()
                .map(|source| CatalogKey {
                    source,
                    space: None,
                    agent: None,
                    catalog_model: catalog_model.clone(),
                })
        };
        let identity = key
            .as_ref()
            .map(|key| Identity::new(&runtime, &execution, key));
        let mut stale = None;
        if let (Some(key), Some(identity)) = (&key, &identity) {
            let known = {
                let mut catalogs = self.model_catalogs.borrow_mut();
                match catalogs.lookup(key, identity, std::time::Instant::now()) {
                    CatalogLookup::Fresh(observed) if shared || observed.failed.is_none() => {
                        Known::Answer(observed, false)
                    }
                    CatalogLookup::Stale(observed) if shared => {
                        if catalogs.flight(key).is_some() {
                            Known::Answer(observed, true)
                        } else {
                            Known::Old(observed)
                        }
                    }
                    CatalogLookup::Failed(failure) if shared => Known::Failed(failure),
                    CatalogLookup::Fresh(_)
                    | CatalogLookup::Stale(_)
                    | CatalogLookup::Failed(_)
                    | CatalogLookup::Unknown => match catalogs.flight(key).filter(|_| shared) {
                        Some(id) => Known::Reading(id),
                        None => Known::Nothing,
                    },
                }
            };
            match known {
                Known::Answer(observed, refreshing) => {
                    let observation = super::Observation {
                        refreshing,
                        ..observed.observation()
                    };
                    let models = self.with_managed_models(&runtime, observed.models)?;
                    return Ok(SharedRuntimeCatalog::Ready(
                        Retained::from_parts(models, DataRetention::default()),
                        observation,
                    ));
                }
                Known::Failed(failure) => return Ok(SharedRuntimeCatalog::Failed(failure)),
                Known::Reading(_) if runtime.type_id.uses_acp_client() => {
                    return Ok(SharedRuntimeCatalog::Probing(None));
                }
                Known::Reading(id) => return Ok(SharedRuntimeCatalog::Join(id)),
                Known::Old(observed) => {
                    let observation = observed.observation();
                    stale = Some((
                        self.with_managed_models(&runtime, observed.models)?,
                        observation,
                    ));
                }
                Known::Nothing => {}
            }
        }
        self.refresh_remote_same_account(&runtime);
        let (reader, preparation) = if runtime.type_id == RuntimeKind::Cohub {
            let key = key.as_ref().expect("Cohub catalog key");
            let reader = key.source.reader();
            let runtime_source::Reader::Cohub(config) = reader else {
                unreachable!("Cohub catalog source");
            };
            let preparation = self.history_preparation(&runtime, reader)?;
            (
                CatalogReader::Cohub(
                    config.as_ref().clone(),
                    key.space.clone(),
                    key.agent.clone(),
                ),
                preparation,
            )
        } else if runtime.type_id.uses_acp_client() {
            let config = self.acp_configuration(&runtime, Vec::new())?;
            let preparation =
                self.history_preparation(&runtime, &runtime_source::Reader::Acp(config.clone()))?;
            (
                CatalogReader::Acp(config, self.options.home_directory.clone()),
                preparation,
            )
        } else {
            let (context, preparation) = self.execution_preparation(&runtime)?;
            let reader = if runtime.type_id == RuntimeKind::Pi {
                CatalogReader::Pi(
                    pi_composition::PiUse::Native
                        .configuration(self.checked_runtime(&runtime)?.as_ref(), &context)?,
                )
            } else {
                CatalogReader::Native(
                    Self::native_config_at(
                        self.checked_runtime(&runtime)?.as_ref(),
                        context,
                        None,
                    )?,
                    catalog_model,
                )
            };
            (reader, preparation)
        };
        // Only interactive shared reads can publish a later update. One-shot
        // callers need the read itself, not an empty placeholder.
        let probing = shared && runtime.type_id.uses_acp_client();
        let (generation, flight) = {
            let mut catalogs = self.model_catalogs.borrow_mut();
            let flight = key
                .as_ref()
                .filter(|_| shared)
                .map(|key| catalogs.begin_flight(key.clone()));
            (catalogs.generation, flight)
        };
        let read = Box::new(RuntimeCatalogRead {
            runtime,
            execution,
            preparation,
            reader,
            cohub_cache: key
                .zip(identity)
                .map(|(key, identity)| (key, identity, generation)),
            flight,
        });
        Ok(match stale {
            Some((models, observation)) => SharedRuntimeCatalog::Refresh(
                Retained::from_parts(models, DataRetention::default()),
                observation,
                read,
            ),
            None if probing => SharedRuntimeCatalog::Probing(Some(read)),
            None => SharedRuntimeCatalog::Load(read),
        })
    }

    /// The managed gateway's models join the runtime's own; they change with the
    /// gateway, so they are added on every answer instead of being remembered.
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
                    self.reasoning_efforts(runtime, &model.record_key)?,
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
                        .unwrap_or_default(),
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
        self.finish_observed_catalog(loaded)
            .map(|finished| finished.models)
    }

    /// Like `finish_runtime_catalog`, also saying when the list was observed and
    /// whether it differs from what the host knew before.
    pub(crate) fn finish_observed_catalog(
        &self,
        loaded: LoadedRuntimeCatalog,
    ) -> Result<FinishedModels, RuntimeError> {
        if let Some(key) = loaded.prepared_resources {
            self.prepared_remote_resources.borrow_mut().insert(key);
        }
        if let Some((key, ..)) = &loaded.cohub_cache
            && let Some(agent) = &key.agent
        {
            self.resolve_runtime_address(&agent.id())
                .require_available()?;
            let space = key.space.as_deref().expect("derived catalog has a Space");
            self.check_cohub_space_registration(&loaded.runtime, agent, space)?;
        }
        let runtime = self
            .resolve_runtime_address(&loaded.runtime.id)
            .configured_instance()?;
        if !self.runtime_availability_for(runtime).execution_enabled
            || runtime.execution_configuration() != loaded.runtime.execution_configuration()
            || self.resolve_runtime_execution(runtime).ok().as_ref() != Some(&loaded.execution)
            || loaded
                .cohub_cache
                .as_ref()
                .is_some_and(|(key, _, generation)| {
                    self.model_catalogs.borrow().generation != *generation
                        || !key.source.is_current(self)
                })
        {
            return Err(RuntimeError::from(crate::Failure::new(
                crate::FailureClass::Stale,
                "读取期间运行时配置已改变，请重新读取模型目录",
            )));
        }
        let native = loaded.models?;
        let (native, retention) = native.into_parts();
        let models: Vec<_> = native
            .into_iter()
            .map(|option| runtime_model(runtime.type_id, option))
            .collect();
        let mut observed_at_ms = None;
        if let Some((key, identity, _)) = loaded.cohub_cache {
            observed_at_ms = Some(self.model_catalogs.borrow_mut().insert(
                key,
                identity,
                models.clone(),
                loaded.permission_mode,
            ));
        }
        let models = self.with_managed_models(runtime, models)?;
        Ok(FinishedModels {
            models: Retained::from_parts(models, retention),
            observed_at_ms,
        })
    }
}

pub(crate) struct FinishedModels {
    pub(crate) models: Retained<Vec<RuntimeModel>>,
    pub(crate) observed_at_ms: Option<u64>,
}

enum Known {
    Answer(Observed, bool),
    Old(Observed),
    Failed(velune_application_api::Failure),
    Reading(u64),
    Nothing,
}
