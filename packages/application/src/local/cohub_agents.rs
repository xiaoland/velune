use super::{
    runtime_address::{RuntimeAddress, RuntimeTarget},
    *,
};
use std::borrow::Cow;
use velune_agent_runtime::projects::{CohubSpaceRuntime, CohubSpaceRuntimeReadFailure};
use velune_application_api::runtime_catalog as api;
use velune_application_api::{
    COHUB_AGENT_OF_SETTING, CohubAgent, HarnessDiscoveryCandidate, ImportedCohubAgent,
    PermissionOptions, cohub_environment_id, cohub_permission_modes, imported_cohub_agents,
    parse_cohub_environment_id,
};

pub(super) struct ObservedCohubRuntime {
    pub instance: RuntimeInstance,
    pub runtime_id: String,
    pub connected: bool,
    pub harnesses: Vec<String>,
    pub spaces: Vec<(String, String)>,
}

enum CohubPermissionUnavailable {
    Unobserved,
    SpaceRead(CohubSpaceRuntimeReadFailure),
    NoLocalBinding,
    Offline,
    Unreported,
}

impl CohubPermissionUnavailable {
    fn failure(self, name: &str, agent: &CohubAgent, space: Option<&str>) -> crate::Failure {
        let (code, message, phase) = match self {
            Self::Unobserved => (
                "cohub_capabilities_unobserved",
                format!("尚未确认 Cohub 代理「{name}」的权限，请刷新代理列表"),
                "cohub_permission_read",
            ),
            Self::SpaceRead(reason) => (
                reason.code(),
                reason.message().to_owned(),
                CohubSpaceRuntimeReadFailure::PHASE,
            ),
            Self::NoLocalBinding => (
                "cohub_capabilities_space_unbound",
                format!("此 Cohub Space 没有挂接代理「{name}」的本地运行时"),
                "cohub_permission_read",
            ),
            Self::Offline => (
                "cohub_runtime_offline",
                format!("Cohub 代理「{name}」未连接，请重新连接此运行时并刷新代理列表"),
                "cohub_permission_read",
            ),
            Self::Unreported => (
                "cohub_capabilities_unreported",
                format!("Cohub 代理「{name}」尚未公布权限，请刷新代理列表"),
                "cohub_permission_read",
            ),
        };
        let space = space.map_or_else(String::new, |space| {
            format!("Space：{}，", space.escape_debug())
        });
        let mut failure = crate::Failure::new(
            crate::FailureClass::Unavailable,
            format!(
                "{message}（{space}代理地址：{}）",
                agent.id().escape_debug()
            ),
        );
        failure.code = code.into();
        failure.phase = phase.into();
        failure
    }
}

impl ObservedCohubRuntime {
    fn place(&self) -> String {
        let space = self.spaces.first().map_or("", |(_, name)| name.as_str());
        let mut name = format!("Cohub {space}");
        if self.spaces.len() > 1 {
            name.push_str(&format!(" 等 {} 个 Space", self.spaces.len()));
        }
        name
    }

    fn environment_name(&self) -> String {
        offline_name(self.place(), self.connected)
    }
}

fn offline_name(mut place: String, connected: bool) -> String {
    if !connected {
        place.push_str("（离线）");
    }
    place
}

fn harness_label(harness: &str) -> &str {
    match harness {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "pi" => "Pi",
        "cursor" => "Cursor",
        "workbuddy" => "WorkBuddy",
        "antigravity" => "Antigravity",
        other => other,
    }
}

fn agent_name(agent: &CohubAgent, place: &str) -> String {
    format!("{}（{place}）", harness_label(&agent.harness))
}

fn derived_instance(
    instance: &RuntimeInstance,
    agent: &CohubAgent,
    place: &str,
    imported: bool,
) -> RuntimeInstance {
    RuntimeInstance {
        enabled: instance.enabled && imported,
        id: agent.id(),
        name: agent_name(agent, place),
        type_id: RuntimeKind::Cohub,
        gateway_id: instance.gateway_id.clone(),
        settings: BTreeMap::from([(COHUB_AGENT_OF_SETTING.to_owned(), instance.id.clone())]),
    }
}

