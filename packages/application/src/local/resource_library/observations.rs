use super::*;
use crate::local::observation::{Known, Observations};
use velune_application_api::{
    Failure, ResourceCatalogSnapshot, ResourceReadFailure, ResourceRuntime, ResourceSourceContents,
    ResourceSourceKnown, ResourceSourceObservation, ResourceSyncKnown, ResourceSyncObservation,
};

pub(in crate::local) struct ResourceObservations {
    epoch: String,
    version: u64,
    configs: BTreeMap<String, management::Config>,
    sources: Observations<(String, RuntimeResourceKind), ResourceSourceContents>,
    sync: Observations<(String, String), ResourceSyncState>,
}

impl ResourceObservations {
    pub(in crate::local) fn new() -> Result<Self, RuntimeError> {
        Ok(Self {
            epoch: random_id()?,
            version: 0,
            configs: BTreeMap::new(),
            sources: Observations::default(),
            sync: Observations::default(),
        })
    }

    pub(in crate::local) fn invalidate_runtime(&mut self, id: &str) {
        self.configs.remove(id);
        self.sources.invalidate(|(runtime, _)| runtime == id);
        self.sync.invalidate(|(runtime, _)| runtime == id);
    }

    pub(in crate::local) fn invalidate_template(&mut self, id: &str) {
        self.sync.invalidate(|(_, template)| template == id);
    }
}

fn visible_failure(error: RuntimeError) -> Failure {
    let mut failure = Failure::from(error);
    failure.message = velune_conversation::redact_credentials(&failure.message);
    failure.external_message = failure
        .external_message
        .as_deref()
        .map(velune_conversation::redact_credentials);
    failure.diagnostics = Default::default();
    failure
}

fn failure_record(known: &Known<Failure>) -> ResourceReadFailure {
    ResourceReadFailure {
        at_ms: known.at_ms,
        cause: known.value.clone(),
    }
}

impl CoreRuntime {
    pub(crate) fn resource_catalog(&self) -> Result<ResourceCatalogSnapshot, RuntimeError> {
        let templates = self.list_resource_templates()?;
        let rules = self.read_assembly_rules()?;
        let configs = self.observe_resource_configs(None);
        let sync_observations = self.observe_sync_status(&configs, None)?;
        let mut sources = Vec::new();
        for kind in RuntimeResourceKind::ALL {
            for runtime in &self.runtime_instances {
                sources.push(self.observe_resource_source(
                    &runtime.id,
                    kind,
                    &configs[&runtime.id],
                )?);
            }
        }
        let mut observations = self.resource_observations.borrow_mut();
        observations.version += 1;
        Ok(ResourceCatalogSnapshot {
            templates,
            rules,
            statuses: sync_observations
                .iter()
                .filter_map(ResourceSyncObservation::legacy_status)
                .collect(),
            unmanaged: sources
                .iter()
                .filter_map(|source| source.last_good.as_ref())
                .flat_map(|known| known.contents.items().iter().cloned())
                .collect(),
            runtimes: self
                .runtime_instances
                .iter()
                .map(|runtime| ResourceRuntime {
                    runtime_id: runtime.id.clone(),
                    name: runtime.name.clone(),
                    kind: runtime.type_id.to_string(),
                })
                .collect(),
            observation_epoch: observations.epoch.clone(),
            observation_version: observations.version,
            sources,
            sync_observations,
        })
    }

    // Resolve the effective native directory once per runtime, sharing the
    // same source identity between inventory and template status.
    fn observe_resource_configs(
        &self,
        runtime_id: Option<&str>,
    ) -> BTreeMap<String, Result<management::Config, Failure>> {
        self.runtime_instances
            .iter()
            .filter(|runtime| runtime_id.is_none_or(|id| id == runtime.id))
            .map(|runtime| {
                let result = self.management_config(&runtime.id).map_err(visible_failure);
                if let Ok(config) = &result {
                    let mut observations = self.resource_observations.borrow_mut();
                    if observations
                        .configs
                        .get(&runtime.id)
                        .is_some_and(|previous| previous != config)
                    {
                        observations.invalidate_runtime(&runtime.id);
                    }
                    observations
                        .configs
                        .insert(runtime.id.clone(), config.clone());
                }
                (runtime.id.clone(), result)
            })
            .collect()
    }

