use super::*;
use velune_application_api::{CohubAgent, ImportedCohubAgent, imported_cohub_agents};

pub(super) enum RuntimeAddress<'a, 'id> {
    Configured(ResolvedConfigured<'a>),
    CohubAgent(ResolvedCohubAgent<'a>),
    Unknown(&'id str),
}

#[derive(Clone, Copy)]
pub(super) struct ResolvedConfigured<'a> {
    instance: &'a RuntimeInstance,
    availability: crate::RuntimeExecutionAvailability,
}

impl<'a> ResolvedConfigured<'a> {
    pub(super) fn instance(self) -> &'a RuntimeInstance {
        self.instance
    }
}

pub(super) struct ResolvedCohubAgent<'a> {
    pub(super) agent: CohubAgent,
    pub(super) account: Option<ResolvedConfigured<'a>>,
    core: &'a CoreRuntime,
}

pub(super) struct CohubTarget<'a> {
    pub(super) agent: CohubAgent,
    pub(super) account: ResolvedConfigured<'a>,
    pub(super) import: ImportedCohubAgent,
}

pub(super) enum RuntimeTarget<'a> {
    Configured(ResolvedConfigured<'a>),
    CohubAgent(CohubTarget<'a>),
}

impl CoreRuntime {
    fn resolved_configured<'a>(&'a self, instance: &'a RuntimeInstance) -> ResolvedConfigured<'a> {
        ResolvedConfigured {
            instance,
            availability: self.runtime_availability_for(instance),
        }
    }

    pub(crate) fn is_cohub_runtime(&self, id: &str) -> bool {
        match self.resolve_runtime_address(id) {
            RuntimeAddress::Configured(runtime) => runtime.instance().type_id == RuntimeKind::Cohub,
            RuntimeAddress::CohubAgent(_) => true,
            RuntimeAddress::Unknown(_) => false,
        }
    }

    pub(super) fn resolve_runtime_address<'a, 'id>(
        &'a self,
        id: &'id str,
    ) -> RuntimeAddress<'a, 'id> {
        if let Some(runtime) = self
            .runtime_instances
            .iter()
            .find(|runtime| runtime.id == id)
        {
            return RuntimeAddress::Configured(self.resolved_configured(runtime));
        }
        let Some(agent) = CohubAgent::parse(id) else {
            return RuntimeAddress::Unknown(id);
        };
        let account = self
            .runtime_instances
            .iter()
            .find(|runtime| {
                runtime.id == agent.instance_id && runtime.type_id == RuntimeKind::Cohub
            })
            .map(|runtime| self.resolved_configured(runtime));
        RuntimeAddress::CohubAgent(ResolvedCohubAgent {
            agent,
            account,
            core: self,
        })
    }
}

impl<'a> RuntimeAddress<'a, '_> {
    pub(super) fn configured_instance(self) -> Result<&'a RuntimeInstance, RuntimeError> {
        self.require_configured().map(ResolvedConfigured::instance)
    }

    pub(super) fn require_available(self) -> Result<RuntimeTarget<'a>, RuntimeError> {
        match self {
            Self::Configured(configured) if configured.availability.execution_enabled => {
                Ok(RuntimeTarget::Configured(configured))
            }
            Self::Configured(configured) => {
                let instance = configured.instance();
                if configured.availability.environment_enabled {
                    Err(failure(
                        "runtime_disabled",
                        format!(
                            "代理「{}」已停用，请先启用（实例 ID：{}）",
                            instance.name, instance.id
                        ),
                    ))
                } else {
                    Err(failure(
                        "runtime_environment_disabled",
                        format!(
                            "代理「{}」所在的运行环境已停用，请先启用该环境（实例 ID：{}）",
                            instance.name, instance.id
                        ),
                    ))
                }
            }
            Self::CohubAgent(agent) => agent.require_available().map(RuntimeTarget::CohubAgent),
            Self::Unknown(id) => Err(super::browsing::unknown_runtime_instance(id)),
        }
    }

    pub(super) fn require_configured(self) -> Result<ResolvedConfigured<'a>, RuntimeError> {
        match self {
            Self::Configured(instance) => Ok(instance),
            Self::CohubAgent(agent) => {
                let core = agent.core;
                let target = agent.require_available()?;
                Err(RuntimeError::unsupported(format!(
                    "代理「{}」由 Cohub 管理，此操作需要 Velune 配置的运行时（实例 ID：{}，注册号：{}）",
                    core.cohub_diagnostic_name(&target.agent, Some(&target.import)),
                    target.agent.instance_id,
                    target.agent.runtime_id,
                )))
            }
            Self::Unknown(id) => Err(super::browsing::unknown_runtime_instance(id)),
        }
    }
}

