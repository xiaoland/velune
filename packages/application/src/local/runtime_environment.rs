use super::runtime_environment_auth::CredentialTarget;
use super::runtime_workspaces::WorkspaceTargetIdentity;
use super::*;
use crate::{
    config::{
        AgentHarness, AgentRuntime, HarnessRuntimeBinding, LOCAL_RUNTIME_ID, RuntimeEnvironmentSpec,
    },
    runtime_catalog::{
        bind_legacy, driver_environment_settings, local_runtime, project_instance, resolve_binding,
        validate_runtime_catalog,
    },
};
use velune_agent_runtime::{execution as driver, probe::ProbeBudget};
use velune_application_api::runtime_catalog as api;

pub(crate) fn require_environment_enabled(
    runtime: &crate::AgentRuntime,
) -> Result<(), crate::Failure> {
    if runtime.enabled {
        return Ok(());
    }
    Err(crate::Failure::new(
        crate::FailureClass::Unavailable,
        format!("运行环境「{}」已停用，请先启用", runtime.name),
    ))
}

mod catalog;

pub(super) struct RuntimeCatalogCommit {
    pub(super) completion: Result<crate::RuntimeUpdate, RuntimeError>,
}

pub(crate) struct EnvironmentStopped {
    id: String,
    generation: reaping::CloseGeneration,
    target: driver::ExecutionTarget,
    affected: BTreeSet<String>,
    result: Result<driver::RuntimeHealth, driver::Error>,
}

pub(crate) struct RuntimeSummariesRead {
    home: PathBuf,
    runtimes: Vec<(AgentRuntime, Option<api::RuntimeHealth>)>,
    cohub: Vec<api::AgentRuntimeSummary>,
}

impl CoreRuntime {
    pub(crate) fn runtime_availability_for(
        &self,
        runtime: &RuntimeInstance,
    ) -> crate::RuntimeExecutionAvailability {
        let environment_enabled = self
            .agent_harnesses
            .iter()
            .find(|harness| harness.id == runtime.id)
            .and_then(bound_runtime_id)
            .and_then(|runtime_id| self.read_agent_runtime(runtime_id).ok())
            .is_none_or(|environment| environment.enabled);
        velune_application_api::runtime_execution_availability(runtime.enabled, environment_enabled)
    }

    pub(crate) fn runtime_execution_enabled(&self, runtime: &RuntimeInstance) -> bool {
        self.runtime_availability_for(runtime).execution_enabled
    }

    pub(crate) fn runtime_availability_map(
        &self,
    ) -> HashMap<String, crate::RuntimeExecutionAvailability> {
        self.public_runtime_instances()
            .iter()
            .map(|runtime| (runtime.id.clone(), self.runtime_availability_for(runtime)))
            .collect()
    }
}

impl RuntimeSummariesRead {
    pub(crate) fn read(self) -> Vec<api::AgentRuntimeSummary> {
        self.runtimes
            .into_iter()
            .map(|(runtime, health)| {
                let auth = runtime_environment_auth::observe_environment_auth(&self.home, &runtime);
                let kind = runtime.spec.kind();
                let (target, _) = runtime_execution::environment_target(runtime.spec);
                let filesystem = target.target_identity_key();
                let capabilities = health
                    .as_ref()
                    .map(|health| health.capabilities)
                    .unwrap_or_else(|| {
                        runtime_execution::project_capabilities(target.capabilities())
                    });
                api::AgentRuntimeSummary {
                    id: runtime.id,
                    name: runtime.name,
                    kind,
                    filesystem: Some(filesystem),
                    built_in: runtime.built_in,
                    capabilities,
                    health,
                    auth,
                    enabled: runtime.enabled,
                }
            })
            .chain(self.cohub)
            .collect()
    }
}

pub(crate) struct RuntimeViewRead {
    home: PathBuf,
    runtime: AgentRuntime,
}

