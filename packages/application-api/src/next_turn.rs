use crate::config::NewConversationChoice;
use crate::conversation::{TranscriptTurn, TurnSettings};
use crate::{
    Failure, ManagedModelUnavailableReason, ModelSelection, PermissionMode, ProviderSummary,
    RuntimeComposerChoices, RuntimeKind, RuntimeModel, RuntimeTypeDescriptor, TurnChoice,
};
use serde::{Deserialize, Serialize};

mod effort;
mod models;
pub use effort::{EffortSource, EffortStatus, ModelEfforts, effort_status};
pub(crate) use models::ModelSource;
pub use models::{
    common_native_reasoning_levels, confirmed_gateway_history_model, managed_model_unavailability,
    native_default_reasoning_levels,
};

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct NextTurnInput {
    pub runtime_id: String,
    pub runtime_type: Option<RuntimeTypeDescriptor>,
    pub providers: Vec<ProviderSummary>,
    /// Direct managed models authenticated to the same account as the agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[uniffi(default = [])]
    pub same_account_model_keys: Vec<String>,
    #[uniffi(default = None)]
    pub catalog: Option<crate::RuntimeModelCatalog>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub known_efforts: Option<ModelEfforts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    /// A Space-scoped observation supplied by the host for derived Cohub agents.
    pub permission_options: Option<PermissionOptions>,
    #[uniffi(default = [])]
    pub turn_settings: Vec<TurnSettings>,
    #[uniffi(default = None)]
    pub conversation_runtime_id: Option<String>,
    #[uniffi(default = None)]
    pub model_record_key: Option<String>,
    #[uniffi(default = None)]
    pub kept: Option<TurnChoice>,
    #[uniffi(default = None)]
    pub runtime_choices: Option<RuntimeComposerChoices>,
    pub new_conversation: NewConversationChoice,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[uniffi(default = [])]
    pub routes: Vec<crate::config::ModelRoute>,
    /// Absent for snapshots of a complete turn, including history and queue edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub agent_permission: Option<crate::AgentPermissionDefault>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum PermissionOptions {
    Known { modes: Vec<PermissionMode> },
    Unknown { cause: Failure },
}

/// One target runtime owns the current settings and any reusable last choice.
/// A first turn instead starts from the new-conversation policy.
struct Preferences<'a> {
    choice: TurnChoice,
    agent_controls_effort: bool,
    current: Option<&'a TurnSettings>,
    following: bool,
}

impl Preferences<'_> {
    fn effort(&self, evidence: &ModelEfforts, kind: Option<RuntimeKind>) -> Option<String> {
        let levels = evidence.confirmed_levels()?;
        let selection = self.choice.model.as_ref();
        let current = self.current.filter(|settings| {
            let Some(selected) = selection else {
                return true;
            };
            if let Some(previous) = &settings.model_selection {
                return selected == previous;
            }
            settings.model.is_none()
        });
        let current = current.and_then(|settings| settings.effort.as_deref());
        if self.agent_controls_effort {
            return self
                .choice
                .effort
                .as_deref()
                .or(current)
                .filter(|value| evidence.allows(kind, value))
                .map(str::to_owned);
        }
        if self.following && selection.is_none() && self.choice.effort.is_none() {
            return current.map(str::to_owned);
        }
        self.choice
            .effort
            .as_deref()
            .into_iter()
            .chain(current)
            .chain(["medium"])
            .find(|candidate| evidence.allows(kind, candidate))
            .map(str::to_owned)
            .or_else(|| levels.get(levels.len().saturating_sub(1) / 2).cloned())
    }

    fn current_permission(&self, modes: &[PermissionMode]) -> Option<PermissionMode> {
        admitted_permission(
            modes,
            self.current
                .and_then(|settings| settings.permission_mode.as_ref()),
        )
    }

    fn permission(&self, modes: &[PermissionMode]) -> Option<PermissionMode> {
        admitted_permission(modes, self.choice.permission_mode.as_ref())
            .or_else(|| self.current_permission(modes))
    }
}

impl NextTurnInput {
    pub fn follow_conversation_settings(&mut self) {
        self.new_conversation = NewConversationChoice::Chosen {
            choice: TurnChoice::default(),
        };
        self.runtime_choices = None;
        self.agent_permission = None;
    }

