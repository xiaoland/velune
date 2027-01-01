use super::*;

#[uniffi::export]
impl VeluneApplication {
    pub fn runtime_discovery_hints(
        &self,
        user_home: String,
        overrides: std::collections::HashMap<String, String>,
    ) -> Result<Vec<RuntimeDiscoveryHint>, BindingError> {
        let overrides = overrides.into_iter().collect();
        request!(
            self,
            "runtime_discovery_hints",
            ReadRuntimeDiscoveryHints {
                user_home,
                overrides
            }
        )
    }
    pub fn discover_runtimes(
        &self,
        probes: Vec<RuntimeDiscoveryProbe>,
    ) -> Result<Vec<RuntimeDiscoveryCandidate>, BindingError> {
        request!(self, "discover_runtimes", DiscoverRuntimes { probes })
    }

    pub fn read_harness_executable_health(
        &self,
    ) -> Result<velune_application_api::HarnessExecutableHealthMap, BindingError> {
        request!(
            self,
            "read_harness_executable_health",
            ReadHarnessExecutableHealth
        )
    }

    pub fn redetect_runtime_executable(
        &self,
        runtime: RuntimeInstance,
        field: velune_application_api::ExecutableField,
    ) -> Result<Vec<velune_application_api::ExecutableCandidate>, BindingError> {
        request!(
            self,
            "redetect_runtime_executable",
            RedetectRuntimeExecutable { runtime, field }
        )
    }

    pub fn discover_agent_harnesses(
        &self,
        runtime_id: String,
    ) -> Result<Vec<HarnessDiscoveryCandidate>, BindingError> {
        request!(
            self,
            "discover_agent_harnesses",
            DiscoverAgentHarnesses { runtime_id }
        )
    }

    pub fn upsert_runtime(&self, runtime: RuntimeInstance) -> Result<RuntimeUpdate, BindingError> {
        request!(self, "upsert_runtime", UpsertRuntime { runtime })
    }

    pub fn delete_runtime(&self, id: String) -> Result<RuntimeUpdate, BindingError> {
        request!(self, "delete_runtime", DeleteRuntime { id })
    }

    pub fn select_runtime(&self, id: String) -> Result<ConfigurationSnapshot, BindingError> {
        request!(self, "select_runtime", SelectRuntime { id })
    }

    pub fn list_agent_runtimes(&self) -> Result<Vec<AgentRuntimeSummary>, BindingError> {
        request!(self, "list_agent_runtimes", ListAgentRuntimes)
    }

    pub fn read_agent_runtime(&self, runtime_id: String) -> Result<AgentRuntimeView, BindingError> {
        request!(self, "read_agent_runtime", ReadAgentRuntime { runtime_id })
    }

    pub fn upsert_agent_runtime(
        &self,
        runtime: AgentRuntime,
    ) -> Result<RuntimeUpdate, BindingError> {
        request!(self, "upsert_agent_runtime", UpsertAgentRuntime { runtime })
    }

    pub fn delete_agent_runtime(&self, runtime_id: String) -> Result<RuntimeUpdate, BindingError> {
        request!(
            self,
            "delete_agent_runtime",
            DeleteAgentRuntime { runtime_id }
        )
    }

    pub fn identify_agent_runtime(
        &self,
        runtime_id: String,
        change: Option<velune_application_api::EnvironmentIdentityChange>,
    ) -> Result<String, BindingError> {
        request!(
            self,
            "identify_agent_runtime",
            IdentifyAgentRuntime { runtime_id, change }
        )
    }

    pub fn probe_agent_runtime(
        &self,
        runtime_id: String,
    ) -> Result<RuntimeProbeReport, BindingError> {
        request!(
            self,
            "probe_agent_runtime",
            ProbeAgentRuntime { runtime_id }
        )
    }

    pub fn probe_agent_runtime_draft(
        &self,
        runtime: AgentRuntime,
    ) -> Result<RuntimeProbeReport, BindingError> {
        request!(
            self,
            "probe_agent_runtime_draft",
            ProbeAgentRuntimeDraft { runtime }
        )
    }

    pub fn probe_agent_runtime_draft_with_credential(
        &self,
        runtime: AgentRuntime,
        auth_token: Option<String>,
    ) -> Result<RuntimeHealth, BindingError> {
        let auth_token = auth_token.map(AgentRuntimeCredential::new);
        request!(
            self,
            "probe_agent_runtime_draft_with_credential",
            ProbeAgentRuntimeDraftWithCredential { runtime, auth_token } => ProbeAgentRuntimeDraft
        )
        .map(|report| report.health)
    }

    pub fn inspect_cloudflare_deploy_environment(
        &self,
    ) -> Result<CloudflareDeployEnvironment, BindingError> {
        request!(
            self,
            "inspect_cloudflare_deploy_environment",
            InspectCloudflareDeployEnvironment => CloudflareDeployEnvironment
        )
    }

    pub fn list_cloudflare_sandboxes(
        &self,
        endpoint_url: String,
        auth_token: Option<String>,
        runtime_id: Option<String>,
    ) -> Result<Vec<CloudflareSandboxListItem>, BindingError> {
        let auth_token = auth_token.map(AgentRuntimeCredential::new);
        request!(
            self,
            "list_cloudflare_sandboxes",
            ListCloudflareSandboxes { endpoint_url, auth_token, runtime_id } => CloudflareSandboxes
        )
    }