impl RuntimeViewRead {
    pub(crate) fn read(self) -> Result<api::AgentRuntimeView, RuntimeError> {
        let auth = runtime_environment_auth::observe_environment_auth(&self.home, &self.runtime);
        Ok(api::AgentRuntimeView {
            configuration_reconciliation: cloudflare_configuration::cloud_configuration_state(
                &self.home,
                &self.runtime,
            )?,
            runtime: self.runtime,
            auth,
        })
    }
}

impl CoreRuntime {
    pub(crate) fn pending_environment_stop(&self, id: &str) -> Option<reaping::CloseGeneration> {
        self.stopping_environments.get(id).copied()
    }

    pub(crate) fn prepare_environment_stop(
        &mut self,
        id: String,
        action: api::RuntimeLifecycleAction,
    ) -> Result<impl FnOnce() -> EnvironmentStopped + Send + use<>, RuntimeError> {
        let (target, resources) =
            self.authenticated_environment_target(&self.read_agent_runtime(&id)?)?;
        let mut affected = self.lifecycle_environment_ids(&target);
        affected.insert(id.clone());
        self.ensure_environment_can_interrupt(&target, &affected)?;
        self.invalidate_environment_probes();
        self.environment_health
            .borrow_mut()
            .retain(|id, _| !affected.contains(id));
        let generation = self
            .execution_workers
            .reaper
            .as_ref()
            .ok_or(RuntimeError::busy())?
            .next_generation();
        self.stopping_environments
            .extend(affected.iter().cloned().map(|id| (id, generation)));
        Ok(move || {
            let budget = ProbeBudget::new(std::time::Duration::from_secs(10));
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                target.lifecycle(
                    runtime_execution::driver_action(action),
                    resources.as_deref().map(Path::new),
                    &budget,
                )
            }))
            .unwrap_or_else(|_| {
                Err(driver::Error::Execution {
                    code: "runtime_operation_indeterminate",
                    detail: "运行环境关闭工作异常终止，结果未确认".into(),
                })
            });
            EnvironmentStopped {
                id,
                generation,
                target,
                affected,
                result,
            }
        })
    }

    pub(crate) fn finish_environment_stop(
        &mut self,
        stopped: EnvironmentStopped,
    ) -> Result<api::RuntimeProbeReport, RuntimeError> {
        let EnvironmentStopped {
            id,
            generation,
            target,
            affected,
            result,
        } = stopped;
        if self.stopping_environments.get(&id) != Some(&generation) {
            return Err(RuntimeError::operation_indeterminate(
                "运行环境关闭回执已过期",
            ));
        }
        self.stopping_environments
            .retain(|id, pending| *pending != generation || !affected.contains(id));
        self.apply_environment_lifecycle(&id, &target, &affected, true, result)
    }

    fn ensure_environment_can_interrupt(
        &self,
        target: &driver::ExecutionTarget,
        affected: &BTreeSet<String>,
    ) -> Result<(), RuntimeError> {
        if self.environment_in_use(affected) {
            return Err(RuntimeError::busy());
        }
        if self.cage_startup_pending(target) {
            return Err(RuntimeError::invalid("Cage 正在启动，请先检测启动结果"));
        }
        Ok(())
    }

    pub(super) fn environment_interrupt_blocked(&self, id: &str) -> bool {
        self.read_agent_runtime(id).is_ok_and(|environment| {
            let (target, _) = runtime_execution::environment_target(environment.spec);
            let mut affected = self.lifecycle_environment_ids(&target);
            affected.insert(id.into());
            self.environment_in_use(&affected) || self.cage_startup_pending(&target)
        })
    }

    fn cage_startup_pending(&self, target: &driver::ExecutionTarget) -> bool {
        cage_controller_binary(target).is_some_and(|binary| {
            self.cage_startups
                .borrow_mut()
                .get_mut(binary)
                .is_some_and(driver::CageStartup::pending)
        })
    }

    fn environment_in_use(&self, affected: &BTreeSet<String>) -> bool {
        affected
            .iter()
            .any(|id| self.stopping_environments.contains_key(id))
            || self.agent_harnesses.iter().any(|harness| {
                bound_runtime_id(harness).is_some_and(|id| affected.contains(id))
                    && self.runtime_in_use(&harness.id)
            })
    }

    pub fn list_agent_runtimes(&self) -> Vec<AgentRuntime> {
        let built_in = self
            .agent_runtimes
            .iter()
            .find(|env| env.id == LOCAL_RUNTIME_ID)
            .cloned()
            .unwrap_or_else(local_runtime);
        std::iter::once(built_in)
            .chain(
                self.agent_runtimes
                    .iter()
                    .filter(|env| env.id != LOCAL_RUNTIME_ID)
                    .cloned(),
            )
            .collect()
    }

    pub(crate) fn capture_agent_runtime_summaries(&self) -> RuntimeSummariesRead {
        let health = self.environment_health.borrow();
        RuntimeSummariesRead {
            home: self.options.home_directory.clone(),
            runtimes: self
                .list_agent_runtimes()
                .into_iter()
                .map(|runtime| {
                    let health = health.get(&runtime.id).cloned();
                    (runtime, health)
                })
                .collect(),
            cohub: self.cohub_environment_summaries().into_iter().collect(),
        }
    }

    pub(crate) fn capture_agent_runtime_view(
        &self,
        id: &str,
    ) -> Result<RuntimeViewRead, RuntimeError> {
        Ok(RuntimeViewRead {
            home: self.options.home_directory.clone(),
            runtime: self.read_agent_runtime(id)?,
        })
    }

    pub(crate) fn agent_harness_catalog(&self) -> api::AgentHarnessCatalog {
        api::AgentHarnessCatalog {
            harnesses: self
                .agent_harnesses
                .iter()
                .map(|harness| {
                    let mut summary = api::AgentHarnessSummary::from(harness);
                    summary.execution_enabled = self
                        .runtime_instances
                        .iter()
                        .find(|instance| instance.id == harness.id)
                        .map_or(harness.enabled, |instance| {
                            self.runtime_execution_enabled(instance)
                        });
                    summary
                        .settings
                        .remove(velune_application_api::COHUB_RUNTIME_AGENTS_SETTING);
                    summary
                })
                .chain(self.cohub_harness_summaries())
                .collect(),
            harness_types: runtime_types(),
        }
    }

    pub(crate) fn save_agent_harness(
        &mut self,
        input: api::AgentHarnessInput,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        let api::AgentHarnessInput {
            id,
            name,
            enabled,
            type_id,
            gateway_id,
            runtime_id,
            home,
            settings,
            launch,
        } = input;
        let mut runtime = RuntimeInstance {
            id,
            name,
            enabled,
            type_id,
            gateway_id,
            settings,
        };
        if runtime.settings.contains_key(ACP_LAUNCH_SETTING) {
            return Err(RuntimeError::invalid("请通过 ACP 启动配置字段提供启动参数"));
        }
        if let Some(launch) = launch {
            runtime.set_acp_launch(launch)?;
        }
        self.upsert_agent_harness(AgentHarness {
            id: runtime.id,
            name: runtime.name,
            enabled: runtime.enabled,
            type_id: runtime.type_id,
            gateway_id: runtime.gateway_id,
            runtime_binding: HarnessRuntimeBinding::Bound { runtime_id, home },
            legacy_execution_raw: None,
            settings: runtime.settings,
        })
    }

    pub fn read_agent_runtime(&self, id: &str) -> Result<AgentRuntime, RuntimeError> {
        self.agent_runtimes
            .iter()
            .find(|env| env.id == id)
            .cloned()
            .or_else(|| (id == LOCAL_RUNTIME_ID).then(local_runtime))
            .ok_or_else(|| {
                if cohub_agents::is_derived_record_id(id) {
                    cohub_agents::derived_record_error()
                } else {
                    RuntimeError::not_found("运行环境", id)
                }
            })
    }

    pub fn list_agent_harnesses(&self) -> Vec<AgentHarness> {
        self.agent_harnesses.clone()
    }

    pub fn configure_agent_runtime(
        &mut self,
        id: &str,
        settings: api::RuntimeEnvironmentSettings,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        let mut environment = self.read_agent_runtime(id)?;
        require_environment_enabled(&environment)?;
        let driver_settings = driver_environment_settings(&settings);
        driver_settings
            .validate()
            .map_err(|error| RuntimeError::invalid_message(error.to_string()))?;
        let (target, _) = self.authenticated_environment_target(&environment)?;
        if settings.compute_profile.is_some() && !target.capabilities().resize_compute {
            return Err(RuntimeError::unsupported("此环境不支持调整计算规格".into()));
        }
        if matches!(target, driver::ExecutionTarget::CloudflareSandbox(_)) {
            return self.begin_cloud_configuration(environment, target, settings);
        }
        environment.environment_settings = settings;
        self.upsert_agent_runtime(environment)
    }

    pub fn control_agent_runtime_lifecycle(
        &mut self,
        id: &str,
        action: api::RuntimeLifecycleAction,
    ) -> Result<api::RuntimeProbeReport, RuntimeError> {
        let environment = self.read_agent_runtime(id)?;
        if action != api::RuntimeLifecycleAction::Stop {
            require_environment_enabled(&environment)?;
        }
        let (target, resources) = self.authenticated_environment_target(&environment)?;
        let affected = self.lifecycle_environment_ids(&target);
        let interrupts = action != api::RuntimeLifecycleAction::Start;
        if interrupts {
            self.ensure_environment_can_interrupt(&target, &affected)?;
        } else if affected
            .iter()
            .any(|id| self.stopping_environments.contains_key(id))
        {
            return Err(RuntimeError::busy());
        }
        let budget = ProbeBudget::new(std::time::Duration::from_secs(10));
        self.invalidate_environment_probes();
        self.environment_health
            .borrow_mut()
            .retain(|id, _| !affected.contains(id));
        let result = if let (
            api::RuntimeLifecycleAction::Start,
            driver::ExecutionTarget::ClaudeCageLocal(cage),
        ) = (action, &target)
        {
            if let std::collections::btree_map::Entry::Vacant(job) =
                self.cage_startups.borrow_mut().entry(cage.binary.clone())
            {
                job.insert(
                    cage.start(self.owner_waker(OwnerEvent::Sessions))
                        .map_err(runtime_control_error)?,
                );
            }
            Ok(cage_starting_health(&target))
        } else {
            target.lifecycle(
                runtime_execution::driver_action(action),
                resources.as_deref().map(Path::new),
                &budget,
            )
        };
        self.apply_environment_lifecycle(id, &target, &affected, interrupts, result)
    }

    fn apply_environment_lifecycle(
        &mut self,
        id: &str,
        target: &driver::ExecutionTarget,
        affected: &BTreeSet<String>,
        interrupts: bool,
        result: Result<driver::RuntimeHealth, driver::Error>,
    ) -> Result<api::RuntimeProbeReport, RuntimeError> {
        if interrupts
            && !result
                .as_ref()
                .is_err_and(|error| error.code() == "unsupported")
        {
            for environment_id in affected {
                let (affected_target, _) = runtime_execution::environment_target(
                    self.read_agent_runtime(environment_id)?.spec,
                );
                self.forget_remote_resources(&affected_target);
            }
            self.refresh_environment_execution(affected)?;
        }
        let health = runtime_execution::project_health(result.map_err(runtime_control_error)?);
        self.environment_health
            .borrow_mut()
            .insert(id.into(), health.clone());
        Ok(api::RuntimeProbeReport {
            has_auth_token: target.has_auth_token(),
            runtime_id: id.into(),
            health,
        })
    }

    pub(super) fn cage_startup_observation(
        &self,
        target: &driver::ExecutionTarget,
    ) -> runtime_execution::CageStartupObservation {
        use runtime_execution::CageStartupObservation as Observation;
        let Some(binary) = cage_controller_binary(target) else {
            return Observation::None;
        };
        let mut jobs = self.cage_startups.borrow_mut();
        let Some(job) = jobs.get_mut(binary) else {
            return Observation::None;
        };
        let Some(outcome) = job.poll() else {
            return Observation::Starting;
        };
        jobs.remove(binary);
        drop(jobs);
        self.invalidate_environment_probes();
        match outcome {
            Ok(()) => {
                let affected = self.lifecycle_environment_ids(target);
                for harness in &self.agent_harnesses {
                    if bound_runtime_id(harness).is_some_and(|id| affected.contains(id)) {
                        self.invalidate_runtime_caches(&harness.id);
                        self.acp_capability_cache.borrow_mut().remove(&harness.id);
                    }
                }
                Observation::None
            }
            Err(error) => Observation::Failed(error.to_string()),
        }
    }

    pub(super) fn invalidate_environment_probes(&self) {
        self.environment_probe_generation
            .set(self.environment_probe_generation.get().wrapping_add(1));
    }

    pub fn upsert_agent_runtime(
        &mut self,
        environment: AgentRuntime,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        self.save_agent_runtime(environment, None)
    }

    pub(super) fn save_agent_runtime(
        &mut self,
        environment: AgentRuntime,
        new_bearer: Option<&str>,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        self.save_agent_runtime_entry(environment, new_bearer, false)?
            .completion
    }

    pub(super) fn save_agent_runtime_entry(
        &mut self,
        environment: AgentRuntime,
        new_bearer: Option<&str>,
        replaying_configuration: bool,
    ) -> Result<RuntimeCatalogCommit, RuntimeError> {
        if self.stopping_environments.contains_key(&environment.id) {
            return Err(RuntimeError::busy());
        }
        if environment.id == LOCAL_RUNTIME_ID && environment.name != local_runtime().name {
            return Err(RuntimeError::invalid("内置 local 运行环境的名称不能修改"));
        }
        if matches!(
            environment.spec,
            RuntimeEnvironmentSpec::CohubRuntime { .. }
        ) || (!self
            .agent_runtimes
            .iter()
            .any(|saved| saved.id == environment.id)
            && cohub_agents::is_derived_record_id(&environment.id))
        {
            return Err(cohub_agents::derived_record_error());
        }
        let mut runtimes = self.agent_runtimes.clone();
        let id = environment.id.clone();
        if let Some(existing) = runtimes.iter_mut().find(|item| item.id == id) {
            *existing = environment;
        } else {
            runtimes.push(environment);
        }
        for harness in self.agent_harnesses.iter().filter(|h| bound_to(h, &id)) {
            self.validate_bound_harness(&runtimes, harness)?;
        }
        self.commit_catalog(
            runtimes,
            self.agent_harnesses.clone(),
            Some(&id),
            new_bearer,
            replaying_configuration,
        )
    }

    pub fn has_agent_runtime_bearer(&self, id: &str) -> Result<bool, RuntimeError> {
        Ok(self
            .load_environment_bearer(&self.read_agent_runtime(id)?)?
            .is_some())
    }

    pub fn set_agent_runtime_bearer(&mut self, id: &str, token: &str) -> Result<(), RuntimeError> {
        let environment = self.read_agent_runtime(id)?;
        self.store_environment_bearer(&environment, token)?;
        self.invalidate_environment_probes();
        self.environment_health.borrow_mut().remove(id);
        self.invalidate_environment_resource_sources(id);
        self.refresh_environment_execution(&BTreeSet::from([id.to_owned()]))
    }

    pub fn clear_agent_runtime_bearer(&mut self, id: &str) -> Result<(), RuntimeError> {
        let environment = self.read_agent_runtime(id)?;
        if CredentialTarget::for_spec(&environment.spec).is_none() {
            return Err(RuntimeError::unsupported(
                "此运行环境不使用 Bearer 凭据".into(),
            ));
        }
        self.remove_environment_bearer(id)?;
        self.invalidate_environment_probes();
        self.environment_health.borrow_mut().remove(id);
        self.invalidate_environment_resource_sources(id);
        self.refresh_environment_execution(&BTreeSet::from([id.to_owned()]))
    }

    fn invalidate_environment_resource_sources(&self, id: &str) {
        for harness in &self.agent_harnesses {
            if bound_runtime_id(harness) == Some(id) {
                self.invalidate_resource_sources(&harness.id);
                self.invalidate_model_catalog(&harness.id);
            }
        }
    }

    pub(super) fn lifecycle_environment_ids(
        &self,
        target: &driver::ExecutionTarget,
    ) -> BTreeSet<String> {
        let identity = target.target_identity_key();
        self.list_agent_runtimes()
            .into_iter()
            .filter_map(|environment| {
                let (other, _) = runtime_execution::environment_target(environment.spec);
                let same_cage = cage_controller_binary(target)
                    .is_some_and(|binary| cage_controller_binary(&other) == Some(binary));
                (other.target_identity_key() == identity || same_cage).then_some(environment.id)
            })
            .collect()
    }

    fn refresh_environment_execution(
        &mut self,
        environments: &BTreeSet<String>,
    ) -> Result<(), RuntimeError> {
        let bound: BTreeSet<String> = self
            .agent_harnesses
            .iter()
            .filter(|harness| bound_runtime_id(harness).is_some_and(|id| environments.contains(id)))
            .map(|harness| harness.id.clone())
            .collect();
        for harness_id in &bound {
            self.invalidate_runtime_caches(harness_id);
            self.acp_capability_cache.borrow_mut().remove(harness_id);
        }
        self.advance_executable_config(&bound);
        self.refresh_runtime_sessions(&BTreeSet::new(), &bound)?;
        Ok(())
    }

    pub fn delete_agent_runtime(&mut self, id: &str) -> Result<crate::RuntimeUpdate, RuntimeError> {
        if self.stopping_environments.contains_key(id) {
            return Err(RuntimeError::busy());
        }
        if id == LOCAL_RUNTIME_ID {
            return Err(RuntimeError::invalid("内置 local 运行环境不能删除"));
        }
        self.read_agent_runtime(id)?;
        let used: Vec<_> = self
            .agent_harnesses
            .iter()
            .filter(|h| bound_to(h, id))
            .map(|h| format!("{} ({})", h.name, h.id))
            .collect();
        if !used.is_empty() {
            return Err(RuntimeError::invalid_message(format!(
                "运行环境仍由以下代理使用：{}",
                used.join("、")
            )));
        }
        let mut runtimes = self.agent_runtimes.clone();
        runtimes.retain(|env| env.id != id);
        self.publish_catalog(runtimes, self.agent_harnesses.clone(), Some(id), None)
    }
}

