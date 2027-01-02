use super::*;

impl Owner {
    pub(super) fn import_candidate(
        &mut self,
        device: &str,
        object: Object,
        canonical: String,
        candidate: api::Candidate,
        fingerprint: String,
        reply: Reply,
    ) -> DispatchResult {
        let revision = self.revision;
        if let (
            Object::ProviderCandidate(id),
            api::Candidate::Provider {
                source,
                gateway,
                model_keys,
                ..
            },
        ) = (&object, &candidate)
        {
            let prepared = (|| {
                let Object::Runtime(runtime_id) = target_on(device, source)? else {
                    return Err(facts::invalid());
                };
                let key = if gateway == "default" {
                    id.clone()
                } else {
                    format!("{gateway}/{id}")
                };
                let object = Object::Provider(key);
                if self.application.runtime.mcp_configuration_exists(&object) {
                    return Err(candidate_changed(&canonical, self.revision));
                }
                let scan = self
                    .application
                    .runtime
                    .prepare_provider_preview(gateway.clone(), runtime_id.clone())
                    .map_err(mcp_failure)?;
                let reference = Reference::new(device, object).to_string();
                let key = self.configuration_worker.fingerprint_key;
                let id = id.clone();
                let source = source.clone();
                let gateway = gateway.clone();
                let model_keys = model_keys.clone();
                let completion = self.owner_sender.clone();
                Ok(Box::new(move |reply: Reply| {
                    let preview = scan().map_err(mcp_failure);
                    let _ = completion.send(Job::McpContinuation(Box::new(move |owner| {
                        if reply.is_closed() {
                            return;
                        }
                        let result = preview.and_then(|preview| {
                            if provider_fingerprint(&key, &source, &gateway, &id, &preview.token)
                                != fingerprint
                            {
                                return Err(candidate_changed(&canonical, owner.revision));
                            }
                            if !preview
                                .providers
                                .iter()
                                .any(|provider| provider.id == id && provider.can_import)
                            {
                                return Err(facts::invalid());
                            }
                            let command = Command::ApplyProviderImport {
                                gateway_id: gateway,
                                runtime_id,
                                preview_token: preview.token,
                                selections: vec![crate::ImportSelection {
                                    provider_id: id,
                                    candidate_keys: model_keys,
                                }],
                                replace_existing: false,
                            };
                            owner.apply_mcp_config(&reference, revision, command)
                        });
                        let _ = reply.send(result);
                    })));
                }) as Background)
            })();
            return self.dispatch(prepared, reply);
        }
        let work = (|| match (object, candidate) {
            (
                Object::HarnessCandidate(id),
                api::Candidate::Harness {
                    environment,
                    name,
                    gateway,
                    ..
                },
            ) => {
                let scan = self
                    .application
                    .runtime
                    .prepare_harness_discovery(&environment)
                    .map_err(mcp_failure)?;
                let completion = self.owner_sender.clone();
                let device = device.to_owned();
                Ok(Box::new(move |reply: Reply| {
                    let found = scan.scan(None).map_err(mcp_failure).and_then(|items| {
                        for item in items {
                            if harness_id(&item)? == id {
                                if harness_fingerprint(&item)? != fingerprint
                                    || item.already_configured
                                {
                                    break;
                                }
                                if !item.supported {
                                    return Err(McpError::new(Code::Unsupported, "此候选无法导入"));
                                }
                                let mut harness = item.harness;
                                harness.id = id;
                                if let Some(name) = name {
                                    harness.name = name;
                                }
                                if let Some(gateway) = gateway {
                                    harness.gateway_id = gateway;
                                }
                                return Ok(Some(harness));
                            }
                        }
                        Ok(None)
                    });
                    let _ = completion.send(Job::McpContinuation(Box::new(move |owner| {
                        if reply.is_closed() {
                            return;
                        }
                        let result = found.and_then(|candidate| {
                            let harness = candidate
                                .ok_or_else(|| candidate_changed(&canonical, owner.revision))?;
                            let object = Object::Runtime(harness.id.clone());
                            if owner.application.runtime.mcp_configuration_exists(&object) {
                                return Err(candidate_changed(&canonical, owner.revision));
                            }
                            let reference = Reference::new(device, object).to_string();
                            owner.apply_mcp_config(
                                &reference,
                                revision,
                                Command::UpsertAgentHarness { harness },
                            )
                        });
                        let _ = reply.send(result);
                    })));
                }) as Background)
            }
            _ => Err(facts::invalid()),
        })();
        self.dispatch(work, reply)
    }

