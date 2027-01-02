use super::*;
use serde::{Deserialize, Serialize};

fn logical_handoff_source(
    links: &[crate::config::ConversationLink],
    logical_runtime_id: &str,
    conversation_id: &str,
) -> Result<(String, String), RuntimeError> {
    if let Some(link) = links.iter().find(|link| link.id == conversation_id) {
        if link
            .segments
            .first()
            .is_none_or(|segment| segment.runtime_instance_id != logical_runtime_id)
        {
            return Err(RuntimeError::invalid("会话来源运行时与共享身份不匹配"));
        }
        let segment = link
            .segments
            .last()
            .ok_or_else(|| RuntimeError::invalid("会话链接没有物理来源"))?;
        let native_id = if segment.runtime_type_id == RuntimeKind::Codex166 {
            segment
                .native_conversation_id
                .strip_prefix(&format!("{}:", segment.runtime_instance_id))
                .unwrap_or(&segment.native_conversation_id)
        } else {
            &segment.native_conversation_id
        };
        Ok((segment.runtime_instance_id.clone(), native_id.to_owned()))
    } else {
        let prefix = format!("{logical_runtime_id}:");
        let native_id = conversation_id
            .strip_prefix(&prefix)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                RuntimeError::invalid_conversation_id(conversation_id, logical_runtime_id)
            })?
            .to_owned();
        Ok((logical_runtime_id.to_owned(), native_id))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ForkRecord {
    work_id: String,
    source_runtime_id: String,
    source_native_id: String,
    source_home: PathBuf,
    temporary_thread_id: Option<String>,
    temporary_fingerprint: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ForkRegistryDisk {
    schema_version: u32,
    records: Vec<ForkRecord>,
}

pub(crate) struct ForkRegistry {
    path: PathBuf,
    records: Result<Vec<ForkRecord>, String>,
}

#[derive(Clone)]
pub(crate) struct ForkRecoveryPlan {
    pub work_id: String,
    pub source_runtime_id: String,
    pub source_native_id: String,
    pub source_home: PathBuf,
    pub temporary_thread_id: Option<String>,
    pub temporary_fingerprint: Option<String>,
}

impl ForkRegistry {
    pub(crate) fn open(home: &Path) -> Self {
        let path = home.join("portable-handoff-forks.json");
        let records = Self::load(&path).map_err(|error| {
            tracing::warn!(target: "velune_application", event = "handoff_fork_registry_unavailable", detail = %error);
            error.to_string()
        });
        Self { path, records }
    }

    fn load(path: &Path) -> Result<Vec<ForkRecord>, RuntimeError> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let disk: ForkRegistryDisk = serde_json::from_slice(&bytes)?;
        if disk.schema_version != 1 {
            return Err(RuntimeError::invalid(
                "摘要副本登记格式不受支持，原文件已保留",
            ));
        }
        let mut work_ids = std::collections::HashSet::new();
        for record in &disk.records {
            if record.work_id.trim().is_empty()
                || record.source_runtime_id.trim().is_empty()
                || record.source_native_id.trim().is_empty()
                || !record.source_home.is_absolute()
                || !work_ids.insert(&record.work_id)
            {
                return Err(RuntimeError::invalid("摘要副本登记身份无效，原文件已保留"));
            }
        }
        Ok(disk.records)
    }

    fn save(&mut self, records: Vec<ForkRecord>) -> Result<(), RuntimeError> {
        self.records.as_ref().map_err(|detail| {
            RuntimeError::invalid_message(format!("无法更新摘要副本登记：{detail}"))
        })?;
        let disk = ForkRegistryDisk {
            schema_version: 1,
            records: records.clone(),
        };
        crate::repository::commit(&self.path, &serde_json::to_vec_pretty(&disk)?)?;
        self.records = Ok(records);
        Ok(())
    }

    pub(crate) fn begin(
        &mut self,
        work_id: &str,
        source_runtime_id: &str,
        source_native_id: &str,
        source_home: &Path,
    ) -> Result<(), RuntimeError> {
        let current = self.records.as_ref().map_err(|detail| {
            RuntimeError::invalid_message(format!("无法读取摘要副本登记：{detail}"))
        })?;
        if current.iter().any(|record| record.work_id == work_id) {
            return Err(RuntimeError::invalid("摘要作业身份重复"));
        }
        let mut records = current.clone();
        records.push(ForkRecord {
            work_id: work_id.to_owned(),
            source_runtime_id: source_runtime_id.to_owned(),
            source_native_id: source_native_id.to_owned(),
            source_home: source_home.to_owned(),
            temporary_thread_id: None,
            temporary_fingerprint: None,
        });
        self.save(records)
    }

    pub(crate) fn observe_temporary(
        &mut self,
        work_id: &str,
        temporary_thread_id: &str,
        fingerprint: Option<&str>,
    ) -> Result<(), RuntimeError> {
        self.observe_temporary_artifact(work_id, Some(temporary_thread_id), fingerprint)
    }

    pub(crate) fn observe_temporary_artifact(
        &mut self,
        work_id: &str,
        temporary_thread_id: Option<&str>,
        fingerprint: Option<&str>,
    ) -> Result<(), RuntimeError> {
        let current = self.records.as_ref().map_err(|detail| {
            RuntimeError::invalid_message(format!("无法读取摘要副本登记：{detail}"))
        })?;
        let index = current
            .iter()
            .position(|record| record.work_id == work_id)
            .ok_or_else(|| RuntimeError::invalid("摘要副本登记已过期"))?;
        let record = &current[index];
        if temporary_thread_id.is_none_or(|id| record.temporary_thread_id.as_deref() == Some(id))
            && fingerprint
                .is_none_or(|digest| record.temporary_fingerprint.as_deref() == Some(digest))
        {
            return Ok(());
        }
        let mut records = current.clone();
        let record = &mut records[index];
        if let Some(temporary_thread_id) = temporary_thread_id {
            record.temporary_thread_id = Some(temporary_thread_id.to_owned());
        }
        if let Some(fingerprint) = fingerprint {
            record.temporary_fingerprint = Some(fingerprint.to_owned());
        }
        self.save(records)
    }

    pub(crate) fn finish(&mut self, work_id: &str) -> Result<(), RuntimeError> {
        let current = self.records.as_ref().map_err(|detail| {
            RuntimeError::invalid_message(format!("无法读取摘要副本登记：{detail}"))
        })?;
        if !current.iter().any(|record| record.work_id == work_id) {
            return Ok(());
        }
        let records = current
            .iter()
            .filter(|record| record.work_id != work_id)
            .cloned()
            .collect();
        self.save(records)
    }

    pub(crate) fn recovery_plans(&self) -> Result<Vec<ForkRecoveryPlan>, RuntimeError> {
        let records = self.records.as_ref().map_err(|detail| {
            RuntimeError::invalid_message(format!("无法读取摘要副本登记：{detail}"))
        })?;
        Ok(records
            .iter()
            .map(|record| ForkRecoveryPlan {
                work_id: record.work_id.clone(),
                source_runtime_id: record.source_runtime_id.clone(),
                source_native_id: record.source_native_id.clone(),
                source_home: record.source_home.clone(),
                temporary_thread_id: record.temporary_thread_id.clone(),
                temporary_fingerprint: record.temporary_fingerprint.clone(),
            })
            .collect())
    }
}

