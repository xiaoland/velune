use super::*;

pub(super) enum Catalog {
    Pending { managed: Vec<RuntimeModel> },
    Observed(Vec<RuntimeModel>),
}

struct ClaudeAlias {
    selection: ModelSelection,
    efforts: Option<Vec<String>>,
}

#[derive(Clone, Copy)]
pub(crate) enum ModelSource {
    History,
    Follow,
    Alias,
    Default,
    Explicit,
}

impl ModelSource {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::History => "history",
            Self::Follow => "follow_current",
            Self::Alias => "alias",
            Self::Default => "default",
            Self::Explicit => "explicit",
        }
    }
}

pub(super) struct Selection {
    pub(super) source: ModelSource,
    pub(super) models: Vec<RuntimeModel>,
    pub(super) model: Option<ModelSelection>,
    pub(super) current_model: Option<ModelSelection>,
    pub(super) model_name: Option<String>,
    pub(super) chosen_model_unavailable: bool,
    pub(super) model_unavailable_reason: Option<ManagedModelUnavailableReason>,
    pub(super) model_unavailable: Option<ModelSelection>,
    /// None means the host still needs to establish the available levels.
    pub(super) efforts: Option<Vec<String>>,
}

impl Catalog {
    pub(super) fn for_target(
        catalog: Option<Vec<RuntimeModel>>,
        providers: &[ProviderSummary],
        routes: &[crate::config::ModelRoute],
    ) -> Self {
        match catalog {
            Some(mut models) => {
                annotate_managed_models(&mut models, providers, routes);
                Self::Observed(models)
            }
            None => Self::Pending {
                managed: managed_models(providers, routes),
            },
        }
    }

    fn models(&self) -> &[RuntimeModel] {
        match self {
            Self::Observed(models) | Self::Pending { managed: models } => models,
        }
    }

    fn offered(&self, selection: &ModelSelection) -> Option<&RuntimeModel> {
        self.models()
            .iter()
            .find(|model| &model.selection == selection)
    }

    /// Choices saved before native catalogs named their provider lack one. They
    /// denote the only native model with that id; several candidates stay unresolved.
    pub(super) fn identify_saved(&self, choice: &mut TurnChoice) {
        let Some(
            selection @ ModelSelection::Native {
                provider_id: None, ..
            },
        ) = &choice.model
        else {
            return;
        };
        if self.offered(selection).is_some() {
            return;
        }
        let ModelSelection::Native { model_id: id, .. } = selection else {
            return;
        };
        let mut named = self.models().iter().filter(
            |model| matches!(&model.selection, ModelSelection::Native { model_id, .. } if model_id == id),
        );
        if let (Some(model), None) = (named.next(), named.next()) {
            choice.model = Some(model.selection.clone());
        }
    }

    fn accepts(&self, selection: &ModelSelection) -> bool {
        match self.offered(selection) {
            Some(model) => model.managed_unavailable.is_none(),
            None => matches!(self, Self::Pending { .. }),
        }
    }

    fn unavailable_reason(
        &self,
        selection: &ModelSelection,
    ) -> Option<ManagedModelUnavailableReason> {
        if self.accepts(selection) {
            return None;
        }
        Some(match self.offered(selection) {
            Some(model) => model
                .managed_unavailable
                .unwrap_or(ManagedModelUnavailableReason::Missing),
            None => ManagedModelUnavailableReason::Missing,
        })
    }

    fn hard_unavailable_reason(
        &self,
        selection: &ModelSelection,
    ) -> Option<ManagedModelUnavailableReason> {
        let reason = self.unavailable_reason(selection)?;
        (reason != ManagedModelUnavailableReason::Missing).then_some(reason)
    }