    pub fn configured_choice(&self) -> TurnChoice {
        self.preferences().choice
    }

    pub fn resolve_permission(&self, modes: &[PermissionMode]) -> Option<PermissionMode> {
        self.preferences().permission(modes)
    }

    fn preferences(&self) -> Preferences<'_> {
        let current = latest_settings(&self.turn_settings, &self.runtime_id);
        let last = self.last_chosen();
        let following = current.is_some()
            || self.conversation_runtime_id.as_deref() == Some(self.runtime_id.as_str());
        let defaults = if following {
            None
        } else {
            match &self.new_conversation {
                NewConversationChoice::Chosen { choice } => Some(choice),
                NewConversationChoice::LastChosen => last,
            }
        };
        let mut choice = self.kept.clone().unwrap_or_default();
        if let Some(defaults) = defaults {
            choice.model = choice.model.or_else(|| defaults.model.clone());
            if choice.model == defaults.model {
                choice.effort = choice.effort.or_else(|| defaults.effort.clone());
            }
        }
        if !following && choice.permission_mode.is_none() {
            choice.permission_mode = match &self.agent_permission {
                Some(policy) => policy.resolve(last),
                None => defaults.and_then(|c| c.permission_mode.clone()),
            };
        }
        Preferences {
            choice,
            agent_controls_effort: self
                .runtime_type
                .as_ref()
                .is_some_and(|kind| kind.id.uses_acp_client()),
            current,
            following,
        }
    }

    fn last_chosen(&self) -> Option<&TurnChoice> {
        self.runtime_choices
            .as_ref()
            .filter(|choices| {
                choices.runtime_id == self.runtime_id
                    && Some(choices.runtime_type) == self.runtime_type.as_ref().map(|kind| kind.id)
            })
            .map(|choices| &choices.last_chosen)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct NextTurn {
    pub runtime_id: String,
    pub runtime_type: Option<RuntimeKind>,
    pub choice: TurnChoice,
    pub has_current: bool,
    pub models: Vec<RuntimeModel>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[uniffi(default = [])]
    pub same_account_model_keys: Vec<String>,
    pub model: Option<ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub delivery_model: Option<ModelSelection>,
    #[serde(default)]
    #[uniffi(default = false)]
    pub continues_existing_conversation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub current_model: Option<ModelSelection>,
    pub model_name: Option<String>,
    pub chosen_model_unavailable: bool,
    pub can_start: bool,
    pub efforts: Vec<String>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub effort_observation: Option<ModelEfforts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub effective_effort: Option<String>,
    #[serde(default)]
    #[uniffi(default = true)]
    pub effort_ready: bool,
    #[serde(default)]
    #[uniffi(default = false)]
    pub chosen_effort_unavailable: bool,
    /// A previous turn’s level is excluded by the newly selected model.
    #[serde(default)]
    #[uniffi(default = None)]
    pub previous_effort_unavailable: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    /// The observed permission catalog and failure cause, if one applies to the target.
    pub permission_options: Option<PermissionOptions>,
    /// Choices that can be rendered in the picker. Permission admission uses the observation.
    pub permission_modes: Vec<PermissionMode>,
    pub permission_mode: Option<PermissionMode>,
    pub current_permission_mode: Option<PermissionMode>,
    #[serde(default)]
    #[uniffi(default = false)]
    pub chosen_permission_unavailable: bool,
    /// Only explicitly retained fields, normalized against this observation.
    /// Following the runtime does not pin inherited values into the draft.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub delivery_choice: Option<TurnChoice>,
    /// Selecting the advertised catalog default normally clears the override.
    /// Pin it only if clearing would reapply a different first-turn policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub default_model_override: Option<ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub model_unavailable_reason: Option<ManagedModelUnavailableReason>,
    /// The retained selection that cannot start a new turn. Unlike `choice.model`,
    /// this also identifies a blocked inherited or current model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub model_unavailable: Option<ModelSelection>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum TurnChoiceChange {
    Model { selection: Option<ModelSelection> },
    Effort { level: Option<String> },
    PermissionMode { mode: Option<String> },
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TurnChoiceUpdate {
    /// The explicit level belonged to the previous model and was cleared.
    #[uniffi(default = None)]
    pub cleared_model_effort: Option<String>,
    pub choice: TurnChoice,
    pub runtime_choices: Option<RuntimeComposerChoices>,
}

/// Picker state and the send path use the same runtime preferences.
/// An unread catalog can preserve a selection but cannot disqualify it.
#[uniffi::export]
pub fn resolve_next_turn(mut input: NextTurnInput) -> NextTurn {
    apply_model_observation(&mut input, None);
    resolve_next_turn_with_source(input).0
}

fn identify_saved_choices(input: &mut NextTurnInput, catalog: &models::Catalog) {
    let policy = match &mut input.new_conversation {
        NewConversationChoice::Chosen { choice } => Some(choice),
        NewConversationChoice::LastChosen => None,
    };
    for saved in input
        .kept
        .as_mut()
        .into_iter()
        .chain(
            input
                .runtime_choices
                .as_mut()
                .map(|saved| &mut saved.last_chosen),
        )
        .chain(policy)
    {
        catalog.identify_saved(saved);
    }
    for settings in &mut input.turn_settings {
        identify_saved_settings(settings, catalog);
    }
}

fn identify_saved_settings(settings: &mut TurnSettings, catalog: &models::Catalog) {
    let mut choice = TurnChoice {
        model: settings.model_selection.clone(),
        ..Default::default()
    };
    catalog.identify_saved(&mut choice);
    settings.model_selection = choice.model;
}

/// Match saved selections with the same rule used by the execution planner.
#[uniffi::export]
pub fn identify_runtime_model(
    selection: Option<ModelSelection>,
    models: Vec<RuntimeModel>,
) -> Option<ModelSelection> {
    let mut choice = TurnChoice {
        model: selection,
        ..Default::default()
    };
    models::Catalog::Observed(models).identify_saved(&mut choice);
    choice.model
}

/// Find the entry corresponding to a saved choice, including legacy native choices.
#[uniffi::export]
pub fn runtime_model_entry(
    selection: Option<ModelSelection>,
    models: Vec<RuntimeModel>,
) -> Option<RuntimeModel> {
    let selection = identify_runtime_model(selection, models.clone())?;
    models
        .into_iter()
        .find(|model| model.selection == selection)
}

/// A client that could not reach the host can retain display evidence but cannot
/// rely on its former freshness to reject a saved choice.
#[uniffi::export]
pub fn retain_runtime_model_observation(
    observation: Option<crate::RuntimeModelCatalog>,
) -> crate::RuntimeModelCatalog {
    let mut observation = observation.unwrap_or_default();
    observation.attempt = None;
    if let Some(known) = &mut observation.last_good {
        known.fresh = false;
    }
    observation
}

pub(crate) fn apply_model_observation(
    input: &mut NextTurnInput,
    observation: Option<crate::RuntimeModelCatalog>,
) -> (Option<Vec<RuntimeModel>>, &'static str) {
    let Some(observation) = observation.or_else(|| input.catalog.take()) else {
        return (None, "unrequested");
    };
    if observation.scope.as_ref().is_some_and(|scope| {
        scope.runtime_id != input.runtime_id
            || (input
                .runtime_type
                .as_ref()
                .is_some_and(|kind| kind.id == RuntimeKind::ClaudeCode)
                && scope.catalog_model != input.claude_catalog_model())
            || input
                .known_efforts
                .as_ref()
                .is_some_and(|known| known.space.is_some() && scope.space != known.space)
    }) {
        return (None, "unrequested");
    }
    let status = crate::runtime_model_status(Some(observation.clone()));
    input.catalog = Some(observation.clone());
    let fresh = observation.fresh_models().is_some();
    let retained = Some(
        observation
            .last_good
            .map(|known| known.models)
            .unwrap_or_default(),
    );
    if !fresh && let Some(models) = &retained {
        identify_saved_choices(input, &models::Catalog::Observed(models.clone()));
    }
    (
        retained,
        match status {
            crate::RuntimeModelStatus::Unread => "unrequested",
            crate::RuntimeModelStatus::Reading => "loading",
            crate::RuntimeModelStatus::Failed => "failed",
            crate::RuntimeModelStatus::Retained => "retained",
            crate::RuntimeModelStatus::Empty => "empty",
            crate::RuntimeModelStatus::Ready => "ready",
        },
    )
}

pub(crate) fn display_retained_models(next: &mut NextTurn, retained: Option<Vec<RuntimeModel>>) {
    if let Some(models) = retained {
        if let Some(offered) = models
            .iter()
            .find(|offered| Some(&offered.selection) == next.model.as_ref())
        {
            next.model_name = Some(offered.name.clone());
        }
        next.models = models;
    }
}

#[uniffi::export]
pub fn resolve_observed_next_turn(
    mut input: NextTurnInput,
    observation: Option<crate::RuntimeModelCatalog>,
) -> NextTurn {
    let (retained, _) = apply_model_observation(&mut input, observation);
    let mut next = resolve_next_turn_with_source(input).0;
    display_retained_models(&mut next, retained);
    next
}

#[uniffi::export]
pub fn resolve_observed_history_turn(
    mut input: NextTurnInput,
    mut original: Option<TurnSettings>,
    observation: Option<crate::RuntimeModelCatalog>,
) -> NextTurn {
    let (retained, _) = apply_model_observation(&mut input, observation);
    if let Some(original) = &mut original
        && let Some(models) = &retained
    {
        identify_saved_settings(original, &models::Catalog::Observed(models.clone()));
    }
    let mut next = resolve_history_turn(input, original);
    display_retained_models(&mut next, retained);
    next
}

pub(crate) fn resolve_next_turn_with_source(mut input: NextTurnInput) -> (NextTurn, ModelSource) {
    let models = input
        .catalog
        .as_ref()
        .and_then(crate::RuntimeModelCatalog::fresh_models);
    let catalog_observed = models.is_some();
    let catalog =
        models::Catalog::for_target(models.map(<[_]>::to_vec), &input.providers, &input.routes);
    identify_saved_choices(&mut input, &catalog);
    let permission_options = input.permission_options.take().or_else(|| {
        input
            .runtime_type
            .as_mut()
            .map(|kind| PermissionOptions::Known {
                modes: std::mem::take(&mut kind.permission_modes),
            })
    });
    let permission_modes = match &permission_options {
        Some(PermissionOptions::Known { modes }) => modes.clone(),
        Some(PermissionOptions::Unknown { .. }) | None => Vec::new(),
    };
    let preferences = input.preferences();
    let selected = catalog.resolve(&input, &preferences);
    let effort_observation = effort::effort_for_target(
        &input,
        selected
            .model
            .clone()
            .or_else(|| selected.model_unavailable.clone())
            .or_else(|| preferences.choice.model.clone()),
        preferences.following && selected.model.is_none(),
    );
    let effort_ready = effort_observation.confirmed_levels().is_some();
    let efforts = effort_observation.levels.clone().unwrap_or_default();
    let explicit_effort = preferences.choice.effort.as_ref();
    let chosen_effort_unavailable = explicit_effort.is_some_and(|level| {
        !effort_observation.allows(input.runtime_type.as_ref().map(|kind| kind.id), level)
    });
    let effective_effort = if effort_ready && !chosen_effort_unavailable {
        preferences.effort(
            &effort_observation,
            input.runtime_type.as_ref().map(|kind| kind.id),
        )
    } else {
        explicit_effort.cloned().or_else(|| {
            (preferences.following
                && (preferences.choice.model.is_none() || selected.model == selected.current_model))
                .then(|| {
                    preferences
                        .current
                        .and_then(|settings| settings.effort.clone())
                })
                .flatten()
        })
    };
    let previous_effort_unavailable = (preferences.choice.model.is_some()
        && selected.model != selected.current_model
        && explicit_effort.is_none())
    .then(|| {
        preferences
            .current
            .and_then(|settings| settings.effort.clone())
    })
    .flatten()
    .filter(|level| {
        !effort_observation.allows(input.runtime_type.as_ref().map(|kind| kind.id), level)
    });
    let current_permission_mode = preferences.current_permission(&permission_modes);
    let chosen_permission_unavailable =
        matches!(permission_options, Some(PermissionOptions::Known { .. }))
            && preferences
                .choice
                .permission_mode
                .as_ref()
                .is_some_and(|id| admitted_permission(&permission_modes, Some(id)).is_none());
    let permission_mode = if chosen_permission_unavailable {
        None
    } else {
        preferences.permission(&permission_modes).or_else(|| {
            if matches!(permission_options, Some(PermissionOptions::Unknown { .. })) {
                preferences
                    .choice
                    .permission_mode
                    .as_ref()
                    .map(|id| PermissionMode {
                        id: id.clone(),
                        label: id.clone(),
                        detail: String::new(),
                    })
            } else {
                None
            }
        })
    };
    let has_current = preferences.following;
    let default_model_override = if has_current {
        None
    } else {
        let policy = match &input.new_conversation {
            NewConversationChoice::Chosen { choice } => choice.model.as_ref(),
            NewConversationChoice::LastChosen => {
                input.last_chosen().and_then(|choice| choice.model.as_ref())
            }
        };
        selected
            .models
            .iter()
            .find(|m| m.is_default)
            .filter(|m| policy.is_some_and(|model| &m.selection != model))
            .map(|m| m.selection.clone())
    };
    let choice = preferences.choice;
    let mut delivery_choice = input.kept;
    if let Some(kept) = &mut delivery_choice
        && effort_ready
        && !chosen_effort_unavailable
        && kept.effort.is_some()
    {
        kept.effort.clone_from(&effective_effort);
    }
    let model_source = selected.source;
    let continues_existing_conversation =
        input.conversation_runtime_id.as_deref() == Some(input.runtime_id.as_str());
    let next = NextTurn {
        runtime_id: input.runtime_id,
        runtime_type: input.runtime_type.map(|kind| kind.id),
        choice: choice.clone(),
        has_current,
        models: selected.models,
        same_account_model_keys: input.same_account_model_keys,
        delivery_model: selected.model.as_ref().and_then(|model| {
            (choice.model.is_some()
                || (!continues_existing_conversation
                    && ((catalog_observed && selected.current_model.as_ref() == Some(model))
                        || matches!(model, ModelSelection::Managed { .. }))))
            .then(|| model.clone())
        }),
        model: selected.model,
        continues_existing_conversation,
        current_model: selected.current_model,
        model_name: selected.model_name,
        chosen_model_unavailable: selected.chosen_model_unavailable,
        can_start: !selected.chosen_model_unavailable
            && !chosen_permission_unavailable
            && !chosen_effort_unavailable,
        efforts,
        effort_observation: Some(effort_observation),
        effective_effort,
        effort_ready,
        chosen_effort_unavailable,
        previous_effort_unavailable,
        permission_options,
        permission_modes,
        permission_mode,
        current_permission_mode,
        chosen_permission_unavailable,
        delivery_choice,
        default_model_override,
        model_unavailable_reason: selected.model_unavailable_reason,
        model_unavailable: selected.model_unavailable,
    };
    (next, model_source)
}

/// Prefer the selected turn's recorded settings. If its native model has
/// vanished from an observed catalog, follow the conversation's current settings.
#[uniffi::export]
pub fn resolve_history_turn(input: NextTurnInput, original: Option<TurnSettings>) -> NextTurn {
    let mut next = if let Some(original) =
        original.filter(|settings| settings.runtime_id.as_deref() == Some(&input.runtime_id))
    {
        let mut history = input.clone();
        history.turn_settings = vec![original];
        history.model_record_key = None;
        let historical = resolve_next_turn(history);
        if input
            .catalog
            .as_ref()
            .and_then(crate::RuntimeModelCatalog::fresh_models)
            .is_some()
            && input.kept.as_ref().is_none_or(|kept| kept.model.is_none())
            && historical.current_model.as_ref().is_none_or(|model| {
                matches!(model, ModelSelection::Native { .. })
                    && !input
                        .catalog
                        .as_ref()
                        .and_then(crate::RuntimeModelCatalog::fresh_models)
                        .is_some_and(|models| {
                            models.iter().any(|offered| &offered.selection == model)
                        })
            })
            && !historical.chosen_model_unavailable
        {
            resolve_next_turn(input)
        } else {
            historical
        }
    } else {
        resolve_next_turn(input)
    };
    if next.choice.model.is_none() {
        next.delivery_model = next.current_model.clone().filter(|model| {
            matches!(model, ModelSelection::Managed { .. })
                || next
                    .models
                    .iter()
                    .any(|offered| &offered.selection == model)
        });
    }
    next.delivery_choice = Some(next.delivery_choice.unwrap_or_default());
    next
}

fn admitted_permission(modes: &[PermissionMode], id: Option<&String>) -> Option<PermissionMode> {
    id.and_then(|id| modes.iter().find(|mode| &mode.id == id))
        .cloned()
}

#[uniffi::export]
pub fn change_next_turn(
    next: NextTurn,
    runtime_choices: Option<RuntimeComposerChoices>,
    change: TurnChoiceChange,
) -> Option<TurnChoiceUpdate> {
    let chosen = match &change {
        TurnChoiceChange::Model { selection } => {
            if selection.as_ref().is_some_and(|model| {
                !next
                    .models
                    .iter()
                    .any(|offered| &offered.selection == model)
                    && !matches!(model, ModelSelection::Native { provider_id: None, model_id }
                        if next.runtime_type == Some(RuntimeKind::ClaudeCode) && claude_model_id_is_valid(model_id))
            }) {
                return None;
            }
            selection.is_some()
        }
        TurnChoiceChange::Effort { level } => {
            if level.as_ref().is_some_and(|level| {
                next.effort_observation.as_ref().map_or_else(
                    || {
                        next.runtime_type
                            .is_some_and(|kind| !kind.accepts_effort(level))
                    },
                    |evidence| !evidence.allows(next.runtime_type, level),
                )
            }) {
                return None;
            }
            level.is_some()
        }
        TurnChoiceChange::PermissionMode { mode } => {
            if mode.as_ref().is_some_and(|mode| {
                !next
                    .permission_modes
                    .iter()
                    .any(|offered| &offered.id == mode)
            }) {
                return None;
            }
            mode.is_some()
        }
    };
    let cleared_model_effort = match &change {
        TurnChoiceChange::Model { selection } if next.choice.model != *selection => {
            next.choice.effort.clone()
        }
        _ => None,
    };
    let choice = changed(next.choice, &change);
    let runtime_choices = next
        .runtime_type
        .filter(|_| chosen || !next.has_current)
        .map(|runtime_type| {
            let mut choices = runtime_choices
                .filter(|choices| {
                    choices.runtime_id == next.runtime_id && choices.runtime_type == runtime_type
                })
                .unwrap_or_else(|| RuntimeComposerChoices {
                    runtime_id: next.runtime_id.clone(),
                    runtime_type,
                    last_chosen: TurnChoice::default(),
                });
            choices.last_chosen = changed(choices.last_chosen, &change);
            choices
        });
    Some(TurnChoiceUpdate {
        cleared_model_effort,
        choice,
        runtime_choices,
    })
}

impl NextTurnInput {
    pub fn claude_catalog_model(&self) -> Option<String> {
        if self.runtime_type.as_ref().map(|runtime| runtime.id) != Some(RuntimeKind::ClaudeCode) {
            return None;
        }
        let pending = models::Catalog::for_target(None, &self.providers, &self.routes);
        match pending.resolve(self, &self.preferences()).model {
            Some(ModelSelection::Native {
                provider_id: None,
                model_id,
            }) if claude_model_id_is_valid(&model_id) => Some(model_id),
            _ => None,
        }
    }
}

pub fn claude_model_id_is_valid(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && !id.chars().any(|ch| ch.is_control() || ch.is_whitespace())
}

#[uniffi::export]
pub fn claude_model_id_can_be_entered(id: String) -> bool {
    claude_model_id_is_valid(&id)
}

fn changed(mut choice: TurnChoice, change: &TurnChoiceChange) -> TurnChoice {
    match change {
        TurnChoiceChange::Model { selection } => {
            if choice.model != *selection {
                choice.model = selection.clone();
                choice.effort = None;
            }
        }
        TurnChoiceChange::Effort { level } => choice.effort = level.clone(),
        TurnChoiceChange::PermissionMode { mode } => choice.permission_mode = mode.clone(),
    }
    choice
}

pub fn latest_runtime_turn_settings<'a>(
    turns: &'a [TranscriptTurn],
    runtime_id: &str,
) -> Option<&'a TurnSettings> {
    turns.iter().rev().find_map(|turn| {
        turn.settings
            .as_ref()
            .filter(|settings| settings.runtime_id.as_deref() == Some(runtime_id))
    })
}

fn latest_settings<'a>(settings: &'a [TurnSettings], runtime_id: &str) -> Option<&'a TurnSettings> {
    settings
        .iter()
        .rev()
        .find(|settings| settings.runtime_id.as_deref() == Some(runtime_id))
}

#[cfg(test)]
mod observation_tests;
#[cfg(test)]
pub(crate) mod tests;