fn imported_entry(instance: &RuntimeInstance, agent: &CohubAgent) -> Option<ImportedCohubAgent> {
    if instance.id != agent.instance_id {
        return None;
    }
    imported_cohub_agents(&instance.settings)
        .into_iter()
        .find(|entry| entry.harness == agent.harness && entry.runtime_id == agent.runtime_id)
}

impl CoreRuntime {
    fn enabled_cohub_instances(&self) -> impl Iterator<Item = &RuntimeInstance> {
        self.runtime_instances.iter().filter(|runtime| {
            self.runtime_execution_enabled(runtime) && runtime.type_id == RuntimeKind::Cohub
        })
    }

    pub(super) fn observed_cohub_runtimes(&self) -> Vec<ObservedCohubRuntime> {
        let mut observed: Vec<ObservedCohubRuntime> = Vec::new();
        for instance in self.enabled_cohub_instances() {
            let mut spaces = self.cohub_spaces(instance);
            spaces.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
            for (space_id, space_name, runtime) in spaces {
                let CohubSpaceRuntime::Local {
                    runtime_id,
                    connected,
                    harnesses,
                    ..
                } = runtime
                else {
                    continue;
                };
                if CohubAgent::new(&instance.id, "harness", &runtime_id).is_none() {
                    continue;
                }
                match observed
                    .iter_mut()
                    .find(|seen| seen.instance.id == instance.id && seen.runtime_id == runtime_id)
                {
                    Some(seen) => seen.spaces.push((space_id, space_name)),
                    None => observed.push(ObservedCohubRuntime {
                        instance: instance.clone(),
                        runtime_id,
                        connected,
                        harnesses: harnesses.unwrap_or_default(),
                        spaces: vec![(space_id, space_name)],
                    }),
                }
            }
        }
        observed
    }

    fn agent_place(
        &self,
        observed: &[ObservedCohubRuntime],
        agent: &CohubAgent,
        import: Option<&ImportedCohubAgent>,
    ) -> String {
        observed
            .iter()
            .find(|runtime| {
                runtime.instance.id == agent.instance_id && runtime.runtime_id == agent.runtime_id
            })
            .map(ObservedCohubRuntime::place)
            .or_else(|| {
                import
                    .map(|entry| entry.place.clone())
                    .filter(|place| !place.is_empty())
            })
            .unwrap_or_else(|| "Cohub".to_owned())
    }

    pub(super) fn cohub_diagnostic_name(
        &self,
        agent: &CohubAgent,
        import: Option<&ImportedCohubAgent>,
    ) -> String {
        let stored = if import.is_none() {
            self.runtime_instances
                .iter()
                .find(|instance| {
                    instance.id == agent.instance_id && instance.type_id == RuntimeKind::Cohub
                })
                .and_then(|instance| imported_entry(instance, agent))
        } else {
            None
        };
        let import = import.or(stored.as_ref());
        if let Some(entry) = import.filter(|entry| !entry.place.is_empty()) {
            return agent_name(agent, &entry.place);
        }
        let place = self
            .observed_agent_runtime(agent)
            .map(|runtime| runtime.place())
            .unwrap_or_else(|| "Cohub".into());
        agent_name(agent, &place)
    }

