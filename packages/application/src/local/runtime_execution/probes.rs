use super::*;

impl CoreRuntime {
    pub(in crate::local) fn prepare_environment_probe(
        &self,
        id: &str,
        draft: Option<velune_application_api::AgentRuntime>,
    ) -> Result<EnvironmentProbe, RuntimeError> {
        let saved = draft.is_none();
        let runtime = if let Some(runtime) = draft {
            self.validate_runtime_draft(&runtime)?;
            runtime
        } else {
            self.read_agent_runtime(id)?
        };
        crate::local::runtime_environment::require_environment_enabled(&runtime)?;
        let (target, remote_resources) = environment_target(runtime.spec.clone());
        let startup = if saved {
            self.cage_startup_observation(&target)
        } else {
            CageStartupObservation::None
        };
        let credential_source = (saved && matches!(target, ExecutionTarget::CloudflareSandbox(_)))
            .then(|| (self.options.home_directory.clone(), runtime));
        let resources = if target.is_local() {
            Some(self.options.resources_directory.clone())
        } else {
            remote_resources.map(PathBuf::from)
        };
        Ok(EnvironmentProbe {
            credential_source,
            target,
            resources,
            startup,
            key: EnvironmentProbeKey {
                runtime_id: id.into(),
                saved_generation: saved.then(|| self.environment_probe_generation.get()),
            },
        })
    }

    pub(in crate::local) fn validate_runtime_draft(
        &self,
        runtime: &velune_application_api::AgentRuntime,
    ) -> Result<(), RuntimeError> {
        if super::super::cohub_agents::is_derived_record_id(&runtime.id)
            && !self
                .agent_runtimes
                .iter()
                .any(|saved| saved.id == runtime.id)
        {
            return Err(super::super::cohub_agents::derived_record_error());
        }
        if runtime.built_in {
            return Err(RuntimeError::invalid("内置运行环境不支持草稿探测"));
        }
        crate::runtime_catalog::validate_runtime_catalog(std::slice::from_ref(runtime), &[])?;
        Ok(())
    }

    pub(in crate::local) fn finish_environment_probe(
        &self,
        outcome: &EnvironmentProbeOutcome,
    ) -> Result<(), Failure> {
        if let Some(generation) = outcome.saved_generation {
            if self.environment_probe_generation.get() != generation {
                return Err(Failure::new(
                    velune_application_api::FailureClass::Stale,
                    "运行环境已变化，请重新检测",
                ));
            }
            self.environment_health.borrow_mut().insert(
                outcome.report.runtime_id.clone(),
                outcome.report.health.clone(),
            );
            if let Some((target, directory)) = &outcome.ssh_default_resources {
                match directory {
                    Some(path) => self.observe_remote_resources(target, None, path),
                    None => self.forget_remote_resources(target),
                }
            }
        }
        Ok(())
    }

    pub(crate) fn runtime_is_local(&self, runtime_id: &str) -> Result<bool, RuntimeError> {
        Ok(self
            .resolve_runtime_execution(
                self.resolve_runtime_address(runtime_id)
                    .configured_instance()?,
            )?
            .target
            .is_local())
    }
}

impl EnvironmentProbe {
    pub(in crate::local) fn run(
        mut self,
        budget: &ProbeBudget,
    ) -> Result<EnvironmentProbeOutcome, RuntimeError> {
        if let (Some((home, runtime)), ExecutionTarget::CloudflareSandbox(target)) =
            (self.credential_source, &mut self.target)
        {
            *target =
                target
                    .clone()
                    .with_auth_token(runtime_environment_auth::load_environment_bearer(
                        &home, &runtime,
                    )?);
        }
        let (mut health, directory) = if self.startup == CageStartupObservation::Starting {
            (
                super::super::runtime_environment::cage_starting_health(&self.target),
                None,
            )
        } else {
            self.target
                .probe_environment_with_resolved_resources(self.resources.as_deref(), budget)
        };
        if let CageStartupObservation::Failed(reason) = self.startup {
            health.cage_agent =
                velune_agent_runtime::execution::RuntimeHealthCheck::Unavailable { reason };
        }
        Ok(EnvironmentProbeOutcome {
            saved_generation: self.key.saved_generation,
            report: velune_application_api::RuntimeProbeReport {
                has_auth_token: self.target.has_auth_token(),
                runtime_id: self.key.runtime_id,
                health: project_health(health),
            },
            ssh_default_resources: (self.resources.is_none()
                && matches!(self.target, ExecutionTarget::Ssh(_)))
            .then_some((self.target, directory)),
        })
    }

    pub(crate) fn can_share(&self, other: &Self) -> bool {
        self.key == other.key
            && self.target == other.target
            && self.resources == other.resources
            && (self.startup == CageStartupObservation::Starting)
                == (other.startup == CageStartupObservation::Starting)
    }
}

impl EnvironmentProbeOutcome {
    pub(in crate::local) fn into_response(self) -> crate::Response {
        if self.saved_generation.is_some() {
            crate::Response::ProbeAgentRuntime(self.report)
        } else {
            crate::Response::ProbeAgentRuntimeDraft(self.report)
        }
    }
}

