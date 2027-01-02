use super::*;

impl CoreRuntime {
    pub fn upsert_agent_harness(
        &mut self,
        mut harness: AgentHarness,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        if !self
            .agent_harnesses
            .iter()
            .any(|saved| saved.id == harness.id)
            && cohub_agents::is_cohub_agent_id(&harness.id)
        {
            let imports = self.imports_with(&harness.id, harness.enabled)?;
            return self.save_cohub_imports(imports);
        }
        if let Some(old) = self
            .agent_harnesses
            .iter()
            .find(|h| h.id == harness.id && h.type_id == harness.type_id)
        {
            let key = velune_application_api::MODEL_AUTO_COMPACTION_SETTING;
            harness.settings.remove(key);
            if let Some(value) = old.settings.get(key) {
                harness.settings.insert(key.into(), value.clone());
            }
            for key in [
                ACP_LAUNCH_SETTING,
                velune_application_api::NEW_CONVERSATION_SETTING,
                velune_application_api::DEFAULT_PERMISSION_SETTING,
            ] {
                if !harness.settings.contains_key(key)
                    && let Some(value) = old.settings.get(key)
                {
                    harness.settings.insert(key.into(), value.clone());
                }
            }
        }
        self.save_harness(self.agent_runtimes.clone(), harness)
    }

    pub(in crate::local) fn upsert_legacy_harness(
        &mut self,
        runtime: RuntimeInstance,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        let mut runtimes = self.agent_runtimes.clone();
        let previous = self.agent_harnesses.iter().find(|h| h.id == runtime.id);
        let harness = if let Some(previous) = previous {
            let saved_execution =
                crate::runtime_catalog::legacy_binding_execution(&runtimes, previous)?;
            let incoming_execution = runtime
                .settings
                .contains_key("execution")
                .then(|| crate::runtime_catalog::validate_legacy_binding_edit(&runtime))
                .transpose()?;
            if incoming_execution.is_none_or(|execution| execution == saved_execution) {
                let mut updated = previous.clone();
                updated.name = runtime.name;
                updated.enabled = runtime.enabled;
                updated.type_id = runtime.type_id;
                updated.gateway_id = runtime.gateway_id;
                updated.settings = runtime.settings;
                updated.settings.remove("execution");
                updated
            } else {
                if previous.legacy_execution_raw.is_some()
                    || bound_runtime_id(previous).is_some_and(|id| {
                        runtimes
                            .iter()
                            .any(|env| env.id == id && !env.environment_settings.is_empty())
                    })
                {
                    return Err(crate::runtime_catalog::unsupported_legacy_binding().into());
                }
                bind_legacy(&mut runtimes, runtime)?
            }
        } else {
            bind_legacy(&mut runtimes, runtime)?
        };
        self.save_harness(runtimes, harness)
    }

    pub fn delete_agent_harness(&mut self, id: &str) -> Result<crate::RuntimeUpdate, RuntimeError> {
        if !self.agent_harnesses.iter().any(|saved| saved.id == id)
            && cohub_agents::is_derived_record_id(id)
        {
            if !cohub_agents::is_cohub_agent_id(id) {
                return Err(cohub_agents::derived_record_error());
            }
            let imports = self.imports_without(id)?;
            let update = self.save_cohub_imports(imports)?;
            self.discard_runtime_choices(id);
            return Ok(update);
        }
        if self.runtime_in_use(id) {
            return Err(RuntimeError::invalid(
                "此运行时仍有会话或后台任务正在运行，请停止后再删除",
            ));
        }
        let mut harnesses = self.agent_harnesses.clone();
        harnesses.retain(|h| h.id != id);
        let update = self.publish_catalog(self.agent_runtimes.clone(), harnesses, None, None)?;
        self.discard_runtime_bindings(id);
        self.discard_runtime_choices(id);
        Ok(update)
    }

