use super::runtime_environment::environment_control_unavailable;
use super::runtime_environment_auth::CredentialTarget;
use super::{CoreRuntime, RuntimeError, runtime_execution};
use crate::runtime_catalog::driver_environment_settings;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};
use velune_agent_runtime::{execution::ExecutionTarget, probe::ProbeBudget};
use velune_application_api::runtime_catalog::{
    AgentRuntime, RuntimeConfigurationReconciliation, RuntimeEnvironmentSettings,
};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Intent {
    target_key: String,
    base: RuntimeEnvironmentSettings,
    desired: RuntimeEnvironmentSettings,
}

impl Intent {
    fn matches(&self, runtime: &AgentRuntime) -> bool {
        runtime_execution::environment_target(runtime.spec.clone())
            .0
            .target_identity_key()
            == self.target_key
            && (runtime.environment_settings == self.base
                || runtime.environment_settings == self.desired)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "intent", rename_all = "camelCase")]
enum Reconciliation {
    Pending(Box<Intent>),
    Superseded,
}

type Reconciliations = BTreeMap<String, Reconciliation>;

fn superseded() -> RuntimeError {
    let failure = crate::Failure::new(
        crate::FailureClass::Stale,
        "目标已重绑或配置已更新，旧的待生效配置已作废",
    )
    .with_code("runtime_environment_configuration_superseded");
    failure.into()
}

fn cloud_configuration_path(home: &Path) -> PathBuf {
    home.join("cloudflare-configuration-intents.json")
}

fn read_cloud_configurations(home: &Path) -> Result<Reconciliations, RuntimeError> {
    crate::persistence_migrations::read_optional(&cloud_configuration_path(home))?
        .map(|bytes| {
            serde_json::from_slice(&bytes)
                .map_err(|_| RuntimeError::invalid("无法读取 Cloudflare 待生效配置记录"))
        })
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(super) fn cloud_configuration_state(
    home: &Path,
    runtime: &AgentRuntime,
) -> Result<Option<RuntimeConfigurationReconciliation>, RuntimeError> {
    Ok(read_cloud_configurations(home)?
        .get(&runtime.id)
        .map(|entry| match entry {
            Reconciliation::Pending(intent) if intent.matches(runtime) => {
                RuntimeConfigurationReconciliation::Pending
            }
            _ => RuntimeConfigurationReconciliation::Superseded,
        }))
}

impl CoreRuntime {
    fn cloud_configuration_path(&self) -> PathBuf {
        cloud_configuration_path(&self.options.home_directory)
    }

    fn read_cloud_configurations(&self) -> Result<Reconciliations, RuntimeError> {
        read_cloud_configurations(&self.options.home_directory)
    }

    fn save_cloud_configurations(&self, pending: &Reconciliations) -> Result<(), RuntimeError> {
        crate::repository::commit(
            &self.cloud_configuration_path(),
            &serde_json::to_vec(pending)?,
        )
    }

    pub(super) fn supersede_changed_cloud_configuration(
        &self,
        id: &str,
        next: Option<&AgentRuntime>,
    ) -> Result<(), RuntimeError> {
        let previous = self.agent_runtimes.iter().find(|runtime| runtime.id == id);
        let configuration = |runtime: &AgentRuntime| {
            CredentialTarget::for_spec(&runtime.spec)
                .map(|target| (target, runtime.environment_settings.clone()))
        };
        if previous.and_then(configuration) == next.and_then(configuration) {
            return Ok(());
        }
        let mut pending = self.read_cloud_configurations()?;
        if let Some(entry @ Reconciliation::Pending(_)) = pending.get_mut(id) {
            *entry = Reconciliation::Superseded;
            self.save_cloud_configurations(&pending)?;
        }
        Ok(())
    }

    pub(super) fn begin_cloud_configuration(
        &mut self,
        runtime: AgentRuntime,
        target: ExecutionTarget,
        desired: RuntimeEnvironmentSettings,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        if self.stopping_environments.contains_key(&runtime.id) {
            return Err(RuntimeError::busy());
        }
        let target_key = target.target_identity_key();
        let mut pending = self.read_cloud_configurations()?;
        for entry in pending.values_mut() {
            if matches!(entry, Reconciliation::Pending(intent) if intent.target_key == target_key) {
                *entry = Reconciliation::Superseded;
            }
        }
        pending.insert(
            runtime.id.clone(),
            Reconciliation::Pending(Box::new(Intent {
                target_key,
                base: runtime.environment_settings.clone(),
                desired,
            })),
        );
        self.save_cloud_configurations(&pending).map_err(|_| {
            environment_control_unavailable(
                "runtime_environment_configuration_intent_unsaved",
                "无法保存待生效配置，尚未发送 Cloudflare 请求".into(),
            )
        })?;
        self.apply_cloud_configuration(runtime, target, pending)
    }

    pub(crate) fn reconcile_agent_runtime_configuration(
        &mut self,
        id: &str,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        let mut pending = self.read_cloud_configurations()?;
        let intent = match pending.get(id) {
            Some(Reconciliation::Pending(intent)) => intent,
            Some(Reconciliation::Superseded) => return Err(superseded()),
            None => return Err(RuntimeError::invalid("没有待生效的运行环境配置")),
        };
        let runtime = self.read_agent_runtime(id)?;
        if !intent.matches(&runtime) {
            pending.insert(id.into(), Reconciliation::Superseded);
            self.save_cloud_configurations(&pending)?;
            return Err(superseded());
        }
        if self.stopping_environments.contains_key(id) {
            return Err(RuntimeError::busy());
        }
        let (target, _) = self.authenticated_environment_target(&runtime)?;
        self.apply_cloud_configuration(runtime, target, pending)
    }

    fn apply_cloud_configuration(
        &mut self,
        mut runtime: AgentRuntime,
        target: ExecutionTarget,
        mut pending: Reconciliations,
    ) -> Result<crate::RuntimeUpdate, RuntimeError> {
        let Some(Reconciliation::Pending(intent)) = pending.remove(&runtime.id) else {
            unreachable!("application requires a saved Cloudflare configuration intent");
        };
        let ExecutionTarget::CloudflareSandbox(cloud) = &target else {
            return Err(superseded());
        };
        let affected = self.lifecycle_environment_ids(&target);
        self.environment_health
            .borrow_mut()
            .retain(|id, _| !affected.contains(id));
        self.invalidate_environment_probes();
        let budget = ProbeBudget::new(Duration::from_secs(10));
        cloud
            .configure(&driver_environment_settings(&intent.desired), &budget)
            .map_err(|error| {
                environment_control_unavailable(
                    "runtime_environment_configuration_pending",
                    format!("Cloudflare 配置仍待生效，可重新应用：{error}"),
                )
            })?;
        runtime.environment_settings = intent.desired;
        let committed = self
            .save_agent_runtime_entry(runtime, None, true)
            .map_err(|_| {
                environment_control_unavailable(
                    "runtime_environment_configuration_accepted",
                    "Cloudflare 已接受配置，本地保存尚待完成，可重新应用待生效配置".into(),
                )
            })?;
        self.save_cloud_configurations(&pending).map_err(|_| {
            environment_control_unavailable(
                "runtime_environment_configuration_cleanup_pending",
                "Cloudflare 与本地均已接受配置，待生效记录尚待清理，可安全重新应用".into(),
            )
        })?;
        committed.completion.map_err(|_| {
            environment_control_unavailable(
                "runtime_environment_configuration_committed",
                "Cloudflare 与本地配置均已生效，运行环境视图刷新失败".into(),
            )
        })
    }
}