    pub(super) fn resolve(
        mut self,
        input: &NextTurnInput,
        preferences: &Preferences<'_>,
    ) -> Selection {
        let runtime_kind = input.runtime_type.as_ref().map(|kind| kind.id);
        let managed_reason = |selection: &ModelSelection| match selection {
            ModelSelection::Managed { model_record_key } => {
                managed_model_unavailability(&input.providers, &input.routes, model_record_key)
            }
            _ => None,
        };
        let latest = self.latest_turn_model(input);
        let alias = self.include_claude_alias(runtime_kind, latest.as_ref());
        let history_model = input.turn_settings.iter().rev().find(|settings| {
            settings.runtime_id.as_deref() == Some(input.runtime_id.as_str())
                && (settings.model.is_some() || settings.model_selection.is_some())
        });
        let recorded = input
            .model_record_key
            .as_ref()
            .filter(|_| {
                history_model
                    .is_none_or(|settings| settings.model_provider.as_deref() == Some("velune"))
                    && input.conversation_runtime_id.as_deref() == Some(input.runtime_id.as_str())
            })
            .map(|key| ModelSelection::Managed {
                model_record_key: key.clone(),
            });
        let confirmed_gateway = history_model
            .and_then(|settings| confirmed_gateway_history_model(&input.providers, settings));
        let mut blocked: Option<(ModelSelection, ManagedModelUnavailableReason)> = None;
        let mut first_available = {
            let mut result = None;
            for candidate in [latest, recorded, confirmed_gateway].into_iter().flatten() {
                if let Some(reason) = managed_reason(&candidate) {
                    blocked = Some((candidate, reason));
                    break;
                }
                if self.accepts(&candidate) {
                    result = Some(candidate);
                    break;
                }
                if let Some(reason) = self.hard_unavailable_reason(&candidate) {
                    blocked = Some((candidate, reason));
                    break;
                }
            }
            result
        };
        if blocked.is_some() {
            first_available = None;
        }
        let current_model = first_available;
        let catalog_default = match &self {
            Self::Pending { .. } => None,
            Self::Observed(models) => models
                .iter()
                .find(|model| model.is_default)
                .map(|model| &model.selection),
        };
        let chosen = preferences.choice.model.as_ref();
        // An explicit, rejected request has no executable model. Keep the
        // current model for the "follow current" action, never for delivery.
        let mut unavailable = chosen.and_then(|model| {
            managed_reason(model)
                .or_else(|| self.unavailable_reason(model))
                .map(|reason| (model.clone(), reason))
        });
        let model = match chosen {
            Some(model) => (unavailable.is_none() && self.accepts(model)).then(|| model.clone()),
            None if blocked.is_none() => current_model.clone().or_else(|| {
                (!preferences.following)
                    .then(|| catalog_default.cloned())
                    .flatten()
            }),
            None => None,
        };
        if chosen.is_none() && unavailable.is_none() {
            unavailable = blocked.clone();
        }
        let unavailable_selection = unavailable.as_ref().map(|(selection, _)| selection.clone());
        let model_unavailable_reason = unavailable.as_ref().map(|(_, reason)| *reason);
        let model_unavailable = unavailable_selection.clone();
        let chosen_model_unavailable =
            model.is_none() && (chosen.is_some() || model_unavailable_reason.is_some());
        let source = if input
            .kept
            .as_ref()
            .is_some_and(|choice| choice.model.is_some())
        {
            ModelSource::Explicit
        } else if chosen.is_some() {
            ModelSource::Default
        } else if current_model.is_some() {
            if alias.is_some() {
                ModelSource::Alias
            } else {
                ModelSource::History
            }
        } else if preferences.following {
            ModelSource::Follow
        } else {
            ModelSource::Default
        };
        let model_name = chosen
            .or(unavailable_selection.as_ref())
            .or(model.as_ref())
            .and_then(|model| match self.offered(model) {
                Some(offered) => Some(offered.name.clone()),
                None => match model {
                    ModelSelection::Native { model_id, .. } => Some(model_id.clone()),
                    ModelSelection::Managed { .. } => None,
                },
            });
        let efforts = match (&self, model.as_ref()) {
            _ if chosen_model_unavailable => None,
            _ if matches!(runtime_kind, Some(RuntimeKind::Acp | RuntimeKind::DeepSeek)) => {
                Some(Vec::new())
            }
            (Self::Pending { .. }, _) => input
                .known_efforts
                .as_ref()
                .filter(|known| known.model == model)
                .map(|known| known.levels.clone()),
            (Self::Observed(_), None) if preferences.following && chosen.is_none() => None,
            (Self::Observed(models), None) => native_default_reasoning_levels(models),
            (Self::Observed(_), Some(selection))
                if alias
                    .as_ref()
                    .is_some_and(|alias| &alias.selection == selection) =>
            {
                alias.and_then(|alias| alias.efforts)
            }
            (Self::Observed(_), Some(selection)) => self
                .offered(selection)
                .map(|model| model.reasoning_efforts.clone()),
        };
        let efforts =
            efforts.filter(|levels| runtime_kind != Some(RuntimeKind::Devin) || !levels.is_empty());
        let models = match self {
            Self::Observed(models) | Self::Pending { managed: models } => models,
        }
        .into_iter()
        .filter(|model| {
            !matches!(
                model.managed_unavailable,
                Some(
                    ManagedModelUnavailableReason::ProviderDisabled
                        | ManagedModelUnavailableReason::RouteDisabled
                )
            )
        })
        .collect();
        Selection {
            source,
            models,
            model,
            current_model,
            model_name,
            chosen_model_unavailable,
            model_unavailable_reason,
            model_unavailable,
            efforts,
        }
    }

    fn include_claude_alias(
        &mut self,
        kind: Option<RuntimeKind>,
        latest: Option<&ModelSelection>,
    ) -> Option<ClaudeAlias> {
        let current @ ModelSelection::Native { model_id, .. } = latest? else {
            return None;
        };
        if kind != Some(RuntimeKind::ClaudeCode) || self.offered(current).is_some() {
            return None;
        }
        let Self::Observed(models) = self else {
            return None;
        };
        let efforts = common_native_reasoning_levels(models);
        let alias = RuntimeModel {
            selection: current.clone(),
            name: model_id.clone(),
            provider_model_id: None,
            reasoning_efforts: efforts.clone().unwrap_or_default(),
            is_default: false,
            managed_unavailable: None,
        };
        models.insert(0, alias);
        Some(ClaudeAlias {
            selection: current.clone(),
            efforts,
        })
    }