#[derive(Clone)]
pub(crate) struct HandoffRequirementSource {
    pub physical_runtime_id: String,
    pub history: HistoryConfig,
    pub native: NativeConfig,
    pub native_id: String,
}

impl CoreRuntime {
    pub(crate) fn handoff_recovery_history(
        &self,
        runtime_id: &str,
        expected_home: &Path,
    ) -> Result<Option<HistoryConfig>, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .configured_instance()?;
        if runtime.type_id != RuntimeKind::Codex166 {
            return Ok(None);
        }
        let config = self.history_configuration(runtime)?;
        if config.home != expected_home {
            return Ok(None);
        }
        Ok(Some(config))
    }

    pub(crate) fn handoff_summary_basis(
        &self,
        source_runtime_id: &str,
        source_model_id: &str,
        source_provider_id: &str,
    ) -> velune_application_api::NextTurnInput {
        let gateway = self
            .resolve_runtime_address(source_runtime_id)
            .configured_instance()
            .ok()
            .and_then(|runtime| {
                self.public_gateways()
                    .into_iter()
                    .find(|gateway| gateway.id == runtime.gateway_id)
            });
        let (providers, routes) = gateway
            .map(|gateway| (gateway.providers, gateway.routes))
            .unwrap_or_default();
        velune_application_api::NextTurnInput {
            runtime_id: source_runtime_id.to_owned(),
            runtime_type: runtime_types()
                .into_iter()
                .find(|descriptor| descriptor.id == RuntimeKind::Codex166),
            providers,
            catalog: None,
            known_efforts: None,
            permission_options: None,
            turn_settings: vec![crate::conversation::TurnSettings {
                runtime_id: Some(source_runtime_id.to_owned()),
                model: Some(source_model_id.to_owned()),
                effort: None,
                permission_mode: None,
                model_provider: None,
                model_selection: Some(crate::ModelSelection::Native {
                    provider_id: Some(source_provider_id.to_owned()),
                    model_id: source_model_id.to_owned(),
                }),
            }],
            conversation_runtime_id: Some(source_runtime_id.to_owned()),
            same_account_model_keys: Vec::new(),
            model_record_key: None,
            kept: None,
            runtime_choices: None,
            agent_permission: None,
            new_conversation: Default::default(),
            routes,
        }
    }

    /// The source provider must remain able to decrypt its thread. Project only
    /// choices which can be executed with that provider from the shared observation.
    pub(crate) fn handoff_summary_observation(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        source_provider_id: &str,
    ) -> Result<velune_application_api::RuntimeModelCatalog, RuntimeError> {
        let mut observation = self.read_runtime_model_observation(
            runtime_id,
            Some(conversation_id),
            None,
            None,
            velune_application_api::RuntimeModelReadMode::Observe,
        )?;
        if let Some(known) = &mut observation.last_good {
            let runtime = self
                .resolve_runtime_address(runtime_id)
                .require_available()?
                .into_execution()
                .0;
            known.models.retain(|model| {
                self.handoff_summary_native_model(
                    runtime.instance(),
                    conversation_id,
                    source_provider_id,
                    &model.selection,
                    true,
                )
                .is_some()
            });
        }
        Ok(observation)
    }

    pub(crate) fn handoff_summary_native_model(
        &self,
        runtime: &RuntimeInstance,
        conversation_id: &str,
        source_provider_id: &str,
        selection: &crate::ModelSelection,
        observed_only: bool,
    ) -> Option<velune_agent_runtime::native::RuntimeModel> {
        use crate::ModelSelection;
        let mapped = match selection {
            ModelSelection::Managed { model_record_key }
                if source_provider_id == "velune"
                    && self
                        .following_model_selection(&runtime.id, conversation_id, None)
                        .ok()
                        .flatten()
                        .as_ref()
                        == Some(selection) =>
            {
                let gateway = self
                    .gateways
                    .iter()
                    .find(|gateway| gateway.id == runtime.gateway_id)?;
                let resolved = gateway.resolve_dispatch(model_record_key).ok()?;
                ModelSelection::Native {
                    provider_id: Some(source_provider_id.into()),
                    model_id: resolved.model().provider_model_id.clone(),
                }
            }
            ModelSelection::Managed { .. } => self
                .codex_same_account_selection(runtime, conversation_id, selection, observed_only)
                .ok()
                .flatten()?,
            _ => selection.clone(),
        };
        match mapped {
            ModelSelection::Native {
                provider_id: Some(provider),
                model_id,
            } if provider == source_provider_id => {
                Some(velune_agent_runtime::native::RuntimeModel {
                    provider_id: Some(provider),
                    name: model_id.clone(),
                    id: model_id,
                })
            }
            ModelSelection::Native {
                provider_id: None,
                model_id,
            } => Some(velune_agent_runtime::native::RuntimeModel {
                provider_id: Some(source_provider_id.to_owned()),
                name: model_id.clone(),
                id: model_id,
            }),
            _ => None,
        }
    }

    pub(crate) fn handoff_summary_selection(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        provider: &str,
        selection: Option<crate::ModelSelection>,
        effort: Option<&str>,
    ) -> Result<Option<velune_agent_runtime::native::RuntimeModel>, RuntimeError> {
        let observation = self
            .handoff_summary_observation(runtime_id, conversation_id, provider)
            .unwrap_or_default();
        let Some(selection) = velune_application_api::identify_runtime_model(
            selection,
            observation.retained_models().unwrap_or_default().to_vec(),
        ) else {
            return Ok(None);
        };
        if let Some(models) = observation.fresh_models() {
            if !models
                .iter()
                .any(|candidate| candidate.selection == selection)
            {
                return Err(RuntimeError::invalid("所选摘要模型不可用"));
            }
        }
        let evidence = velune_application_api::ModelEfforts::from_catalog(
            runtime_id.to_owned(),
            Some(RuntimeKind::Codex166),
            Some(selection.clone()),
            false,
            &observation,
        );
        if effort.is_some_and(|level| !evidence.allows(Some(RuntimeKind::Codex166), level)) {
            return Err(RuntimeError::invalid("所选摘要模型不支持此推理强度"));
        }
        let (runtime, _) = self
            .resolve_runtime_address(runtime_id)
            .require_available()?
            .into_execution();
        self.handoff_summary_native_model(
            runtime.instance(),
            conversation_id,
            provider,
            &selection,
            false,
        )
        .map(Some)
        .ok_or_else(|| RuntimeError::invalid("摘要模型必须能使用来源会话当前 provider"))
    }

    pub(crate) fn validate_handoff_addresses(
        &self,
        source_runtime_id: &str,
        conversation_id: &str,
        target_runtime_id: Option<&str>,
    ) -> Result<(), RuntimeError> {
        self.conversation_source_address(source_runtime_id, conversation_id)?;
        if let Some(target) = target_runtime_id {
            self.resolve_runtime_address(target).require_available()?;
        }
        Ok(())
    }

    pub(crate) fn handoff_requirement_source(
        &self,
        source_runtime_id: &str,
        conversation_id: &str,
        target_runtime_id: &str,
    ) -> Result<Option<HandoffRequirementSource>, RuntimeError> {
        let (target, _) = self
            .resolve_runtime_address(target_runtime_id)
            .require_available()?
            .into_execution();
        let target = target.instance();
        let source = self.conversation_source_address(source_runtime_id, conversation_id)?;
        let (physical_runtime_id, native_id) = logical_handoff_source(
            &self.conversation_links,
            &source.source_runtime_id,
            conversation_id,
        )?;
        let source = self
            .resolve_runtime_address(&physical_runtime_id)
            .require_configured()?
            .instance();
        if !source.enabled {
            return Err(RuntimeError::invalid("历史来源代理已停用"));
        }
        if source.type_id != RuntimeKind::Codex166
            || !matches!(target.type_id, RuntimeKind::Codex166 | RuntimeKind::Pi)
        {
            return Ok(None);
        }
        Ok(Some(HandoffRequirementSource {
            physical_runtime_id,
            history: self.history_configuration(source)?,
            native: self.native_config(source, None)?,
            native_id,
        }))
    }
}

#[cfg(test)]
#[path = "handoff_summary_tests.rs"]
mod tests;