    pub(super) fn validate_bound_harness(
        &self,
        runtimes: &[AgentRuntime],
        harness: &AgentHarness,
    ) -> Result<(), RuntimeError> {
        let runtime = harness.legacy_settings_view();
        let policy = runtime.new_conversation_choice()?;
        if !harness.enabled
            && matches!(
                harness.runtime_binding,
                HarnessRuntimeBinding::LegacyUnresolved { .. }
            )
        {
            return Ok(());
        }
        let (spec, _) = crate::runtime_catalog::resolved_binding(runtimes, harness)?;
        if harness.enabled {
            let (_, home) = resolve_binding(runtimes, harness)?;
            runtime
                .validate_paths_for(
                    !matches!(spec, RuntimeEnvironmentSpec::Local),
                    matches!(home, crate::RuntimeHome::Managed { .. }),
                )
                .map_err(|error| RuntimeError::invalid(error))?;
        }
        if let crate::config::NewConversationChoice::Chosen { choice } = policy {
            self.validate_model_selection_for_environment(&runtime, choice.model.as_ref(), spec)?;
            if let Some(effort) = choice.effort.as_deref() {
                self.validate_effort(&runtime, choice.model.as_ref(), effort)?;
            }
            if choice.permission_mode.is_some() {
                return Err(RuntimeError::invalid("请在代理的默认权限中设置权限模式"));
            }
        }
        if let velune_application_api::AgentPermissionDefault::Fixed { mode } =
            harness.default_permission()?
        {
            self.validate_permission_mode(&runtime, &mode)?;
        }
        Ok(())
    }

