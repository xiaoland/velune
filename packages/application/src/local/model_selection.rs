use super::*;
use crate::conversation::{ConversationSnapshot, TurnSettings};
use crate::{ModelSelection, RuntimeModel};
use velune_agent_runtime::creation::{DataRetention, Retained};
use velune_agent_runtime::native::CLAUDE_EFFORT_LEVELS;
use velune_agent_runtime::projects::{CohubSpaceRuntimeReadFailure, NativeProject};
use velune_application_api::{CohubAgent, PermissionOptions};
use velune_conversation::NativeModelProvider;

mod cache;
pub(super) use cache::ModelCatalogs;
use cache::{CatalogKey, CatalogLookup, Identity, Observed};

pub(crate) enum RuntimeCatalog {
    Ready(Retained<Vec<RuntimeModel>>),
    Load(Box<RuntimeCatalogRead>),
}

/// When a list was read (unknown for one that is not remembered), and the latest
/// refresh since then if it failed.
#[derive(Default)]
pub(crate) struct Observation {
    pub(crate) at_ms: Option<u64>,
    /// A read of a newer list is under way.
    pub(crate) refreshing: bool,
    pub(crate) failed: Option<velune_application_api::RuntimeModelRefreshFailure>,
}

/// The service's view of a catalog: observations are shared between clients.
pub(crate) enum SharedRuntimeCatalog {
    /// The list, and when it was observed (unknown for a list that is not remembered).
    Ready(Retained<Vec<RuntimeModel>>, Observation),
    /// Read it, then answer. The read is shared by every client that asks meanwhile.
    Load(Box<RuntimeCatalogRead>),
    /// Answer with the last observation now and read a fresh one behind it.
    Refresh(
        Retained<Vec<RuntimeModel>>,
        Observation,
        Box<RuntimeCatalogRead>,
    ),
    /// Nothing is remembered and the latest read failed moments ago: say so again
    /// instead of reading again for every client.
    Failed(velune_application_api::Failure),
    /// Another client's read of the same catalog is in progress.
    Join(u64),
    /// Nothing is known and the source is slow to ask (an agent that must be started):
    /// answer with an empty, still-refreshing list and read it behind the answer.
    /// `None` when that read is already under way.
    Probing(Option<Box<RuntimeCatalogRead>>),
}

pub(crate) struct RuntimeCatalogRead {
    runtime: RuntimeInstance,
    execution: runtime_execution::ResolvedExecution,
    preparation: runtime_execution::ExecutionPreparation,
    reader: CatalogReader,
    cohub_cache: Option<(CatalogKey, Identity, u64)>,
    flight: Option<u64>,
}

impl RuntimeCatalogRead {
    pub(crate) fn flight(&self) -> Option<u64> {
        self.flight
    }
}

enum CatalogReader {
    Pi(PiConfig),
    /// Starts the agent, opens a throwaway session to see its model options, closes it.
    Acp(velune_agent_runtime::acp::Config, std::path::PathBuf),
    Native(NativeConfig, Option<String>),
    Cohub(
        velune_agent_runtime::cohub::CohubConfig,
        Option<String>,
        Option<CohubAgent>,
    ),
}

pub(crate) struct LoadedRuntimeCatalog {
    pub(crate) permission_mode: Option<String>,
    runtime: RuntimeInstance,
    execution: runtime_execution::ResolvedExecution,
    prepared_resources: Option<runtime_execution::RemoteResourcesKey>,
    cohub_cache: Option<(CatalogKey, Identity, u64)>,
    flight: Option<u64>,
    models: Result<Retained<Vec<velune_agent_runtime::native::ModelOption>>, RuntimeError>,
}

impl LoadedRuntimeCatalog {
    pub(crate) fn flight(&self) -> Option<u64> {
        self.flight
    }

    /// Where the read's result would be remembered.
    pub(crate) fn remembered_as(&self) -> Option<(CatalogKey, Identity)> {
        self.cohub_cache
            .as_ref()
            .map(|(key, identity, _)| (key.clone(), identity.clone()))
    }
}