pub(super) fn bound_to(harness: &AgentHarness, id: &str) -> bool {
    bound_runtime_id(harness) == Some(id)
}

pub(super) fn bound_runtime_id(harness: &AgentHarness) -> Option<&str> {
    match &harness.runtime_binding {
        HarnessRuntimeBinding::Bound { runtime_id, .. } => Some(runtime_id),
        HarnessRuntimeBinding::LegacyUnresolved { .. } => None,
    }
}

pub(super) fn cage_starting_health(target: &driver::ExecutionTarget) -> driver::RuntimeHealth {
    let mut health = target.unobserved_health();
    health.lifecycle_state = driver::RuntimeLifecycleState::Starting;
    health.cage_agent = driver::RuntimeHealthCheck::Unknown {
        reason: "正在启动 Cage".into(),
    };
    health
}

fn cage_controller_binary(target: &driver::ExecutionTarget) -> Option<&Path> {
    match target {
        driver::ExecutionTarget::ClaudeCageLocal(cage) => Some(&cage.binary),
        driver::ExecutionTarget::ClaudeCage(cage) if cage.profile_or_instance.is_none() => {
            cage.cage_binary.as_deref()
        }
        _ => None,
    }
}

fn runtime_control_error(error: driver::Error) -> RuntimeError {
    match error.code() {
        "unsupported" => RuntimeError::unsupported(error.to_string()),
        "accepted_status_unavailable" => environment_control_unavailable(
            "runtime_environment_lifecycle_accepted",
            format!("运行环境已接受操作，请重新探测运行环境状态：{error}"),
        ),
        "timeout" | "transport" | "cancelled" | "invalid_response" | "body_limit"
        | "output_limit" => environment_control_unavailable(
            "runtime_operation_indeterminate",
            format!("运行环境操作结果不确定，请先探测运行环境状态：{error}"),
        ),
        _ => RuntimeError::context("运行环境控制请求失败", error),
    }
}

