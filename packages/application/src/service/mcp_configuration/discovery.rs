use super::*;

impl Owner {
    pub(in crate::service) fn start_harness_discovery(
        &self,
        runtime_id: &str,
        reply: CommandReply,
    ) {
        let discovery = match self
            .application
            .runtime
            .prepare_harness_discovery(runtime_id)
        {
            Ok(discovery) => discovery,
            Err(error) => {
                let _ = reply.send(Err(error.into()));
                return;
            }
        };
        self.read_configuration(reply, move || {
            discovery
                .scan(None)
                .map(Response::DiscoverAgentHarnesses)
                .map_err(Failure::from)
        });
    }

    pub(in crate::service) fn read_configuration(
        &self,
        reply: CommandReply,
        read: impl FnOnce() -> Result<Response, Failure> + Send + 'static,
    ) {
        let revision = self.revision;
        let worker_reply = reply.clone();
        let result = self.configuration_worker.schedule(Box::new(move || {
            let _ = worker_reply.send(read().map(|response| ApplicationReply {
                revision,
                response,
                host_clock_unix_ms: None,
            }));
        }));
        if let Err(error) = result {
            let _ = reply.send(Err(Failure::new(
                velune_application_api::FailureClass::Unavailable,
                error.message,
            )));
        }
    }

    pub(super) fn start_discovery(
        &mut self,
        request: api::Discover,
        reply: Reply,
    ) -> DispatchResult {
        let prepared = (|| {
            let device = self.local_target(&Request::Discover(request.clone()))?;
            let environment = request.environment;
            let source = request.source;
            let gateway = request.gateway;
            let source_directory = request.source_directory;
            let time_zone = request.time_zone;
            if request.kind != api::DiscoveryKind::Schedule
                && (source_directory.is_some() || time_zone.is_some())
            {
                return Err(facts::invalid());
            }
            let revision = self.revision;
            let work: Background = match request.kind {
                api::DiscoveryKind::Harness => {
                    if gateway.is_some() {
                        return Err(facts::invalid());
                    }
                    let environment = environment
                        .unwrap_or_else(|| velune_application_api::LOCAL_RUNTIME_ID.into());
                    let scan = self
                        .application
                        .runtime
                        .prepare_harness_discovery(&environment)
                        .map_err(mcp_failure)?;
                    self.background(move |done| {
                        let result = scan.scan(source.as_deref()).map_err(mcp_failure)
                            .and_then(|candidates| candidates.into_iter().map(|candidate| {
                                let id = harness_id(&candidate)?;
                                Ok(json!({
                                    "candidate_ref": Reference::new(&device, Object::HarnessCandidate(id)).to_string(),
                                    "adapter": candidate.harness.type_id.id(),
                                    "version": candidate.version,
                                    "source": "installed_cli",
                                    "environment": environment,
                                    "name": candidate.harness.name,
                                    "fingerprint": harness_fingerprint(&candidate)?,
                                    "supported": candidate.supported,
                                    "already_configured": candidate.already_configured,
                                    "detail": candidate.detail,
                                }))
                            }).collect::<api::Result<Vec<_>>>());
                        done(result.map(|items| discovery_result(items, revision)))
                    })
                }
                api::DiscoveryKind::Provider => {
                    let sources = match source {
                        Some(source) => vec![match target_on(&device, &source)? {
                            Object::Runtime(id) => id,
                            _ => return Err(facts::invalid()),
                        }],
                        None => self.application.runtime.mcp_provider_sources(),
                    };
                    let mut scans = Vec::new();
                    for id in sources {
                        let (default_gateway, adapter, source_environment) = self
                            .application
                            .runtime
                            .mcp_provider_source(&id)
                            .ok_or_else(facts::missing)?;
                        if environment
                            .as_ref()
                            .is_some_and(|environment| *environment != source_environment)
                        {
                            continue;
                        }
                        let gateway = gateway.clone().unwrap_or(default_gateway);
                        let scan = self
                            .application
                            .runtime
                            .prepare_provider_preview(gateway.clone(), id.clone())
                            .map_err(mcp_failure)?;
                        let source = Reference::new(&device, Object::Runtime(id)).to_string();
                        scans.push(move || {
                            scan().map(|preview| ProviderScan {
                                source,
                                adapter,
                                gateway,
                                preview,
                            })
                        });
                    }
                    let key = self.configuration_worker.fingerprint_key;
                    self.background(move |done| {
                        let items = scans
                            .into_iter()
                            .map(|scan| scan().map_err(mcp_failure))
                            .collect::<api::Result<Vec<_>>>()
                            .map(|scans| {
                                scans
                                    .into_iter()
                                    .flat_map(|scan| scan.items(&device, &key))
                                    .collect()
                            });
                        done(items.map(|items| discovery_result(items, revision)))
                    })
                }
                api::DiscoveryKind::Schedule => {
                    if environment.is_some() || gateway.is_some() {
                        return Err(facts::invalid());
                    }
                    let source = source.ok_or_else(facts::invalid)?;
                    let Object::Runtime(runtime) = target_on(&device, &source)? else {
                        return Err(facts::invalid());
                    };
                    let directory =
                        std::path::PathBuf::from(source_directory.ok_or_else(facts::invalid)?);
                    if !directory.is_absolute() {
                        return Err(facts::invalid());
                    }
                    let time_zone = time_zone.ok_or_else(facts::invalid)?;
                    self.application
                        .runtime
                        .require_codex_import_target(&runtime)
                        .map_err(mcp_failure)?;
                    self.background(move |done| {
                        let result = crate::scheduled_tasks::preview_import(
                            &directory, &runtime, &time_zone,
                        )
                        .map(|(tasks, issues)| {
                            let items = tasks
                                .into_iter()
                                .map(|task| {
                                    let mut item = crate::local::CoreRuntime::mcp_schedule_fact(
                                        &device, &task,
                                    );
                                    item["fingerprint"] = json!(
                                        task.source.as_ref().map(|source| &source.fingerprint)
                                    );
                                    item
                                })
                                .collect();
                            let mut result = discovery_result(items, revision);
                            result["issue_count"] = json!(issues.len());
                            result
                        })
                        .map_err(mcp_failure);
                        done(result);
                    })
                }
            };
            Ok(work)
        })();
        self.dispatch(prepared, reply)
    }
}