impl RuntimeCatalogRead {
    pub(crate) fn load(self) -> LoadedRuntimeCatalog {
        let mut permission_mode = None;
        let mut prepared_resources = None;
        let models = (|| {
            prepared_resources = self.preparation.prepare()?;
            match self.reader {
                CatalogReader::Pi(config) => {
                    let mut client = pi::Client::spawn(config)
                        .map_err(|error| RuntimeError::context("Pi 模型目录", error))?;
                    let result = client.models();
                    let shutdown = client.shutdown();
                    let native =
                        result.map_err(|error| RuntimeError::context("Pi 模型目录", error))?;
                    shutdown
                        .map_err(|error| RuntimeError::context("Pi 模型目录连接关闭", error))?;
                    Ok(Retained::from_parts(native, DataRetention::default()))
                }
                CatalogReader::Acp(config, cwd) => {
                    let mut client = velune_agent_runtime::acp::Client::connect(config)
                        .map_err(|error| RuntimeError::context("ACP 模型目录连接", error))?;
                    let native = client
                        .probe_models(&cwd, &self.runtime.id)
                        .map_err(|error| RuntimeError::context("ACP 模型目录", error));
                    permission_mode = client.permission_mode().map(str::to_owned);
                    let shutdown = client.shutdown();
                    let native = native?;
                    shutdown
                        .map_err(|error| RuntimeError::context("ACP 模型目录连接关闭", error))?;
                    Ok(Retained::from_parts(native, DataRetention::default()))
                }
                CatalogReader::Native(config, model) => {
                    NativeSession::probe_model_catalog(config, model.as_deref())
                        .map_err(|error| RuntimeError::context("原生模型目录", error))
                }
                CatalogReader::Cohub(mut config, space, agent) => {
                    if let Some(resources) = &prepared_resources {
                        config.resources_directory = resources.directory().to_owned();
                    }
                    let models = velune_agent_runtime::cohub::list_models(
                        &config,
                        space.as_deref(),
                        agent
                            .as_ref()
                            .map(|agent| (agent.harness.as_str(), agent.runtime_id.as_str())),
                    )
                    .map_err(|error| {
                        if error
                            .code()
                            .starts_with(CohubSpaceRuntimeReadFailure::CODE_PREFIX)
                        {
                            let mut failure = crate::Failure::new(
                                crate::FailureClass::Unavailable,
                                format!("Cohub 模型目录：{error}"),
                            );
                            failure.code = error.code().into();
                            failure.phase = CohubSpaceRuntimeReadFailure::PHASE.into();
                            RuntimeError::from(failure)
                        } else {
                            RuntimeError::context("Cohub 模型目录", error)
                        }
                    })?;
                    Ok(Retained::from_parts(models, DataRetention::default()))
                }
            }
        })();
        LoadedRuntimeCatalog {
            permission_mode,
            runtime: self.runtime,
            execution: self.execution,
            prepared_resources,
            cohub_cache: self.cohub_cache,
            flight: self.flight,
            models,
        }
    }
}

pub(super) struct PiBindingAliases {
    config: GatewayConfig,
    model_keys: std::collections::HashMap<String, String>,
}

#[cfg(test)]
mod edit_model_tests;
#[cfg(test)]
mod turn_resolution_tests;

#[derive(Clone, Copy)]
pub(super) enum ConversationStart {
    New,
    Resume,
    ForkConnection,
}

fn accepts_effort(kind: RuntimeKind, effort: &str) -> bool {
    match kind {
        RuntimeKind::Codex166 | RuntimeKind::Cohub | RuntimeKind::Devin => {
            !effort.trim().is_empty() && !effort.chars().any(char::is_control)
        }
        RuntimeKind::ClaudeCode => CLAUDE_EFFORT_LEVELS.contains(&effort),
        RuntimeKind::Pi => pi::PI_THINKING_LEVELS.contains(&effort),
        RuntimeKind::DeepSeek | RuntimeKind::Acp => false,
    }
}

fn catalog_effort_levels(
    catalog: &[RuntimeModel],
    selection: Option<&ModelSelection>,
) -> Option<Vec<String>> {
    match selection {
        Some(selection) => catalog
            .iter()
            .find(|model| &model.selection == selection)
            .map(|model| model.reasoning_efforts.clone()),
        None => velune_application_api::native_default_reasoning_levels(catalog),
    }
}

fn runtime_model(
    kind: RuntimeKind,
    option: velune_agent_runtime::native::ModelOption,
) -> RuntimeModel {
    RuntimeModel {
        selection: ModelSelection::Native {
            provider_id: option.model.provider_id,
            model_id: option.model.id,
        },
        name: option.model.name,
        provider_model_id: None,
        reasoning_efforts: option
            .reasoning_efforts
            .into_iter()
            .filter(|level| accepts_effort(kind, level))
            .collect(),
        is_default: option.is_default,
        managed_unavailable: None,
    }
}

fn effort_channel_supported(kind: RuntimeKind) -> bool {
    !matches!(kind, RuntimeKind::DeepSeek | RuntimeKind::Acp)
}

mod catalog;
mod effort;
mod permissions;
mod preparation;
mod presentation;
mod same_account;
mod turn_options;
pub(super) use turn_options::{TurnOptions, TurnPurpose};
mod validation;

#[cfg(all(test, unix))]
mod same_account_tests;
