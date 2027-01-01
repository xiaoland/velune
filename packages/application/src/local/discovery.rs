use super::*;
use crate::{
    AcpLaunch, HarnessDiscoveryCandidate, RuntimeDiscoveryCandidate, RuntimeDiscoveryProbe,
    RuntimeHome, runtime_catalog::driver_environment_settings,
};
use std::time::Duration;
use velune_agent_runtime::{
    execution::{ExecutionTarget, RuntimeEnvironmentSettings},
    probe::ProbeBudget,
    version::{self, ANTIGRAVITY_ACP_MINIMUM, ANTIGRAVITY_FAMILY},
};
use velune_application_api::{
    AgentHarnessInput, HarnessHomePolicy, HarnessRuntimeBinding, LOCAL_RUNTIME_ID,
};

impl CoreRuntime {
    pub(crate) fn prepare_harness_discovery(
        &self,
        runtime_id: &str,
    ) -> Result<HarnessDiscovery, RuntimeError> {
        if let Some(candidates) = self.cohub_harness_candidates(runtime_id) {
            return candidates.map(HarnessDiscovery::Listed);
        }
        let environment = self.read_agent_runtime(runtime_id)?;
        let (target, _) = self.deferred_environment_target(&environment);
        Ok(HarnessDiscovery::Environment(Box::new(
            EnvironmentDiscovery {
                runtime_id: runtime_id.into(),
                settings: driver_environment_settings(&environment.environment_settings),
                target,
                harnesses: self.agent_harnesses.clone(),
            },
        )))
    }

    pub(crate) fn discover_agent_harnesses(
        &self,
        runtime_id: &str,
    ) -> Result<Vec<HarnessDiscoveryCandidate>, RuntimeError> {
        self.prepare_harness_discovery(runtime_id)?.scan(None)
    }

    pub(super) fn prepare_legacy_discovery(
        &self,
        probes: Vec<RuntimeDiscoveryProbe>,
    ) -> Result<LegacyDiscovery, RuntimeError> {
        if probes.len() > 32 {
            return Err(RuntimeError::invalid_message("运行时发现候选过多".into()));
        }
        let configured = self
            .runtime_instances
            .iter()
            .filter_map(|runtime| {
                let execution = self.resolve_runtime_execution(runtime).ok()?;
                (execution.target.is_local()
                    && !matches!(execution.home, RuntimeHome::Managed { .. }))
                .then(|| (runtime.clone(), execution.home == RuntimeHome::Inherit))
            })
            .collect();
        let probes = probes
            .into_iter()
            .filter(|probe| probe.family_id != "cohub")
            .collect();
        Ok(LegacyDiscovery { configured, probes })
    }
}

pub(super) struct LegacyDiscovery {
    configured: Vec<(RuntimeInstance, bool)>,
    probes: Vec<RuntimeDiscoveryProbe>,
}

impl LegacyDiscovery {
    pub(super) fn scan(
        self,
        budget: &ProbeBudget,
    ) -> Result<Vec<RuntimeDiscoveryCandidate>, RuntimeError> {
        self.probes
            .into_iter()
            .map(|probe| {
                let candidate = inspect_candidate(
                    probe,
                    &ExecutionTarget::Local,
                    &RuntimeEnvironmentSettings::default(),
                    budget,
                    LOCAL_RUNTIME_ID,
                )?;
                if budget.finished() {
                    return Err(RuntimeError::invalid("运行环境扫描超时，请重试。"));
                }
                let harness = candidate.harness;
                let already_configured = self.configured.iter().any(|(existing, inherits_home)| {
                    existing.type_id == harness.type_id
                        && matches_installation(
                            &existing.settings,
                            &harness.settings,
                            harness.launch.as_ref(),
                            *inherits_home,
                            true,
                        )
                });
                let mut runtime = RuntimeInstance {
                    id: harness.id,
                    name: harness.name,
                    enabled: harness.enabled,
                    type_id: harness.type_id,
                    gateway_id: harness.gateway_id,
                    settings: harness.settings,
                };
                if let Some(launch) = harness.launch {
                    runtime.set_acp_launch(launch)?;
                }
                Ok(RuntimeDiscoveryCandidate {
                    runtime,
                    already_configured,
                    version: candidate.version,
                    supported: candidate.supported,
                    detail: candidate.detail,
                })
            })
            .collect()
    }
}