    pub(in crate::local) fn save_harness(
        &mut self,
        runtimes: Vec<AgentRuntime>,
        mut harness: AgentHarness,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        if harness.id.is_empty() || harness.name.is_empty() {
            return Err(RuntimeError::invalid("代理需要 ID 和名称"));
        }
        if !self
            .agent_harnesses
            .iter()
            .any(|saved| saved.id == harness.id)
            && cohub_agents::is_derived_record_id(&harness.id)
        {
            return Err(cohub_agents::derived_record_error());
        }
        harness.discard_obsolete_settings();
        self.validate_bound_harness(&runtimes, &harness)?;
        if harness.gateway_id != "default"
            && !self.gateways.iter().any(|g| g.id == harness.gateway_id)
        {
            return Err(RuntimeError::not_found("网关", &harness.gateway_id));
        }
        if let Some(naming) = harness.settings.get("automaticNaming") {
            if !matches!(naming.as_str(), "true" | "false") {
                return Err(RuntimeError::invalid("自动命名开关无效"));
            }
            if harness.enabled && naming == "true" {
                let key = harness
                    .settings
                    .get("automaticNamingModel")
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| RuntimeError::invalid("请选择自动命名使用的模型"))?;
                self.gateways
                    .iter()
                    .find(|g| g.id == harness.gateway_id)
                    .ok_or_else(|| RuntimeError::not_found("命名模型的网关", &harness.gateway_id))?
                    .resolve_dispatch(key)
                    .map_err(|reason| reason.failure())?;
            }
        }
        let mut harnesses = self.agent_harnesses.clone();
        let imports = velune_application_api::COHUB_RUNTIME_AGENTS_SETTING;
        harness.settings.remove(imports);
        if let Some(stored) = harnesses.iter_mut().find(|h| h.id == harness.id) {
            if let Some(raw) = &stored.legacy_execution_raw {
                harness.legacy_execution_raw = Some(raw.clone());
            }
            if let Some(value) = stored.settings.get(imports) {
                harness.settings.insert(imports.into(), value.clone());
            }
            *stored = harness;
        } else {
            harnesses.push(harness);
        }
        self.publish_catalog(runtimes, harnesses, None, None)
    }

    pub(in crate::local) fn save_cohub_imports(
        &mut self,
        (instance_id, imports): (String, Vec<velune_application_api::ImportedCohubAgent>),
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        let mut harnesses = self.agent_harnesses.clone();
        let instance = harnesses
            .iter_mut()
            .find(|h| h.id == instance_id)
            .ok_or_else(|| RuntimeError::not_found("Cohub 账号", &instance_id))?;
        velune_application_api::set_imported_cohub_agents(&mut instance.settings, &imports);
        self.publish_catalog(self.agent_runtimes.clone(), harnesses, None, None)
    }

    pub(super) fn publish_catalog(
        &mut self,
        runtimes: Vec<AgentRuntime>,
        harnesses: Vec<AgentHarness>,
        edited_environment_id: Option<&str>,
        new_bearer: Option<&str>,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        self.commit_catalog(
            runtimes,
            harnesses,
            edited_environment_id,
            new_bearer,
            false,
        )?
        .completion
    }

    pub(super) fn commit_catalog(
        &mut self,
        runtimes: Vec<AgentRuntime>,
        harnesses: Vec<AgentHarness>,
        edited_environment_id: Option<&str>,
        new_bearer: Option<&str>,
        replaying_configuration: bool,
    ) -> Result<RuntimeCatalogCommit, RuntimeError> {
        validate_runtime_catalog(&runtimes, &harnesses)?;
        let mut gateways = self.gateways.clone();
        if harnesses.iter().any(|h| h.gateway_id == "default")
            && !gateways.iter().any(|g| g.id == "default")
        {
            gateways.push(GatewayConfig {
                id: "default".into(),
                name: "默认网关".into(),
                providers: Vec::new(),
                routes: Vec::new(),
            });
        }
        let instances = harnesses
            .iter()
            .map(|h| project_instance(&runtimes, h))
            .collect::<Result<Vec<_>, _>>()?;
        let mut changed_executions = BTreeSet::new();
        let mut changed_resource_sources = BTreeSet::new();
        let mut previous_sources = Vec::new();
        let execution_facts = |catalog: &[AgentRuntime], harness: &AgentHarness| {
            resolve_binding(catalog, harness).ok().map(|(spec, home)| {
                let (target, resources) = runtime_execution::environment_target(spec);
                let environment = catalog.iter().find(|env| bound_to(harness, &env.id));
                let settings = environment
                    .map(|env| env.environment_settings.clone())
                    .unwrap_or_default();
                let enabled = environment.is_none_or(|env| env.enabled);
                (target, resources, home, settings, enabled)
            })
        };
        for old in &self.runtime_instances {
            let old_binding = self
                .agent_harnesses
                .iter()
                .find(|h| h.id == old.id)
                .and_then(|h| execution_facts(&self.agent_runtimes, h));
            let new_binding = harnesses
                .iter()
                .find(|h| h.id == old.id)
                .and_then(|h| execution_facts(&runtimes, h));
            let next = instances.iter().find(|r| r.id == old.id);
            if old_binding == new_binding && next == Some(old) {
                continue;
            }
            if old_binding != new_binding
                || next.is_none_or(|r| r.execution_configuration() != old.execution_configuration())
            {
                changed_executions.insert(old.id.clone());
            }
            let location_changed = match (&old_binding, &new_binding) {
                (
                    Some((old_target, _, old_home, _, old_enabled)),
                    Some((new_target, _, new_home, _, new_enabled)),
                ) => old_target != new_target || old_home != new_home || old_enabled != new_enabled,
                (None, None) => false,
                _ => true,
            };
            if location_changed
                || next.is_none_or(|runtime| {
                    runtime.type_id != old.type_id
                        || runtime.enabled != old.enabled
                        || runtime.settings.get("agentDir") != old.settings.get("agentDir")
                })
            {
                changed_resource_sources.insert(old.id.clone());
            }
            previous_sources.push((old.id.clone(), self.runtime_source_key(old).ok()));
        }
        let credential_scope_change = edited_environment_id.filter(|id| {
            let target = |catalog: &[AgentRuntime]| {
                catalog
                    .iter()
                    .find(|env| env.id == *id)
                    .and_then(|env| CredentialTarget::for_spec(&env.spec))
            };
            target(&self.agent_runtimes) != target(&runtimes)
        });
        let workspace_target_changed = edited_environment_id
            .filter(|id| {
                let target = |catalog: &[AgentRuntime]| {
                    catalog
                        .iter()
                        .find(|env| env.id == *id)
                        .map(|env| WorkspaceTargetIdentity::for_spec(&env.spec))
                };
                target(&self.agent_runtimes) != target(&runtimes)
            })
            .filter(|id| *id != LOCAL_RUNTIME_ID);
        let mut workspace_target_generations = self.workspace_target_generations.clone();
        if let Some(id) = workspace_target_changed {
            if runtimes.iter().any(|runtime| runtime.id == id) {
                let mut generation = [0; 16];
                getrandom::fill(&mut generation)
                    .map_err(|_| RuntimeError::invalid("无法生成工作区目标世代"))?;
                workspace_target_generations.insert(
                    id.to_owned(),
                    format!("{:032x}", u128::from_be_bytes(generation)),
                );
            } else {
                workspace_target_generations.remove(id);
            }
        }
        if new_bearer.is_none()
            && let Some(id) = credential_scope_change
            && let Some(candidate) = runtimes.iter().find(|env| env.id == id)
            && self.load_environment_bearer(candidate)?.is_some()
        {
            self.remove_environment_bearer(id)?;
        }
        let changed_instances: BTreeSet<String> = previous_sources
            .iter()
            .map(|(id, _)| id.clone())
            .chain(
                instances
                    .iter()
                    .filter(|instance| {
                        self.resolve_runtime_address(&instance.id)
                            .configured_instance()
                            .is_err()
                    })
                    .map(|instance| instance.id.clone()),
            )
            .collect();
        if !replaying_configuration && let Some(id) = edited_environment_id {
            self.supersede_changed_cloud_configuration(
                id,
                runtimes.iter().find(|runtime| runtime.id == id),
            )?;
        }
        if let Some(bearer) = new_bearer {
            let runtime = runtimes
                .iter()
                .find(|env| Some(env.id.as_str()) == edited_environment_id)
                .expect("new credential has a catalog entry");
            self.store_environment_bearer(runtime, bearer)?;
            if let Err(error) = self.persist_catalog(
                &gateways,
                &runtimes,
                &harnesses,
                &workspace_target_generations,
            ) {
                let _ = self.remove_environment_bearer(&runtime.id);
                return Err(error);
            }
        } else {
            self.persist_catalog(
                &gateways,
                &runtimes,
                &harnesses,
                &workspace_target_generations,
            )?;
        }
        let workspace_cleanup = workspace_target_changed.map_or(Ok(()), |id| {
            self.runtime_workspaces
                .forget(&self.options.home_directory, id)
        });
        if let Some(id) = edited_environment_id {
            self.invalidate_environment_probes();
            let availability_only = match (
                self.agent_runtimes.iter().find(|runtime| runtime.id == id),
                runtimes.iter().find(|runtime| runtime.id == id),
            ) {
                (Some(before), Some(after)) => {
                    let mut comparable = before.clone();
                    comparable.enabled = after.enabled;
                    comparable.eq(after)
                }
                _ => false,
            };
            if !availability_only {
                self.environment_health.borrow_mut().remove(id);
            }
        }
        self.agent_runtimes = runtimes;
        self.workspace_target_generations = workspace_target_generations;
        self.agent_harnesses = harnesses;
        self.runtime_instances = instances;
        self.gateways = gateways;
        for id in changed_resource_sources {
            self.invalidate_resource_sources(&id);
        }
        if !changed_instances.is_empty() {
            // Targets and their native resource locations are part of the library.
            self.data_changes
                .publish(velune_application_api::DataTopic::ResourceLibrary);
        }
        self.reconcile_mcp_bridges();
        self.resource_sync_due.extend(
            self.resource_bindings
                .iter()
                .filter(|b| {
                    b.template_id == velune_application_api::VELUNE_MCP_RESOURCE_ID
                        && changed_instances.contains(&b.runtime_id)
                })
                .map(|b| b.runtime_id.clone()),
        );
        self.advance_executable_config(&changed_instances);
        self.retry_detached_turns_after_runtime_change(&changed_instances);
        let credential_cleanup = if new_bearer.is_none() {
            credential_scope_change.map_or(Ok(()), |id| self.remove_environment_bearer(id))
        } else {
            Ok(())
        };

        let mut changed_sources = BTreeSet::new();
        for (id, old_source) in previous_sources {
            let current = self
                .resolve_runtime_address(&id)
                .configured_instance()
                .ok()
                .filter(|r| self.runtime_availability_for(r).execution_enabled)
                .and_then(|r| self.runtime_source_key(r).ok());
            if current.is_none() || current != old_source {
                self.discard_runtime_source_caches(&id);
                self.forget_history_failure(&id);
                changed_sources.insert(id);
            }
        }
        for id in &changed_instances {
            self.invalidate_model_catalog(id);
        }
        for id in &changed_executions {
            self.acp_capability_cache.borrow_mut().remove(id);
        }
        let update = self.refresh_runtime_sessions(&changed_sources, &changed_executions);
        let cleanup = credential_cleanup
            .map_err(|error| format!("运行环境目录已写入，但旧凭据未能清理：{error}"))
            .and_then(|()| {
                workspace_cleanup
                    .map_err(|error| format!("运行环境目录已写入，但旧工作区书签未能清理：{error}"))
            })
            .map_err(|message| {
                environment_control_unavailable("runtime_environment_catalog_committed", message)
            });
        Ok(RuntimeCatalogCommit {
            completion: cleanup.and(update),
        })
    }
}
