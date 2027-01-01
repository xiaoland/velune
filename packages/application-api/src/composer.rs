use crate::{FailureClass, LocalizedText, RecoveryContext, TurnChoice, UserFacing};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

mod block_log;
use block_log::{composer_address, composer_block_reason, note_composer_block};
mod drafts;
pub use drafts::*;
mod execution_intent;
pub use execution_intent::*;
mod input_operation;
pub use input_operation::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerTargetRequest {
    pub runtime_id: String,
    pub conversation_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LocalConversation {
    Draft,
    SideChat,
}

impl LocalConversation {
    const DRAFT_PREFIX: &str = "draft:";
    const SIDE_CHAT_PREFIX: &str = "side-chat:";
    pub const LEGACY_NEW_CONVERSATION_ID: &str = "draft:new-conversation";

    pub fn draft_id(tab_identity: &str) -> String {
        format!("{}{tab_identity}", Self::DRAFT_PREFIX)
    }

    pub fn of(conversation_id: &str) -> Option<Self> {
        if conversation_id.starts_with(Self::DRAFT_PREFIX) {
            Some(Self::Draft)
        } else if conversation_id.starts_with(Self::SIDE_CHAT_PREFIX) {
            Some(Self::SideChat)
        } else {
            None
        }
    }

    pub fn side_chat_id(sequence: u64) -> String {
        format!("{}{sequence}", Self::SIDE_CHAT_PREFIX)
    }
}

#[uniffi::export]
pub fn local_conversation(conversation_id: String) -> Option<LocalConversation> {
    LocalConversation::of(&conversation_id)
}

#[uniffi::export]
pub fn draft_conversation_id(tab_identity: String) -> String {
    LocalConversation::draft_id(&tab_identity)
}

#[uniffi::export]
pub fn legacy_new_conversation_id() -> String {
    LocalConversation::LEGACY_NEW_CONVERSATION_ID.into()
}

impl ComposerContextKey {
    pub fn of_conversation(owner_id: Option<String>, conversation_id: String) -> Option<Self> {
        if conversation_id == LocalConversation::LEGACY_NEW_CONVERSATION_ID {
            return Some(Self::NewConversation);
        }
        if LocalConversation::of(&conversation_id) == Some(LocalConversation::SideChat) {
            return None;
        }
        owner_id.map(|owner_id| Self::Conversation {
            owner_id,
            conversation_id,
        })
    }

    pub fn conversation_id(&self) -> &str {
        match self {
            Self::Conversation {
                conversation_id, ..
            } => conversation_id,
            Self::NewConversation => LocalConversation::LEGACY_NEW_CONVERSATION_ID,
        }
    }
}

#[uniffi::export]
pub fn composer_context_key(
    owner_id: Option<String>,
    conversation_id: String,
) -> Option<ComposerContextKey> {
    ComposerContextKey::of_conversation(owner_id, conversation_id)
}

#[uniffi::export]
pub fn composer_context_conversation_id(context: ComposerContextKey) -> String {
    context.conversation_id().into()
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerTargetIdentity {
    pub owner_id: String,
    pub context: ComposerContextKey,
    pub default_runtime_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerTargetBasis {
    pub request: ComposerTargetRequest,
    pub owner_id: String,
    pub context: ComposerContextKey,
    pub default_runtime_id: String,
    pub input: crate::NextTurnInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub validated_managed_effort: Option<ManagedComposerEffort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub history_input: Option<HistoryComposerInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct HistoryComposerInput {
    pub actions: crate::conversation::ConversationActions,
    pub control_handoff: Option<crate::conversation::ControlHandoff>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ManagedComposerEffort {
    pub model_record_key: String,
    pub effort: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct PreparedComposerTarget {
    pub request: ComposerTargetRequest,
    pub owner_id: String,
    pub context: ComposerContextKey,
    pub target: ComposerTarget,
    pub default_runtime_id: String,
    pub basis: crate::NextTurnInput,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub history_input: Option<HistoryComposerInput>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ComposerTargetChoiceUpdate {
    pub choices: ComposerTargetChoices,
    pub runtime_choices: Option<crate::RuntimeComposerChoices>,
}

#[uniffi::export]
pub fn normalize_composer_target_choices(choices: ComposerTargetChoices) -> ComposerTargetChoices {
    if choices.choice_edited {
        choices
    } else {
        ComposerTargetChoices::default()
    }
}

#[uniffi::export]
pub fn resolve_composer_target(
    prepared: PreparedComposerTarget,
    choices: Option<ComposerTargetChoices>,
    catalog: Option<Vec<crate::RuntimeModel>>,
) -> Option<crate::NextTurn> {
    prepare_composer_plan(prepared, choices, catalog.into(), false).map(|plan| plan.next)
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ComposerCatalog {
    Unrequested,
    Loading {
        retained: Option<Vec<crate::RuntimeModel>>,
    },
    Failed {
        retained: Option<Vec<crate::RuntimeModel>>,
    },
    Ready {
        models: Vec<crate::RuntimeModel>,
    },
}

impl From<Option<Vec<crate::RuntimeModel>>> for ComposerCatalog {
    fn from(models: Option<Vec<crate::RuntimeModel>>) -> Self {
        models.map_or(Self::Unrequested, |models| Self::Ready { models })
    }
}

impl ComposerCatalog {
    fn resolve(
        self,
        basis: Option<Vec<crate::RuntimeModel>>,
    ) -> (Option<Vec<crate::RuntimeModel>>, &'static str) {
        match self {
            Self::Unrequested => match basis.as_deref() {
                None => (None, "unrequested"),
                Some([]) => (basis, "empty"),
                Some(_) => (basis, "ready"),
            },
            Self::Loading { retained } => (retained.or(basis), "loading"),
            Self::Failed { retained } => (retained.or(basis), "failed"),
            Self::Ready { models } => {
                let state = if models.is_empty() { "empty" } else { "ready" };
                (Some(models), state)
            }
        }
    }
}

/// Only the returned choices may be used to promote a submitted draft.
/// The saved input remains the source of edits and is never repaired in place.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ComposerPlan {
    pub next: crate::NextTurn,
    pub choices: ComposerTargetChoices,
    pub execution_source: ComposerExecutionSource,
    #[uniffi(default = None)]
    pub claude_catalog_model: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ComposerExecutionSource {
    Defaults,
    Window,
    Draft,
}

#[uniffi::export]
pub fn prepare_composer_plan(
    prepared: PreparedComposerTarget,
    choices: Option<ComposerTargetChoices>,
    catalog: ComposerCatalog,
    reuse_preference: bool,
) -> Option<ComposerPlan> {
    let choices = choices.unwrap_or_else(|| prepared.target.choices.clone());
    prepare_composer_plan_for_source(prepared, choices, catalog, reuse_preference, false)
}

fn prepare_composer_plan_for_source(
    prepared: PreparedComposerTarget,
    choices: ComposerTargetChoices,
    catalog: ComposerCatalog,
    reuse_preference: bool,
    window_choice: bool,
) -> Option<ComposerPlan> {
    resolve_plan(
        ComposerTargetBasis {
            request: prepared.request,
            owner_id: prepared.owner_id,
            context: prepared.context,
            default_runtime_id: prepared.default_runtime_id,
            input: prepared.basis,
            validated_managed_effort: None,
            history_input: None,
        },
        choices,
        catalog,
        reuse_preference,
        window_choice,
    )
}

/// A controller supplies window and application history to the same planner that
/// reads the target device's policy and catalog. Explicit draft choices are kept
/// distinct from reusable history so catalog retirement has the right semantics.
#[uniffi::export]
pub fn prepare_window_composer_plan(
    mut prepared: PreparedComposerTarget,
    choices: Option<ComposerTargetChoices>,
    catalog: ComposerCatalog,
    window: Option<ComposerRuntimeChoice>,
    application: Option<crate::RuntimeComposerChoices>,
    reuse_preference: bool,
) -> Option<ComposerPlan> {
    let mut choices =
        normalize_composer_target_choices(choices.unwrap_or(prepared.target.choices.clone()));
    let new = prepared.basis.conversation_runtime_id.is_none()
        && prepared
            .request
            .conversation_id
            .as_deref()
            .is_none_or(|id| LocalConversation::of(id) == Some(LocalConversation::Draft));
    if !new {
        return prepare_composer_plan(prepared, Some(choices), catalog, reuse_preference);
    }

    let runtime = &prepared.basis.runtime_id;
    if let Some(application) = application.filter(|entry| {
        entry.runtime_id == *runtime
            && Some(entry.runtime_type) == prepared.basis.runtime_type.as_ref().map(|kind| kind.id)
    }) {
        prepared.basis.runtime_choices = Some(application);
    }
    let mut reuse = false;
    if let Some(mut window) =
        window.filter(|entry| entry.owner_id == prepared.owner_id && entry.runtime_id == *runtime)
    {
        let draft_has_choice = choices.choices.iter().any(|entry| {
            entry.owner_id == window.owner_id && entry.runtime_id == window.runtime_id
        });
        // Window history is a source for "last chosen", not an explicit override.
        if let Some(policy) = prepared.basis.agent_permission.take() {
            window.choice.permission_mode = policy.resolve(Some(&window.choice));
        }
        // The draft edit pins the other effective fields. Any empty fields
        // follow the agent, even after the effective choice enters window history.
        prepared.basis.new_conversation = crate::NewConversationChoice::Chosen {
            choice: if draft_has_choice {
                crate::TurnChoice::default()
            } else {
                window.choice.clone()
            },
        };
        if !draft_has_choice {
            choices.choices.push(window);
            choices.choice_edited = true;
            reuse = true;
        }
    }
    prepare_composer_plan_for_source(prepared, choices, catalog, reuse_preference, reuse)
}

#[uniffi::export]
pub fn resolve_composer_target_basis(
    basis: ComposerTargetBasis,
    choices: ComposerTargetChoices,
    catalog: Option<Vec<crate::RuntimeModel>>,
) -> Option<crate::NextTurn> {
    resolve_composer_plan(basis, choices, catalog.into(), false).map(|plan| plan.next)
}

#[uniffi::export]
pub fn resolve_composer_plan(
    basis: ComposerTargetBasis,
    choices: ComposerTargetChoices,
    catalog: ComposerCatalog,
    reuse_preference: bool,
) -> Option<ComposerPlan> {
    resolve_plan(basis, choices, catalog, reuse_preference, false)
}

fn resolve_plan(
    basis: ComposerTargetBasis,
    choices: ComposerTargetChoices,
    catalog: ComposerCatalog,
    reuse_preference: bool,
    window_choice: bool,
) -> Option<ComposerPlan> {
    let mut choices = normalize_composer_target_choices(choices);
    let runtime = choices
        .runtime_id
        .as_ref()
        .unwrap_or(&basis.default_runtime_id);
    if *runtime != basis.input.runtime_id
        || choices
            .runtime_owner_id
            .as_ref()
            .is_some_and(|owner| owner != &basis.owner_id)
    {
        return None;
    }
    let can_follow_runtime = basis.input.conversation_runtime_id.as_ref() == Some(runtime)
        && basis
            .request
            .conversation_id
            .as_deref()
            .is_some_and(|id| LocalConversation::of(id).is_none());
    let mut input = basis.input;
    let index = choices
        .choices
        .iter()
        .position(|choice| choice.owner_id == basis.owner_id && choice.runtime_id == *runtime);
    input.kept = index.map(|i| choices.choices[i].choice.clone());
    let explicit_effort = input.kept.as_ref().and_then(|choice| choice.effort.clone());
    let (models, catalog_state) = catalog.resolve(input.catalog);
    let (current, retained) = if matches!(catalog_state, "loading" | "failed") {
        (None, models)
    } else {
        (models, None)
    };
    input.catalog = current;
    if can_follow_runtime {
        input.follow_conversation_settings();
    }
    let claude_catalog_model = input.claude_catalog_model();
    if (window_choice || (reuse_preference && basis.context == ComposerContextKey::NewConversation))
        && input.conversation_runtime_id.is_none()
        && let Some(replacement) = retired_preference(&input)
    {
        let choice = input.kept.get_or_insert_default();
        choice.model = Some(replacement);
        choice.effort = None;
    }
    if let Some(validated) = basis.validated_managed_effort
        && matches!(input.configured_choice().model, Some(crate::ModelSelection::Managed { model_record_key })
            if model_record_key == validated.model_record_key)
        && input.configured_choice().effort.as_ref() == Some(&validated.effort)
        && input.catalog.is_none()
        && input.known_efforts.is_none()
    {
        input.known_efforts = Some(crate::ModelEfforts {
            model: input.configured_choice().model,
            levels: vec![validated.effort],
        });
    }
    let (mut next, model_source) = crate::next_turn::resolve_next_turn_with_source(input);
    for model in retained.into_iter().flatten() {
        if !next
            .models
            .iter()
            .any(|known| known.selection == model.selection)
        {
            next.models.push(model);
        }
    }
    next.continues_existing_conversation = can_follow_runtime;
    note_composer_block(
        &basis.owner_id,
        &basis.request,
        composer_block_reason(&next),
        |reason| {
            tracing::info!(
                target: "velune_application_api",
                event = "composer_plan_blocked",
                velune.event.name = "composer_plan_blocked",
                composer.conversation = composer_address(&basis.owner_id, &basis.request).as_deref(),
                composer.model.source = model_source.label(),
                composer.effort.explicit = explicit_effort.is_some(),
                composer.catalog.state = catalog_state,
                composer.admitted = false,
                composer.block.reason = reason,
            );
        },
    );
    if let Some(choice) = next.delivery_choice.clone() {
        // A level can disappear even if the model identity is unchanged.
        // Do not display the resolved level and send the unsupported one.
        if next.effort_ready && !next.chosen_effort_unavailable && choice.effort.is_some() {
            next.choice.effort.clone_from(&next.effective_effort);
        }
        if let Some(i) = index {
            choices.choices[i].choice = choice;
        } else {
            choices.choices.push(ComposerRuntimeChoice {
                owner_id: basis.owner_id,
                runtime_id: next.runtime_id.clone(),
                choice,
            });
            choices.choice_edited = true;
        }
    }
    Some(ComposerPlan {
        claude_catalog_model,
        next,
        choices,
        execution_source: if window_choice {
            ComposerExecutionSource::Window
        } else if index.is_some() {
            ComposerExecutionSource::Draft
        } else {
            ComposerExecutionSource::Defaults
        },
    })
}

fn retired_preference(input: &crate::NextTurnInput) -> Option<crate::ModelSelection> {
    use crate::ModelSelection::Native;
    let catalog = input.catalog.as_ref()?;
    // A configured policy is intentional. Only reusable history can expire.
    if input.kept.as_ref().and_then(|c| c.model.as_ref()).is_none()
        && !matches!(
            input.new_conversation,
            crate::config::NewConversationChoice::LastChosen
        )
    {
        return None;
    }
    let selection = input.configured_choice().model?;
    let Native { provider_id, .. } = &selection else {
        return None;
    };
    if catalog.iter().any(|entry| entry.selection == selection) {
        return None;
    }
    let mut defaults = catalog.iter().filter(|entry| entry.is_default);
    let default = &defaults.next()?.selection;
    let Native {
        provider_id: offered,
        ..
    } = default
    else {
        return None;
    };
    if defaults.next().is_some() || (provider_id.is_some() && provider_id != offered) {
        return None;
    }
    Some(default.clone())
}

#[uniffi::export]
pub fn change_composer_target(
    mut next: crate::NextTurn,
    target_choices: ComposerTargetChoices,
    owner_id: String,
    runtime_choices: Option<crate::RuntimeComposerChoices>,
    change: crate::TurnChoiceChange,
) -> Option<ComposerTargetChoiceUpdate> {
    let mut choices = normalize_composer_target_choices(target_choices);
    next.choice = choices
        .choices
        .iter()
        .find(|choice| choice.owner_id == owner_id && choice.runtime_id == next.runtime_id)
        .map(|choice| choice.choice.clone())
        .unwrap_or_default();
    let runtime_id = next.runtime_id.clone();
    let update = crate::change_next_turn(next, runtime_choices, change)?;
    choices
        .choices
        .retain(|choice| choice.owner_id != owner_id || choice.runtime_id != runtime_id);
    if !update.choice.is_empty() {
        choices.choices.push(ComposerRuntimeChoice {
            owner_id,
            runtime_id,
            choice: update.choice,
        });
    }
    choices.choice_edited = true;
    Some(ComposerTargetChoiceUpdate {
        choices,
        runtime_choices: update.runtime_choices,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ComposerContextKey {
    Conversation {
        owner_id: String,
        conversation_id: String,
    },
    NewConversation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerAttachment {
    pub id: String,
    pub name: String,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub delivery_issue: Option<String>,
}

const COMPOSER_ATTACHMENT_MAX_MIB: u64 = 20;

#[uniffi::export]
pub fn composer_attachment_byte_limit() -> u64 {
    COMPOSER_ATTACHMENT_MAX_MIB * 1024 * 1024
}

#[uniffi::export]
pub fn composer_attachment_size_issue(bytes: u64) -> Option<String> {
    (bytes > composer_attachment_byte_limit()).then(|| {
        format!("附件超过 {COMPOSER_ATTACHMENT_MAX_MIB} MiB，无法发送。请移除后添加较小的文件。")
    })
}

#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerAttachmentContent {
    pub attachment: ComposerAttachment,
    #[serde(with = "crate::bytes")]
    pub bytes: Vec<u8>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerRuntimeChoice {
    pub owner_id: String,
    pub runtime_id: String,
    pub choice: TurnChoice,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerInputContent {
    pub text: String,
    pub attachments: Vec<ComposerAttachment>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerTargetChoices {
    pub runtime_id: Option<String>,
    pub runtime_owner_id: Option<String>,
    pub choices: Vec<ComposerRuntimeChoice>,
    pub choice_edited: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerTarget {
    pub context: ComposerContextKey,
    pub revision: u64,
    pub choices: ComposerTargetChoices,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerInput {
    pub id: String,
    pub revision: u64,
    pub content: ComposerInputContent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerInputBinding {
    pub context: ComposerContextKey,
    pub input_id: String,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerCreation {
    pub input_id: String,
    pub owner_id: String,
    pub runtime_id: String,
    pub conversation_id: String,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub submission_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerInputState {
    pub owner_id: String,
    pub revision: u64,
    pub inputs: Vec<ComposerInput>,
    pub bindings: Vec<ComposerInputBinding>,
    pub targets: Vec<ComposerTarget>,
    pub creations: Vec<ComposerCreation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[uniffi(default = [])]
    pub drafts: Vec<ComposerDraftEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ComposerAttachmentProblem {
    pub input_id: String,
    pub attachment_id: String,
    pub name: String,
    pub detail: String,
    pub failure_class: FailureClass,
    pub user_facing: UserFacing,
}

#[uniffi::export]
pub fn composer_attachment_problems(state: ComposerInputState) -> Vec<ComposerAttachmentProblem> {
    let bound: BTreeSet<_> = state
        .bindings
        .iter()
        .map(|binding| &binding.input_id)
        .collect();
    state
        .inputs
        .iter()
        .filter(|input| bound.contains(&input.id))
        .flat_map(|input| {
            input.content.attachments.iter().filter_map(|file| {
                let detail = file.delivery_issue.clone()?;
                let too_large = file.bytes > composer_attachment_byte_limit();
                let class = if too_large {
                    FailureClass::Unsupported
                } else {
                    FailureClass::Defect
                };
                let mut user_facing = UserFacing::for_class(
                    LocalizedText::plain("无法发送草稿附件"),
                    class,
                    None,
                    RecoveryContext::default(),
                );
                if too_large {
                    user_facing.explanation = LocalizedText::new(
                        "附件超过 {0} MiB，无法发送。请移除后添加较小的文件。",
                        [COMPOSER_ATTACHMENT_MAX_MIB.to_string()],
                    );
                }
                Some(ComposerAttachmentProblem {
                    input_id: input.id.clone(),
                    attachment_id: file.id.clone(),
                    name: file.name.clone(),
                    detail,
                    failure_class: class,
                    user_facing,
                })
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerInputUpdate {
    pub revision: u64,
    pub state: Option<ComposerInputState>,
    #[serde(default)]
    pub atomic_creation: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerPromotion {
    pub input_id: String,
    pub owner_id: String,
    pub conversation_id: String,
    pub runtime_id: String,
    pub choices: Option<ComposerTargetChoices>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub source_draft_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub submission_id: Option<String>,
}

#[cfg(test)]
mod test_fixtures;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod local_conversation_tests;