pub(crate) enum HarnessDiscovery {
    Environment(Box<EnvironmentDiscovery>),
    Listed(Vec<HarnessDiscoveryCandidate>),
}

impl HarnessDiscovery {
    pub(crate) fn scan(
        self,
        family: Option<&str>,
    ) -> Result<Vec<HarnessDiscoveryCandidate>, RuntimeError> {
        match self {
            Self::Environment(discovery) => discovery.scan(family),
            Self::Listed(candidates) => Ok(candidates),
        }
    }
}

pub(crate) struct EnvironmentDiscovery {
    runtime_id: String,
    target: ExecutionTarget,
    settings: RuntimeEnvironmentSettings,
    harnesses: Vec<velune_application_api::AgentHarness>,
}

impl EnvironmentDiscovery {
    fn scan(self, family: Option<&str>) -> Result<Vec<HarnessDiscoveryCandidate>, RuntimeError> {
        let Self {
            runtime_id,
            target,
            settings,
            harnesses,
        } = self;
        let budget = ProbeBudget::new(Duration::from_secs(22));
        let probes = crate::runtime_discovery::search_environment(&target, &settings, &budget)?;
        let mut configured = BTreeSet::new();
        probes
            .into_iter()
            .filter(|probe| family.is_none_or(|family| probe.family_id == family))
            .map(|probe| {
                let mut candidate =
                    inspect_candidate(probe, &target, &settings, &budget, &runtime_id)?;
                if budget.finished() {
                    return Err(RuntimeError::invalid("运行环境扫描超时，请重试。"));
                }
                let harness = &candidate.harness;
                let key = (harness.type_id, harness.settings.clone());
                if !configured.insert(key) {
                    return Ok(None);
                }
                candidate.already_configured = harnesses.iter().any(|existing| {
                    let HarnessRuntimeBinding::Bound {
                        runtime_id: bound,
                        home,
                    } = &existing.runtime_binding
                    else {
                        return false;
                    };
                    bound == &runtime_id
                        && existing.type_id == harness.type_id
                        && !matches!(home, HarnessHomePolicy::Managed)
                        && matches_installation(
                            &existing.settings,
                            &harness.settings,
                            harness.launch.as_ref(),
                            *home == HarnessHomePolicy::Inherit,
                            target.is_local(),
                        )
                });
                if !target.capabilities().interactive_stdio && candidate.supported {
                    candidate.supported = false;
                    candidate.detail = "此运行环境尚不支持代理所需的交互进程。".into();
                }
                Ok(Some(candidate))
            })
            .filter_map(Result::transpose)
            .collect()
    }
}