    pub(super) fn cohub_agents(&self) -> Vec<RuntimeInstance> {
        let observed = self.observed_cohub_runtimes();
        let mut agents: Vec<_> = self
            .enabled_cohub_instances()
            .flat_map(|instance| {
                imported_cohub_agents(&instance.settings)
                    .into_iter()
                    .filter_map(|entry| {
                        let agent =
                            CohubAgent::new(&instance.id, &entry.harness, &entry.runtime_id)?;
                        let place = self.agent_place(&observed, &agent, Some(&entry));
                        Some(derived_instance(instance, &agent, &place, entry.enabled))
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        distinguish_names(
            agents
                .iter_mut()
                .map(|agent| (agent.id.as_str(), &mut agent.name)),
        );
        agents
    }

    pub(super) fn cohub_agent(&self, id: &str) -> Option<(CohubAgent, &RuntimeInstance)> {
        match self.resolve_runtime_address(id) {
            RuntimeAddress::CohubAgent(address) => {
                Some((address.agent, address.account?.instance()))
            }
            RuntimeAddress::Configured(_) | RuntimeAddress::Unknown(_) => None,
        }
    }

    pub(super) fn unsupported_cohub_agent_operation(&self, id: &str) -> Option<RuntimeError> {
        match self.resolve_runtime_address(id) {
            address @ RuntimeAddress::CohubAgent(_) => address.require_configured().err(),
            RuntimeAddress::Configured(_) | RuntimeAddress::Unknown(_) => None,
        }
    }

    pub(super) fn project_runtime_target<'a>(
        &self,
        target: &RuntimeTarget<'a>,
    ) -> Cow<'a, RuntimeInstance> {
        match target {
            RuntimeTarget::Configured(instance) => Cow::Borrowed(instance.instance()),
            RuntimeTarget::CohubAgent(target) => {
                let account = target.account.instance();
                let place = self.agent_place(
                    &self.observed_cohub_runtimes(),
                    &target.agent,
                    Some(&target.import),
                );
                Cow::Owned(derived_instance(account, &target.agent, &place, true))
            }
        }
    }

    #[cfg(test)]
    pub(super) fn cohub_send_route(
        &self,
        id: &str,
    ) -> Result<Option<(CohubAgent, RuntimeInstance)>, RuntimeError> {
        match self.resolve_runtime_address(id) {
            RuntimeAddress::Configured(_) => Ok(None),
            RuntimeAddress::CohubAgent(address) => {
                let target = address.require_available()?;
                Ok(Some((target.agent, target.account.instance().clone())))
            }
            RuntimeAddress::Unknown(id) => Err(super::browsing::unknown_runtime_instance(id)),
        }
    }

    fn observed_agent_runtime(&self, agent: &CohubAgent) -> Option<ObservedCohubRuntime> {
        self.observed_cohub_runtimes().into_iter().find(|runtime| {
            runtime.instance.id == agent.instance_id && runtime.runtime_id == agent.runtime_id
        })
    }

    pub(super) fn cohub_inherited_agent(
        &self,
        historical: CohubAgent,
        conversation: Option<&str>,
    ) -> String {
        self.current_import_for_cohub_space(&historical, conversation)
            .unwrap_or(historical)
            .id()
    }

    fn current_import_for_cohub_space(
        &self,
        historical: &CohubAgent,
        conversation: Option<&str>,
    ) -> Option<CohubAgent> {
        let account = self
            .resolve_runtime_address(&historical.instance_id)
            .configured_instance()
            .ok()?;
        let space = self
            .cohub_catalog_space(account, conversation, None)
            .ok()
            .flatten()?;
        let current = self
            .cohub_spaces(account)
            .into_iter()
            .find(|(id, _, _)| id == &space)
            .and_then(|(_, _, binding)| match binding {
                CohubSpaceRuntime::Local {
                    runtime_id,
                    harnesses: Some(harnesses),
                    ..
                } if harnesses.contains(&historical.harness) => {
                    CohubAgent::new(&account.id, &historical.harness, &runtime_id)
                }
                _ => None,
            })?;
        imported_entry(account, &current)
            .filter(|entry| entry.enabled)
            .map(|_| current)
    }

    pub(super) fn check_cohub_space_registration(
        &self,
        runtime: &RuntimeInstance,
        agent: &CohubAgent,
        space: &str,
    ) -> Result<(), RuntimeError> {
        let observation = self
            .cohub_spaces(runtime)
            .into_iter()
            .find(|(id, _, _)| id == space);
        let Some((_, name, binding)) = observation else {
            return Ok(());
        };
        let (registration, harnesses) = match binding {
            CohubSpaceRuntime::Local {
                runtime_id,
                harnesses,
                ..
            } => (runtime_id, harnesses),
            CohubSpaceRuntime::Cloud | CohubSpaceRuntime::Unavailable { .. } => return Ok(()),
        };
        let harness_removed = harnesses
            .as_ref()
            .is_some_and(|items| !items.contains(&agent.harness));
        if registration == agent.runtime_id && harness_removed {
            return Err(crate::Failure::new(crate::FailureClass::Stale, format!(
                "Cohub 账号「{}」的 Space「{}」（{}）在注册「{}」下未公布代理 {}。请检查该运行环境的代理列表，刷新后重新选择。",
                runtime.name, name, space, registration, agent.harness,
            )).with_code("cohub_registration_mismatch").into());
        }
        if registration != agent.runtime_id {
            let current = CohubAgent {
                runtime_id: registration.clone(),
                ..agent.clone()
            };
            let guidance = if harness_removed {
                "当前注册未公布此代理，请检查该运行环境并选择当前 Space 可用的代理。".into()
            } else if let Some(entry) = imported_entry(runtime, &current) {
                let name = self.cohub_diagnostic_name(&current, Some(&entry));
                if entry.enabled {
                    format!("请在输入框的代理菜单选择「{name}」，然后重试。")
                } else {
                    format!("请启用「{name}」，再从输入框选择它。")
                }
            } else if harnesses.is_some() {
                format!(
                    "请在「导入代理」中选择注册「{}」的 {}，再从输入框选择它。",
                    registration.escape_debug(),
                    agent.harness.escape_debug(),
                )
            } else {
                "请刷新代理列表，确认 Space 当前提供的代理后重新选择。".into()
            };
            let failure = crate::Failure::new(
                crate::FailureClass::Stale,
                format!(
                    "Cohub Space「{}」当前使用注册「{}」，选中的代理属于注册「{}」（账号：{}，代理：{}）。{}",
                    space.escape_debug(),
                    registration.escape_debug(),
                    agent.runtime_id.escape_debug(),
                    agent.instance_id.escape_debug(),
                    agent.harness.escape_debug(),
                    guidance,
                ),
            ).with_code("cohub_registration_mismatch");
            return Err(RuntimeError::from(failure));
        }
        Ok(())
    }

    pub(super) fn cohub_agent_permission_options(
        &self,
        agent: &CohubAgent,
        space: Option<&str>,
    ) -> PermissionOptions {
        let observation = self
            .runtime_instances
            .iter()
            .find(|runtime| runtime.id == agent.instance_id)
            .and_then(|runtime| {
                self.cohub_spaces(runtime)
                    .into_iter()
                    .find(|(id, _, _)| Some(id.as_str()) == space)
            })
            .map(|(_, _, runtime)| runtime);
        let modes = match observation {
            Some(CohubSpaceRuntime::Unavailable { reason }) => {
                Err(CohubPermissionUnavailable::SpaceRead(reason))
            }
            Some(CohubSpaceRuntime::Cloud) => Err(CohubPermissionUnavailable::NoLocalBinding),
            Some(CohubSpaceRuntime::Local { ref runtime_id, .. })
                if runtime_id != &agent.runtime_id =>
            {
                Err(CohubPermissionUnavailable::Unobserved)
            }
            Some(CohubSpaceRuntime::Local {
                connected: false, ..
            }) => Err(CohubPermissionUnavailable::Offline),
            Some(CohubSpaceRuntime::Local { approval_modes, .. }) => approval_modes
                .get(&agent.harness)
                .map(|modes| cohub_permission_modes(modes))
                .ok_or(CohubPermissionUnavailable::Unreported),
            None => Err(CohubPermissionUnavailable::Unobserved),
        };
        match modes {
            Ok(modes) => PermissionOptions::Known { modes },
            Err(state) => PermissionOptions::Unknown {
                cause: state.failure(
                    &self
                        .cohub_diagnostic_name(agent, None)
                        .escape_debug()
                        .to_string(),
                    agent,
                    space,
                ),
            },
        }
    }

    pub(super) fn resolve_cohub_agent_space(
        &self,
        runtime: &RuntimeInstance,
        agent: &CohubAgent,
        conversation_id: Option<&str>,
        project: Option<&str>,
    ) -> Result<String, RuntimeError> {
        if let Some(space) = self.cohub_catalog_space(runtime, conversation_id, project)? {
            self.check_cohub_space_registration(runtime, agent, &space)?;
            return Ok(space);
        }
        let observed = self.observed_agent_runtime(agent);
        match observed.as_ref().map(|runtime| runtime.spaces.as_slice()) {
            Some([(space, _)]) => Ok(space.clone()),
            Some([_, _, ..]) => Err(RuntimeError::invalid(
                "此 Cohub 代理挂接了多个 Space，请先选择项目",
            )),
            _ => {
                let mut failure = crate::Failure::new(
                    crate::FailureClass::Unavailable,
                    format!(
                        "尚未确认 Cohub 代理「{}」挂接的 Space，请刷新代理列表或选择项目（代理地址：{}）",
                        self.cohub_diagnostic_name(agent, None).escape_debug(),
                        agent.id().escape_debug(),
                    ),
                ).with_code("cohub_capabilities_space_unobserved");
                failure.phase = CohubSpaceRuntimeReadFailure::PHASE.into();
                Err(RuntimeError::from(failure))
            }
        }
    }

    pub(super) fn cohub_agent_has_space(&self, agent: &CohubAgent, space_id: &str) -> bool {
        self.observed_agent_runtime(agent)
            .is_some_and(|runtime| runtime.spaces.iter().any(|(id, _)| id == space_id))
    }

    pub(super) fn cohub_environment_summaries(&self) -> Vec<api::AgentRuntimeSummary> {
        let observed = self.observed_cohub_runtimes();
        let mut environments: Vec<(String, String)> = observed
            .iter()
            .map(|runtime| {
                (
                    cohub_environment_id(&runtime.instance.id, &runtime.runtime_id),
                    runtime.environment_name(),
                )
            })
            .collect();
        for instance in self.enabled_cohub_instances() {
            for entry in imported_cohub_agents(&instance.settings) {
                let Some(agent) = CohubAgent::new(&instance.id, &entry.harness, &entry.runtime_id)
                else {
                    continue;
                };
                let id = agent.environment_id();
                if !environments.iter().any(|(seen, _)| seen == &id) {
                    let place = self.agent_place(&observed, &agent, Some(&entry));
                    environments.push((id, offline_name(place, false)));
                }
            }
        }
        distinguish_names(
            environments
                .iter_mut()
                .map(|(id, name)| (id.as_str(), name)),
        );
        environments
            .into_iter()
            .map(|(id, name)| environment_summary(id, name))
            .collect()
    }

    pub(super) fn cohub_harness_summaries(&self) -> Vec<api::AgentHarnessSummary> {
        self.cohub_agents()
            .into_iter()
            .filter_map(|instance| {
                let agent = CohubAgent::parse(&instance.id)?;
                let execution_enabled = self.runtime_availability_for(&instance).execution_enabled;
                Some(api::AgentHarnessSummary {
                    runtime_binding: api::AgentHarnessBindingSummary::Bound {
                        runtime_id: agent.environment_id(),
                        home: api::HarnessHomePolicy::Inherit,
                    },
                    id: instance.id,
                    name: instance.name,
                    enabled: instance.enabled,
                    execution_enabled,
                    type_id: instance.type_id,
                    gateway_id: instance.gateway_id,
                    settings: instance.settings,
                })
            })
            .collect()
    }

    pub(super) fn cohub_harness_candidates(
        &self,
        environment_id: &str,
    ) -> Option<Result<Vec<HarnessDiscoveryCandidate>, RuntimeError>> {
        let (instance_id, runtime_id) = parse_cohub_environment_id(environment_id)?;
        let runtime = self
            .observed_cohub_runtimes()
            .into_iter()
            .find(|runtime| runtime.instance.id == instance_id && runtime.runtime_id == runtime_id);
        let Some(runtime) = runtime else {
            return Some(Err(RuntimeError::not_found(
                "Cohub 运行环境",
                environment_id,
            )));
        };
        let place = runtime.place();
        let candidates = runtime
            .harnesses
            .iter()
            .filter_map(|harness| CohubAgent::new(&instance_id, harness, &runtime_id))
            .map(|agent| HarnessDiscoveryCandidate {
                already_configured: imported_entry(&runtime.instance, &agent).is_some(),
                harness: velune_application_api::AgentHarnessInput {
                    enabled: true,
                    id: agent.id(),
                    name: agent_name(&agent, &place),
                    type_id: RuntimeKind::Cohub,
                    gateway_id: runtime.instance.gateway_id.clone(),
                    runtime_id: environment_id.to_owned(),
                    home: api::HarnessHomePolicy::Inherit,
                    settings: BTreeMap::from([(
                        COHUB_AGENT_OF_SETTING.to_owned(),
                        instance_id.clone(),
                    )]),
                    launch: None,
                },
                version: None,
                supported: true,
                detail: if runtime.connected {
                    "在此运行时上由 Cohub 运行".into()
                } else {
                    "运行时当前离线，导入后待其上线即可使用".into()
                },
            })
            .collect();
        Some(Ok(candidates))
    }

    pub(super) fn imports_with(
        &self,
        id: &str,
        enabled: bool,
    ) -> Result<(String, Vec<ImportedCohubAgent>), RuntimeError> {
        let (agent, instance) = self
            .cohub_agent(id)
            .ok_or_else(|| RuntimeError::not_found("Cohub 导入代理", id))?;
        let mut imports = imported_cohub_agents(&instance.settings);
        let observed = self.observed_agent_runtime(&agent);
        let listed = observed
            .as_ref()
            .is_some_and(|runtime| runtime.harnesses.contains(&agent.harness));
        let place = observed.as_ref().map(ObservedCohubRuntime::place);
        match imports
            .iter_mut()
            .find(|entry| entry.harness == agent.harness && entry.runtime_id == agent.runtime_id)
        {
            Some(entry) => {
                entry.enabled = enabled;
                if let Some(place) = place {
                    entry.place = place;
                }
            }
            None if listed => imports.push(ImportedCohubAgent {
                harness: agent.harness.clone(),
                runtime_id: agent.runtime_id.clone(),
                enabled,
                place: place.unwrap_or_default(),
            }),
            None => {
                return Err(RuntimeError::invalid(
                    "Cohub 当前未列出此运行时上的这个 Harness，无法导入",
                ));
            }
        }
        Ok((agent.instance_id, imports))
    }

    pub(super) fn imports_without(
        &self,
        id: &str,
    ) -> Result<(String, Vec<ImportedCohubAgent>), RuntimeError> {
        let (agent, instance) = self
            .cohub_agent(id)
            .ok_or_else(|| RuntimeError::not_found("Cohub 导入代理", id))?;
        let mut imports = imported_cohub_agents(&instance.settings);
        imports
            .retain(|entry| entry.harness != agent.harness || entry.runtime_id != agent.runtime_id);
        Ok((agent.instance_id, imports))
    }
}

fn distinguish_names<'a>(entries: impl Iterator<Item = (&'a str, &'a mut String)>) {
    let entries: Vec<_> = entries.collect();
    let mut counts = BTreeMap::new();
    for (_, name) in &entries {
        *counts.entry(name.to_string()).or_insert(0) += 1;
    }
    for (id, name) in entries {
        if counts[name.as_str()] > 1 {
            name.push_str(" (");
            name.push_str(id);
            name.push(')');
        }
    }
}

fn environment_summary(id: String, name: String) -> api::AgentRuntimeSummary {
    use api::*;
    AgentRuntimeSummary {
        id,
        name,
        kind: RuntimeEnvironmentKind::CohubRuntime,
        filesystem: None,
        built_in: true,
        capabilities: RuntimeCapabilitiesSummary {
            process_execution: false,
            native_file_access: false,
            workspace_paths: WorkspacePaths::Posix,
            probe_environment: false,
            interactive_stdio: false,
            supports_proxy: false,
            supports_timezone: false,
            supports_locale: false,
            restart_environment: false,
            resize_compute: false,
            hosting_mode: RuntimeHostingMode::CoupledCloud,
            start_environment: false,
            stop_environment: false,
            environment_to_host_loopback: EnvironmentToHostLoopback::Unsupported,
            host_to_environment_ports: HostToEnvironmentPorts::Unsupported,
            external_activity_observation: false,
        },
        health: None,
        auth: api::EnvironmentAuth::NotApplicable,
        enabled: true,
    }
}

pub(super) fn derived_record_error() -> RuntimeError {
    RuntimeError::invalid("此运行环境或代理由 Cohub 提供，不能在 Velune 中修改")
}

pub(super) fn is_derived_record_id(id: &str) -> bool {
    CohubAgent::parse(id).is_some() || parse_cohub_environment_id(id).is_some()
}

pub(super) fn is_cohub_agent_id(id: &str) -> bool {
    CohubAgent::parse(id).is_some()
}

#[cfg(test)]
mod tests;