    fn latest_turn_model(&self, input: &NextTurnInput) -> Option<ModelSelection> {
        let settings = input.turn_settings.iter().rev().find(|settings| {
            settings.runtime_id.as_deref() == Some(input.runtime_id.as_str())
                && (settings.model.is_some() || settings.model_selection.is_some())
        })?;
        settings.model_selection.clone()
    }
}

/// A native record that explicitly names Velune's gateway can recover a
/// missing binding only when its physical model identifies one managed model.
pub fn confirmed_gateway_history_model(
    providers: &[ProviderSummary],
    settings: &TurnSettings,
) -> Option<ModelSelection> {
    if settings.model_provider.as_deref() != Some("velune") || settings.model_selection.is_some() {
        return None;
    }
    let recorded = settings.model.as_deref()?;
    let speed = velune_conversation::model_variant::split_codex_speed(recorded);
    let physical = speed.as_ref().map_or(recorded, |(base, _)| base);
    let mut matches = providers
        .iter()
        .flat_map(|provider| &provider.models)
        .filter(|model| model.provider_model_id == physical);
    let model = matches.next()?;
    matches.next().is_none().then(|| ModelSelection::Managed {
        model_record_key: model.record_key.clone(),
    })
}

pub fn native_default_reasoning_levels(catalog: &[RuntimeModel]) -> Option<Vec<String>> {
    catalog
        .iter()
        .find(|model| model.is_default && matches!(model.selection, ModelSelection::Native { .. }))
        .map(|model| model.reasoning_efforts.clone())
        .or_else(|| common_native_reasoning_levels(catalog))
}

pub fn common_native_reasoning_levels(catalog: &[RuntimeModel]) -> Option<Vec<String>> {
    let mut native = catalog
        .iter()
        .filter(|model| matches!(model.selection, ModelSelection::Native { .. }));
    let first = native.next()?;
    let mut shared = first.reasoning_efforts.clone();
    let mut has_levels = !shared.is_empty();
    for model in native {
        has_levels |= !model.reasoning_efforts.is_empty();
        shared.retain(|level| model.reasoning_efforts.contains(level));
    }
    (!has_levels || !shared.is_empty()).then_some(shared)
}

pub fn managed_model_unavailability(
    providers: &[ProviderSummary],
    routes: &[crate::config::ModelRoute],
    key: &str,
) -> Option<ManagedModelUnavailableReason> {
    managed_model_unavailability_inner(providers, routes, key, &mut Default::default())
}

fn managed_model_unavailability_inner(
    providers: &[ProviderSummary],
    routes: &[crate::config::ModelRoute],
    key: &str,
    visiting: &mut std::collections::BTreeSet<String>,
) -> Option<ManagedModelUnavailableReason> {
    if let Some((provider, _)) = providers.iter().find_map(|provider| {
        provider
            .models
            .iter()
            .find(|model| model.record_key == key)
            .map(|model| (provider, model))
    }) {
        return (!provider.enabled).then_some(ManagedModelUnavailableReason::ProviderDisabled);
    }
    let Some(route) = routes.iter().find(|route| route.record_key == key) else {
        return Some(ManagedModelUnavailableReason::Missing);
    };
    if !route.enabled {
        return Some(ManagedModelUnavailableReason::RouteDisabled);
    }
    if !visiting.insert(route.record_key.clone()) {
        return Some(ManagedModelUnavailableReason::NoAvailableMembers);
    }
    let available = route.members.iter().any(|member| {
        managed_model_unavailability_inner(providers, routes, member, visiting).is_none()
    });
    visiting.remove(&route.record_key);
    (!available).then_some(ManagedModelUnavailableReason::NoAvailableMembers)
}

fn annotate_managed_models(
    models: &mut [RuntimeModel],
    providers: &[ProviderSummary],
    routes: &[crate::config::ModelRoute],
) {
    for model in models {
        if let ModelSelection::Managed { model_record_key } = &model.selection {
            model.managed_unavailable =
                managed_model_unavailability(providers, routes, model_record_key);
        }
    }
}

fn managed_models(
    providers: &[ProviderSummary],
    routes: &[crate::config::ModelRoute],
) -> Vec<RuntimeModel> {
    let mut models: Vec<_> = providers
        .iter()
        .flat_map(|provider| {
            provider
                .models
                .iter()
                .map(|model| RuntimeModel::managed(&provider.name, model, Vec::new()))
        })
        .collect();
    models.extend(routes.iter().map(|route| RuntimeModel {
        selection: ModelSelection::Managed {
            model_record_key: route.record_key.clone(),
        },
        name: route.name.clone(),
        provider_model_id: None,
        reasoning_efforts: Vec::new(),
        is_default: false,
        managed_unavailable: None,
    }));
    annotate_managed_models(&mut models, providers, routes);
    models
}