fn inspect_candidate(
    probe: RuntimeDiscoveryProbe,
    target: &ExecutionTarget,
    settings: &RuntimeEnvironmentSettings,
    budget: &ProbeBudget,
    runtime_id: &str,
) -> Result<HarnessDiscoveryCandidate, RuntimeError> {
    let node = (!probe.node_binary.is_empty()).then(|| Path::new(&probe.node_binary));
    let installation = version::probe_installation_at(
        &probe.family_id,
        Path::new(&probe.binary),
        node,
        target,
        settings,
        budget,
    );
    let mut harness = AgentHarnessInput {
        enabled: true,
        id: crate::new_record_key(),
        name: "Antigravity".into(),
        type_id: RuntimeKind::Acp,
        gateway_id: "default".into(),
        runtime_id: runtime_id.into(),
        home: HarnessHomePolicy::Inherit,
        settings: BTreeMap::from([(
            "binary".into(),
            installation.binary.to_string_lossy().into_owned(),
        )]),
        launch: None,
    };
    let (version, supported, detail) = if probe.family_id == "devin" {
        harness.type_id = RuntimeKind::Devin;
        harness.name = version::variant(harness.type_id).name.into();
        (
            None,
            true,
            "已找到 Devin CLI，连接时协商 ACP 协议版本".into(),
        )
    } else if probe.family_id == ANTIGRAVITY_FAMILY {
        harness.launch = Some(AcpLaunch {
            args: vec!["acp".into()],
            environment: BTreeMap::new(),
        });
        match installation.version {
            Ok(version) if version::supports_antigravity_acp(&version) => (
                Some(version),
                true,
                "已识别支持 ACP 的 Antigravity CLI".into(),
            ),
            Ok(version) => (
                Some(version),
                false,
                format!("请将 Antigravity CLI 升级到 {ANTIGRAVITY_ACP_MINIMUM} 或更新版本"),
            ),
            Err(_) => (None, false, "无法读取公开版本".into()),
        }
    } else {
        let adapter = installation
            .version
            .as_ref()
            .ok()
            .and_then(|version| version::matching_variant(&probe.family_id, version));
        let family = adapter
            .or_else(|| {
                version::variants()
                    .iter()
                    .find(|variant| variant.family_id == probe.family_id)
            })
            .ok_or_else(|| RuntimeError::invalid("未知的运行时类别"))?;
        harness.type_id = family.kind;
        harness.name = adapter
            .map_or(probe.family_id.as_str(), |variant| variant.name)
            .into();
        let directory_valid = target
            .validate_path(Path::new(&probe.agent_directory))
            .is_ok();
        let node_available = node.is_some() || !family.kind.runs_on_node();
        harness
            .settings
            .insert("nodeBinary".into(), probe.node_binary);
        harness
            .settings
            .insert("agentDir".into(), probe.agent_directory);
        match installation.version {
            Ok(version) if adapter.is_none() => {
                (Some(version), false, "此版本尚无适配器，不能导入".into())
            }
            Ok(version) if !directory_valid => (
                Some(version),
                false,
                "原生配置目录无效，请在手动添加中配置".into(),
            ),
            Ok(version) if !node_available => (
                Some(version),
                false,
                "未发现 Node，请安装 Node 或在手动添加中选择路径".into(),
            ),
            Ok(version) => (Some(version), true, "已识别兼容的代理版本".into()),
            Err(_) if !node_available => (
                None,
                false,
                "未发现 Node，请安装 Node 或在手动添加中选择路径".into(),
            ),
            Err(_) => (None, false, "无法读取公开版本".into()),
        }
    };
    Ok(HarnessDiscoveryCandidate {
        harness,
        version,
        supported,
        detail,
        already_configured: false,
    })
}

fn matches_installation(
    existing: &BTreeMap<String, String>,
    discovered: &BTreeMap<String, String>,
    launch: Option<&AcpLaunch>,
    inherits_home: bool,
    local: bool,
) -> bool {
    let same_path = |key: &str| {
        let normalize = |path: &String| {
            let path = PathBuf::from(path);
            if local {
                fs::canonicalize(&path).unwrap_or(path)
            } else {
                path
            }
        };
        matches!((existing.get(key), discovered.get(key)), (Some(left), Some(right)) if normalize(left) == normalize(right))
    };
    same_path("binary")
        && match launch {
            Some(launch) => {
                inherits_home
                    && existing
                        .get(ACP_LAUNCH_SETTING)
                        .and_then(|value| serde_json::from_str::<AcpLaunch>(value).ok())
                        .as_ref()
                        == Some(launch)
            }
            None if !discovered.contains_key("agentDir") => inherits_home,
            None => same_path("agentDir"),
        }
}