    pub fn deploy_cloudflare_sandbox(
        &self,
        request: CloudflareDeployRequest,
    ) -> Result<CloudflareDeployResult, BindingError> {
        request!(
            self,
            "deploy_cloudflare_sandbox",
            DeployCloudflareSandbox { request } => CloudflareSandboxDeployed
        )
    }

    pub fn control_agent_runtime(
        &self,
        runtime_id: String,
        action: RuntimeLifecycleAction,
    ) -> Result<RuntimeProbeReport, BindingError> {
        request!(
            self,
            "control_agent_runtime",
            ControlAgentRuntime { runtime_id, action }
        )
    }

    pub fn configure_agent_runtime(
        &self,
        runtime_id: String,
        settings: RuntimeEnvironmentSettings,
    ) -> Result<RuntimeUpdate, BindingError> {
        request!(
            self,
            "configure_agent_runtime",
            ConfigureAgentRuntime {
                runtime_id,
                settings
            }
        )
    }

    pub fn reconcile_agent_runtime_configuration(
        &self,
        runtime_id: String,
    ) -> Result<RuntimeUpdate, BindingError> {
        request!(
            self,
            "reconcile_agent_runtime_configuration",
            ReconcileAgentRuntimeConfiguration { runtime_id }
        )
    }

    pub fn set_agent_runtime_credential(
        &self,
        runtime_id: String,
        token: String,
    ) -> Result<(), BindingError> {
        let token = AgentRuntimeCredential::new(token);
        request!(
            self,
            "set_agent_runtime_credential",
            SetAgentRuntimeCredential { runtime_id, token }; unit
        )
    }

    pub fn clear_agent_runtime_credential(&self, runtime_id: String) -> Result<(), BindingError> {
        request!(
            self,
            "clear_agent_runtime_credential",
            ClearAgentRuntimeCredential { runtime_id }; unit
        )
    }

    pub fn list_agent_harnesses(&self) -> Result<AgentHarnessCatalog, BindingError> {
        request!(self, "list_agent_harnesses", ListAgentHarnesses)
    }

    pub fn upsert_agent_harness(
        &self,
        harness: AgentHarnessInput,
    ) -> Result<RuntimeUpdate, BindingError> {
        request!(self, "upsert_agent_harness", UpsertAgentHarness { harness })
    }

    pub fn delete_agent_harness(&self, harness_id: String) -> Result<RuntimeUpdate, BindingError> {
        request!(
            self,
            "delete_agent_harness",
            DeleteAgentHarness { harness_id }
        )
    }

    pub fn upsert_runtime_with_execution(
        &self,
        runtime: RuntimeInstance,
        execution: RuntimeExecution,
    ) -> Result<RuntimeUpdate, BindingError> {
        request!(
            self,
            "upsert_runtime_with_execution",
            UpsertRuntimeWithExecution { runtime, execution }
        )
    }

    pub fn upsert_acp_runtime(
        &self,
        runtime: RuntimeInstance,
        execution: RuntimeExecution,
        launch: AcpLaunch,
    ) -> Result<RuntimeUpdate, BindingError> {
        request!(
            self,
            "upsert_acp_runtime",
            UpsertAcpRuntime {
                runtime,
                execution,
                launch
            }
        )
    }
    pub fn acp_launch(&self, runtime_id: String) -> Result<AcpLaunch, BindingError> {
        request!(self, "acp_launch", ReadAcpLaunch { runtime_id })
    }
    pub fn set_runtime_model_auto_compaction(
        &self,
        runtime_id: String,
        model: ModelSelection,
        setting: Option<AutoCompactionSetting>,
    ) -> Result<RuntimeUpdate, BindingError> {
        request!(
            self,
            "set_runtime_model_auto_compaction",
            SetRuntimeModelAutoCompaction {
                runtime_id,
                model,
                setting
            }
        )
    }
    pub fn acp_runtime_info(&self, runtime_id: String) -> Result<AcpRuntimeInfo, BindingError> {
        request!(self, "acp_runtime_info", ReadAcpRuntimeInfo { runtime_id })
    }
    pub fn acp_session_config(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<Vec<AcpConfigOption>, BindingError> {
        request!(
            self,
            "acp_session_config",
            ReadAcpSessionConfig {
                runtime_id,
                conversation_id
            }
        )
    }
    pub fn set_acp_session_config(
        &self,
        runtime_id: String,
        conversation_id: String,
        config_id: String,
        value: AcpConfigValue,
    ) -> Result<Vec<AcpConfigOption>, BindingError> {
        request!(
            self,
            "set_acp_session_config",
            SetAcpSessionConfig {
                runtime_id,
                conversation_id,
                config_id,
                value
            }
        )
    }

    pub fn runtime_execution(&self, runtime_id: String) -> Result<RuntimeExecution, BindingError> {
        request!(
            self,
            "runtime_execution",
            ReadRuntimeExecution { runtime_id }
        )
    }

    pub fn runtime_home_directory(
        &self,
        runtime_id: String,
    ) -> Result<Option<String>, BindingError> {
        request!(
            self,
            "runtime_home_directory",
            ReadRuntimeHomeDirectory { runtime_id }
        )
    }
}
