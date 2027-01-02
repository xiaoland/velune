use super::*;
use crate::{RuntimeModelCatalog, RuntimeModelReadFailure};

/// Evidence for the exact execution target and model. An absent declaration
/// means unknown; a successful empty declaration means no selectable levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum EffortSource {
    NativeCatalog,
    ManagedConfiguration,
    ActiveSession,
    RuntimeCapability,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ModelEfforts {
    pub runtime_id: String,
    pub model: Option<ModelSelection>,
    pub source: EffortSource,
    pub conversation_id: Option<String>,
    pub space: Option<String>,
    pub catalog_model: Option<String>,
    pub levels: Option<Vec<String>>,
    pub observed_at_ms: Option<i64>,
    pub fresh: bool,
    pub failure: Option<RuntimeModelReadFailure>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum EffortStatus {
    Unread,
    Retained,
    Failed,
    Empty,
    Ready,
}

#[uniffi::export]
pub fn effort_status(observation: Option<ModelEfforts>) -> EffortStatus {
    let Some(observation) = observation else {
        return EffortStatus::Unread;
    };
    if observation.failure.is_some() {
        EffortStatus::Failed
    } else if let Some(levels) = observation.confirmed_levels() {
        if levels.is_empty() {
            EffortStatus::Empty
        } else {
            EffortStatus::Ready
        }
    } else if observation.levels.is_some() {
        EffortStatus::Retained
    } else {
        EffortStatus::Unread
    }
}

impl ModelEfforts {
    pub fn new(runtime_id: String, model: Option<ModelSelection>, source: EffortSource) -> Self {
        Self {
            runtime_id,
            model,
            source,
            conversation_id: None,
            space: None,
            catalog_model: None,
            levels: None,
            observed_at_ms: None,
            fresh: false,
            failure: None,
        }
    }

    pub fn known(mut self, levels: Option<Vec<String>>, observed_at_ms: i64) -> Self {
        self.levels = levels;
        self.observed_at_ms = Some(observed_at_ms);
        self.fresh = true;
        self
    }

    pub fn matches(&self, runtime_id: &str, model: Option<&ModelSelection>) -> bool {
        self.runtime_id == runtime_id && self.model.as_ref() == model
    }

    pub fn confirmed_levels(&self) -> Option<&[String]> {
        if self.fresh && self.failure.is_none() {
            self.levels.as_deref()
        } else {
            None
        }
    }

    /// The only membership admission rule. Retained values are display evidence.
    pub fn allows(&self, kind: Option<RuntimeKind>, level: &str) -> bool {
        if kind.is_some_and(|kind| !kind.accepts_effort(level)) {
            return false;
        }
        self.confirmed_levels()
            .is_none_or(|levels| levels.iter().any(|offered| offered == level))
    }

    pub fn from_catalog(
        runtime_id: String,
        runtime_kind: Option<RuntimeKind>,
        model: Option<ModelSelection>,
        follows_unknown_model: bool,
        catalog: &RuntimeModelCatalog,
    ) -> Self {
        let mut evidence = Self::new(runtime_id, model, EffortSource::NativeCatalog);
        evidence.scope_from(catalog);
        if catalog.scope.as_ref().is_some_and(|scope| {
            scope.runtime_id != evidence.runtime_id
                || (runtime_kind == Some(RuntimeKind::ClaudeCode)
                    && scope.catalog_model.is_some()
                    && scope.catalog_model.as_deref()
                        != evidence.model.as_ref().and_then(|model| match model {
                            ModelSelection::Native { model_id, .. } => Some(model_id.as_str()),
                            _ => None,
                        }))
        }) {
            return Self::new(
                evidence.runtime_id,
                evidence.model,
                EffortSource::NativeCatalog,
            );
        }
        evidence.failure = catalog.failure.clone();
        if let Some(known) = &catalog.last_good {
            evidence.observed_at_ms = Some(known.observed_at_ms);
            evidence.fresh = catalog.fresh_models().is_some();
            evidence.levels = match evidence.model.as_ref() {
                Some(selection) => known
                    .models
                    .iter()
                    .find(|entry| &entry.selection == selection)
                    .and_then(|entry| entry.reasoning_efforts.clone()),
                None if follows_unknown_model => None,
                None => native_default_reasoning_levels(&known.models),
            };
        }
        evidence
    }

    fn scope_from(&mut self, catalog: &RuntimeModelCatalog) {
        if let Some(scope) = &catalog.scope {
            self.space.clone_from(&scope.space);
            self.catalog_model.clone_from(&scope.catalog_model);
        }
    }
}

pub(super) fn effort_for_target(
    input: &NextTurnInput,
    model: Option<ModelSelection>,
    follows_unknown_model: bool,
) -> ModelEfforts {
    let kind = input.runtime_type.as_ref().map(|kind| kind.id);
    let known = input
        .known_efforts
        .as_ref()
        .filter(|known| known.matches(&input.runtime_id, model.as_ref()));
    if let Some(known) = known.filter(|known| known.source != EffortSource::NativeCatalog) {
        return known.clone();
    }
    if matches!(kind, Some(RuntimeKind::Acp | RuntimeKind::DeepSeek)) {
        return ModelEfforts::new(
            input.runtime_id.clone(),
            model,
            EffortSource::RuntimeCapability,
        )
        .known(Some(vec![]), 0);
    }
    if let Some(observation) = &input.catalog {
        return ModelEfforts::from_catalog(
            input.runtime_id.clone(),
            kind,
            model,
            follows_unknown_model,
            observation,
        );
    }
    known.cloned().unwrap_or_else(|| {
        ModelEfforts::new(input.runtime_id.clone(), model, EffortSource::NativeCatalog)
    })
}