impl<'a> RuntimeTarget<'a> {
    pub(super) fn into_execution(self) -> (ResolvedConfigured<'a>, Option<CohubAgent>) {
        match self {
            Self::Configured(runtime) => (runtime, None),
            Self::CohubAgent(target) => (target.account, Some(target.agent)),
        }
    }
}

impl<'a> ResolvedCohubAgent<'a> {
    pub(super) fn require_available(self) -> Result<CohubTarget<'a>, RuntimeError> {
        let Self {
            agent,
            account,
            core,
        } = self;
        let account = account.ok_or_else(|| {
            failure(
                "cohub_account_missing",
                format!(
                    "找不到代理「{}」所属的 Cohub 账号（实例 ID：{}，注册号：{}）",
                    core.cohub_diagnostic_name(&agent, None),
                    agent.instance_id,
                    agent.runtime_id,
                ),
            )
        })?;
        let instance = account.instance();
        let mut siblings: Vec<_> = imported_cohub_agents(&instance.settings)
            .into_iter()
            .filter(|entry| entry.harness == agent.harness)
            .collect();
        let Some(other) = siblings
            .iter()
            .position(|entry| entry.runtime_id == agent.runtime_id)
        else {
            let selected = core.cohub_diagnostic_name(&agent, None);
            if siblings.is_empty() {
                return Err(failure(
                    "cohub_agent_not_imported",
                    format!(
                        "Cohub 账号「{}」的代理「{}」尚未导入，请在「导入代理」中添加（实例 ID：{}，注册号：{}）",
                        instance.name, selected, instance.id, agent.runtime_id,
                    ),
                ));
            }
            siblings.sort_by(|left, right| left.runtime_id.cmp(&right.runtime_id));
            siblings.dedup_by(|left, right| left.runtime_id == right.runtime_id);
            let (names, registrations): (Vec<_>, Vec<_>) = siblings
                .iter()
                .map(|entry| {
                    let sibling = CohubAgent {
                        runtime_id: entry.runtime_id.clone(),
                        ..agent.clone()
                    };
                    (
                        format!("「{}」", core.cohub_diagnostic_name(&sibling, Some(entry))),
                        entry.runtime_id.as_str(),
                    )
                })
                .unzip();
            return Err(crate::Failure::new(
                crate::FailureClass::Stale,
                format!(
                    "Cohub 账号「{}」的导入列表没有所选代理「{}」的注册。请刷新目录，选择当前 Space 已导入的代理，或导入该 Space 当前提供的注册。已导入同类代理 {}（实例 ID：{}，所选注册号：{}，已导入注册号依次为：{}）",
                    instance.name,
                    selected,
                    names.join("、"),
                    instance.id,
                    agent.runtime_id,
                    registrations.join("、"),
                ),
            ).with_code("cohub_registration_mismatch").into());
        };
        let import = siblings.swap_remove(other);
        if !account.availability.execution_enabled {
            if !account.availability.environment_enabled {
                return Err(failure(
                    "runtime_environment_disabled",
                    format!(
                        "代理「{}」所属的 Cohub 账号「{}」所在的运行环境已停用（实例 ID：{}，注册号：{}）",
                        core.cohub_diagnostic_name(&agent, Some(&import)),
                        instance.name,
                        instance.id,
                        agent.runtime_id,
                    ),
                ));
            }
            return Err(failure(
                "runtime_disabled",
                format!(
                    "代理「{}」所属的 Cohub 账号「{}」已停用（实例 ID：{}，注册号：{}）",
                    core.cohub_diagnostic_name(&agent, Some(&import)),
                    instance.name,
                    instance.id,
                    agent.runtime_id,
                ),
            ));
        }
        if !import.enabled {
            return Err(failure(
                "runtime_disabled",
                format!(
                    "Cohub 账号「{}」的代理「{}」已停用，请先启用（实例 ID：{}，注册号：{}）",
                    instance.name,
                    core.cohub_diagnostic_name(&agent, Some(&import)),
                    instance.id,
                    agent.runtime_id,
                ),
            ));
        }
        Ok(CohubTarget {
            agent,
            account,
            import,
        })
    }
}

fn failure(code: &'static str, message: String) -> RuntimeError {
    let mut failure = crate::Failure::new(crate::FailureClass::Defect, message);
    failure.code = code.to_owned();
    RuntimeError::from(failure)
}