pub(in crate::local) fn driver_action(
    action: velune_application_api::RuntimeLifecycleAction,
) -> velune_agent_runtime::execution::RuntimeLifecycleAction {
    use velune_agent_runtime::execution::RuntimeLifecycleAction as Driver;
    use velune_application_api::RuntimeLifecycleAction as Api;
    match action {
        Api::Start => Driver::Start,
        Api::Stop => Driver::Stop,
        Api::Restart => Driver::Restart,
    }
}

pub(in crate::local) fn project_lifecycle_state(
    state: velune_agent_runtime::execution::RuntimeLifecycleState,
) -> velune_application_api::RuntimeLifecycleState {
    use velune_agent_runtime::execution::RuntimeLifecycleState as Driver;
    use velune_application_api::RuntimeLifecycleState as Api;
    match state {
        Driver::Running => Api::Running,
        Driver::Stopped => Api::Stopped,
        Driver::Starting => Api::Starting,
        Driver::Stopping => Api::Stopping,
        Driver::Unknown => Api::Unknown,
        Driver::Hibernated => Api::Hibernated,
    }
}

pub(in crate::local) fn project_compute_profile(
    compute: velune_agent_runtime::execution::RuntimeComputeProfile,
) -> velune_application_api::RuntimeComputeProfile {
    velune_application_api::RuntimeComputeProfile {
        instance_type: compute.instance_type,
        cpu_cores: compute.cpu_cores,
        memory_mib: compute.memory_mib,
        disk_gib: compute.disk_gib,
    }
}

pub(in crate::local) fn project_health(
    health: velune_agent_runtime::execution::RuntimeHealth,
) -> velune_application_api::runtime_catalog::RuntimeHealth {
    use velune_agent_runtime::execution as driver;
    use velune_application_api::runtime_catalog as api;
    let project_check = |check| match check {
        driver::RuntimeHealthCheck::Available => api::RuntimeHealthCheck::Available,
        driver::RuntimeHealthCheck::Unavailable { reason } => {
            api::RuntimeHealthCheck::Unavailable { reason }
        }
        driver::RuntimeHealthCheck::Unknown { reason } => {
            api::RuntimeHealthCheck::Unknown { reason }
        }
        driver::RuntimeHealthCheck::Unsupported { reason } => {
            api::RuntimeHealthCheck::Unsupported { reason }
        }
    };
    api::RuntimeHealth {
        lifecycle_state: project_lifecycle_state(health.lifecycle_state),
        compute_profile: health.compute_profile.map(project_compute_profile),
        capabilities: project_capabilities(health.capabilities),
        connection: project_check(health.connection),
        bootstrap: project_check(health.bootstrap),
        resources: project_check(health.resources),
        cage_agent: project_check(health.cage_agent),
        cage_status: health.cage_status.map(|status| api::CageEnvironmentStatus {
            ready: status.ready,
            vm_running: status.vm_running,
            network_open: status.network_open,
        }),
    }
}

pub(in crate::local) fn project_capabilities(
    capabilities: velune_agent_runtime::execution::RuntimeCapabilities,
) -> velune_application_api::RuntimeCapabilitiesSummary {
    use velune_agent_runtime::execution as driver;
    use velune_application_api::runtime_catalog as api;
    api::RuntimeCapabilitiesSummary {
        hosting_mode: match capabilities.hosting_mode {
            driver::RuntimeHostingMode::OpenHost => api::RuntimeHostingMode::OpenHost,
            driver::RuntimeHostingMode::CoupledCloud => api::RuntimeHostingMode::CoupledCloud,
        },
        supports_proxy: capabilities.supports_proxy,
        supports_timezone: capabilities.supports_timezone,
        supports_locale: capabilities.supports_locale,
        resize_compute: capabilities.resize_compute,
        interactive_stdio: capabilities.interactive_stdio,
        restart_environment: capabilities.restart_environment,

        process_execution: capabilities.process_execution,
        native_file_access: capabilities.native_file_access,
        workspace_paths: match capabilities.workspace_paths {
            driver::WorkspacePaths::Host => api::WorkspacePaths::Host,
            driver::WorkspacePaths::Posix => api::WorkspacePaths::Posix,
        },
        probe_environment: capabilities.probe_environment,
        start_environment: capabilities.start_environment,
        stop_environment: capabilities.stop_environment,
        environment_to_host_loopback: match capabilities.environment_to_host_loopback {
            driver::EnvironmentToHostLoopback::Direct => api::EnvironmentToHostLoopback::Direct,
            driver::EnvironmentToHostLoopback::ReverseTunnel => {
                api::EnvironmentToHostLoopback::ReverseTunnel
            }
            driver::EnvironmentToHostLoopback::Unsupported => {
                api::EnvironmentToHostLoopback::Unsupported
            }
        },
        host_to_environment_ports: match capabilities.host_to_environment_ports {
            driver::HostToEnvironmentPorts::Direct => api::HostToEnvironmentPorts::Direct,
            driver::HostToEnvironmentPorts::Unsupported => api::HostToEnvironmentPorts::Unsupported,
        },
        external_activity_observation: capabilities.external_activity_observation,
    }
}