pub(super) fn environment_control_unavailable(code: &str, message: String) -> RuntimeError {
    let mut failure = crate::Failure::new(crate::FailureClass::Unavailable, message);
    failure.code = code.into();
    failure.into()
}

impl crate::Application {
    pub fn list_agent_runtimes(&self) -> Vec<AgentRuntime> {
        self.runtime.list_agent_runtimes()
    }

    pub fn read_agent_runtime(&self, id: &str) -> Result<AgentRuntime, RuntimeError> {
        self.runtime.read_agent_runtime(id)
    }

    pub fn probe_agent_runtime(
        &self,
        id: &str,
    ) -> Result<velune_application_api::runtime_catalog::RuntimeProbeReport, RuntimeError> {
        self.runtime.probe_agent_runtime(id)
    }

    pub fn upsert_agent_runtime(
        &mut self,
        environment: AgentRuntime,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        self.runtime.upsert_agent_runtime(environment)
    }

    pub fn delete_agent_runtime(&mut self, id: &str) -> Result<crate::RuntimeUpdate, RuntimeError> {
        self.runtime.delete_agent_runtime(id)
    }

    pub fn configure_agent_runtime(
        &mut self,
        id: &str,
        settings: api::RuntimeEnvironmentSettings,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        self.runtime.configure_agent_runtime(id, settings)
    }