    pub(super) fn validate_configuration(
        &mut self,
        caller: McpCaller,
        object: Object,
        reference: String,
        reply: Reply,
    ) -> DispatchResult {
        let mut fact = match self.read_or_execute_mcp(
            caller,
            Request::Read(api::Read {
                view: Some(api::View::Effective),
                ..api::Read::new(reference.clone())
            }),
        ) {
            Ok(fact) => fact,
            Err(error) => return Err((reply, error)),
        };
        let revision = self.revision;
        let Object::Runtime(id) = object else {
            let result = match self.application.runtime.mcp_gateway_snapshot(&object) {
                Some(gateway) => {
                    if let Err(reason) = gateway.validate() {
                        return Err((reply, McpError::new(Code::InvalidArgument, reason)));
                    }
                    "gateway_configuration_valid"
                }
                None => "configuration_read",
            };
            let validation = validation_fact(revision, result, None);
            self.configuration_worker
                .validation
                .insert(reference, (revision, validation.clone()));
            fact["last_validation"] = validation;
            let _ = reply.send(Ok(fact));
            return Ok(());
        };
        self.read_model_catalog(id, reference, fact, true, reply)
    }

    pub(super) fn read_model_catalog(
        &mut self,
        id: String,
        reference: String,
        fact: Value,
        validate: bool,
        reply: Reply,
    ) -> DispatchResult {
        let revision = self.revision;
        let catalog = self
            .application
            .runtime
            .prepare_runtime_catalog(&id, None, None, None);
        let interrupted = match &catalog {
            Ok(RuntimeCatalog::Load(read)) => Some(read.fail(Failure::new(
                FailureClass::Unavailable,
                "配置探测服务已停止，请重新连接后再探测",
            ))),
            _ => None,
        };
        let work: Background = match catalog {
            Ok(RuntimeCatalog::Load(read)) => {
                let completion = self.owner_sender.clone();
                Box::new(move |reply| {
                    let loaded = read.load();
                    let mut fact = fact;
                    if fact["permission_mode_source"] == "agent_default"
                        && let Some(mode) = &loaded.permission_mode
                    {
                        fact["default_permission_mode"] = json!(mode);
                    }
                    let _ = completion.send(Job::McpContinuation(Box::new(move |owner| {
                        let core = &owner.application.runtime;
                        let catalog = core
                            .finish_observed_catalog(loaded)
                            .map(|(catalog, _)| catalog);
                        let models = mcp_models(core, &id, &mut fact, catalog);
                        let result =
                            if owner.revision != revision {
                                Err(conflict(&reference, owner.revision, "探测期间配置已更改"))
                            } else {
                                Ok(owner
                                    .finish_validation(reference, revision, fact, models, validate))
                            };
                        let _ = reply.send(result);
                    })));
                })
            }
            ready => {
                let core = &self.application.runtime;
                let mut fact = fact;
                let catalog = core.read_runtime_model_observation(
                    &id,
                    None,
                    None,
                    None,
                    crate::RuntimeModelReadMode::Observe,
                );
                let catalog = match (ready, catalog) {
                    (Err(error), Ok(catalog)) if catalog.failure.is_none() => Err(error),
                    (Err(error), Err(_)) => Err(error),
                    (_, catalog) => catalog,
                };
                let models = mcp_models(core, &id, &mut fact, catalog);
                let result = self.finish_validation(reference, revision, fact, models, validate);
                let _ = reply.send(Ok(result));
                return Ok(());
            }
        };
        let result = self.dispatch_probe(Ok(work), reply, true);
        if result.is_err()
            && let Some(loaded) = interrupted
        {
            let _ = self.application.runtime.finish_observed_catalog(loaded);
        }
        result
    }

    fn finish_validation(
        &mut self,
        reference: String,
        revision: Revision,
        mut fact: Value,
        models: api::Result,
        validate: bool,
    ) -> Value {
        if let Err(error) = &models {
            fact["model_catalog_error"] = json!(error);
        }
        let models = models.ok();
        let status = match &models {
            None => "model_catalog_unavailable",
            Some(models) if models.as_array().is_some_and(Vec::is_empty) => "model_catalog_empty",
            Some(_) => "model_catalog_listed",
        };
        if let Some(models) = &models {
            fact["models"] = models.clone();
        }
        fact["model_catalog_status"] = json!(status);
        if !validate {
            return fact;
        }
        let mut validation = validation_fact(revision, status, models);
        if let Some(error) = fact.get("model_catalog_error") {
            validation["model_catalog_error"] = error.clone();
        }
        self.configuration_worker
            .validation
            .insert(reference, (revision, validation.clone()));
        fact["last_validation"] = validation;
        fact
    }
}

fn mcp_models(
    core: &crate::local::CoreRuntime,
    runtime_id: &str,
    fact: &mut Value,
    catalog: Result<crate::RuntimeModelCatalog, crate::Error>,
) -> api::Result {
    let catalog = catalog.map_err(mcp_failure)?;
    let models = Value::Array(
        catalog
            .retained_models()
            .unwrap_or_default()
            .iter()
            .map(|model| {
                let id = model.selection.catalog_id();
                let mut item = json!({"model":id, "name":model.name});
                if let Ok(evidence) =
                    core.catalog_effort_observation(runtime_id, &model.selection, &catalog)
                {
                    if let Some(levels) = evidence.confirmed_levels() {
                        item["effort"] = json!(levels);
                    }
                    item["effort_observation"] = json!(evidence);
                }
                item
            })
            .collect(),
    );
    if let Some(failure) = catalog.failure {
        fact["models"] = models;
        return Err(mcp_failure(failure.cause.into()));
    }
    Ok(models)
}