    fn observe_resource_source(
        &self,
        runtime_id: &str,
        kind: RuntimeResourceKind,
        config: &Result<management::Config, Failure>,
    ) -> Result<ResourceSourceObservation, RuntimeError> {
        let key = (runtime_id.to_owned(), kind);
        let attempt = self
            .resource_observations
            .borrow_mut()
            .sources
            .begin(key.clone());
        let result = config.as_ref().map_err(Clone::clone).and_then(|config| {
            self.read_unmanaged_source(config, runtime_id, kind)
                .map_err(visible_failure)
        });
        let mut observations = self.resource_observations.borrow_mut();
        let observation = observations
            .sources
            .settle(&key, attempt, organization::unix_ms_now(), result)
            .ok_or_else(stale_observation)?;
        Ok(ResourceSourceObservation {
            runtime_id: key.0.clone(),
            kind,
            generation: observation.generation,
            version: observation.version,
            last_good: observation
                .last_good
                .as_ref()
                .map(|known| ResourceSourceKnown {
                    contents: known.value.clone(),
                    observed_at_ms: known.at_ms,
                }),
            failure: observation.failure.as_ref().map(failure_record),
        })
    }

    fn observe_sync_status(
        &self,
        configs: &BTreeMap<String, Result<management::Config, Failure>>,
        template_id: Option<&str>,
    ) -> Result<Vec<ResourceSyncObservation>, RuntimeError> {
        if let Some(id) = template_id {
            self.template(id)?;
        }
        let mut statuses = Vec::new();
        for template in &self.resource_templates {
            if template_id.is_some_and(|id| id != template.id) {
                continue;
            }
            for runtime in &self.runtime_instances {
                let Some(config) = configs.get(&runtime.id) else {
                    continue;
                };
                let key = (runtime.id.clone(), template.id.clone());
                let attempt = self
                    .resource_observations
                    .borrow_mut()
                    .sync
                    .begin(key.clone());
                let result = config.as_ref().map_err(Clone::clone).and_then(|config| {
                    self.sync_state_for_config(template, &runtime.id, config)
                        .map_err(visible_failure)
                });
                let mut observations = self.resource_observations.borrow_mut();
                let observation = observations
                    .sync
                    .settle(&key, attempt, organization::unix_ms_now(), result)
                    .ok_or_else(stale_observation)?;
                statuses.push(ResourceSyncObservation {
                    runtime_id: key.0.clone(),
                    template_id: key.1.clone(),
                    generation: observation.generation,
                    version: observation.version,
                    last_good: observation
                        .last_good
                        .as_ref()
                        .map(|known| ResourceSyncKnown {
                            state: known.value.clone(),
                            observed_at_ms: known.at_ms,
                        }),
                    failure: observation.failure.as_ref().map(failure_record),
                });
            }
        }
        Ok(statuses)
    }

    /// R2 删除：旧状态查询无法表达部分失败，故失败时返回真实原因。
    pub(in crate::local) fn filtered_sync_status(
        &self,
        runtime_id: Option<&str>,
        template_id: Option<&str>,
    ) -> Result<Vec<ResourceSyncStatus>, RuntimeError> {
        if let Some(id) = runtime_id {
            self.resolve_runtime_address(id).require_configured()?;
        }
        let configs = self.observe_resource_configs(runtime_id);
        let observations = self.observe_sync_status(&configs, template_id)?;
        if let Some(failure) = observations
            .iter()
            .find_map(|observation| observation.failure.as_ref())
        {
            return Err(failure.cause.clone().into());
        }
        Ok(observations
            .iter()
            .filter_map(ResourceSyncObservation::legacy_status)
            .collect())
    }

    pub(in crate::local) fn invalidate_resource_sources(&self, runtime_id: &str) {
        self.resource_observations
            .borrow_mut()
            .invalidate_runtime(runtime_id);
        self.data_changes
            .publish(velune_application_api::DataTopic::ResourceLibrary);
    }
}

fn stale_observation() -> RuntimeError {
    Failure::new(crate::FailureClass::Stale, "资源来源已改变，请重新读取").into()
}