    pub fn control_agent_runtime_lifecycle(
        &mut self,
        id: &str,
        action: api::RuntimeLifecycleAction,
    ) -> Result<api::RuntimeProbeReport, RuntimeError> {
        self.runtime.control_agent_runtime_lifecycle(id, action)
    }

    pub fn has_agent_runtime_bearer(&self, id: &str) -> Result<bool, RuntimeError> {
        self.runtime.has_agent_runtime_bearer(id)
    }

    pub fn set_agent_runtime_bearer(&mut self, id: &str, token: &str) -> Result<(), RuntimeError> {
        self.runtime.set_agent_runtime_bearer(id, token)
    }

    pub fn clear_agent_runtime_bearer(&mut self, id: &str) -> Result<(), RuntimeError> {
        self.runtime.clear_agent_runtime_bearer(id)
    }

    pub fn list_agent_harnesses(&self) -> Vec<AgentHarness> {
        self.runtime.list_agent_harnesses()
    }

    pub fn upsert_agent_harness(
        &mut self,
        harness: AgentHarness,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        self.runtime.upsert_agent_harness(harness)
    }

    pub fn delete_agent_harness(&mut self, id: &str) -> Result<crate::RuntimeUpdate, RuntimeError> {
        self.runtime.delete_agent_harness(id)
    }
}
