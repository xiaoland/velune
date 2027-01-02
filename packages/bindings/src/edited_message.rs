use super::*;

#[derive(Debug, Clone, uniffi::Record)]
pub struct EditedTarget {
    pub choices: ComposerTargetChoices,
    pub expected_revision: Option<u64>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct EditedMessage {
    pub result: SnapshotResult,
    pub target: Option<EditedTargetSync>,
    pub outcome: FirstTurnOutcome,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct EditedTargetSync {
    pub conversation_id: String,
    pub outcome: EditedTargetOutcome,
}

#[derive(Debug, Clone, uniffi::Enum)]
#[allow(
    clippy::large_enum_variant,
    reason = "The by-value edit target receipt is shared with the generated bindings"
)]
pub enum EditedTargetOutcome {
    Saved { update: ComposerInputUpdate },
    Pending { detail: String },
}

#[uniffi::export]
impl VeluneApplication {
    #[uniffi::method(default(target = None))]
    pub fn edit_message(
        &self,
        message: BindingMessageReference,
        placement: EditPlacement,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        expected_revision: String,
        target: Option<EditedTarget>,
    ) -> Result<EditedMessage, BindingError> {
        self.edit_message_with_runtime(
            message,
            placement,
            None,
            selection,
            turn,
            expected_revision,
            target,
            None,
        )
    }

    #[uniffi::method(default(target = None, submission_id = None))]
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the native callers’ existing binding signature"
    )]
    pub fn edit_message_with_runtime(
        &self,
        message: BindingMessageReference,
        placement: EditPlacement,
        target_runtime_id: Option<String>,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        expected_revision: String,
        target: Option<EditedTarget>,
        submission_id: Option<String>,
    ) -> Result<EditedMessage, BindingError> {
        let BindingMessageReference {
            runtime_id,
            conversation_id,
            message_id,
        } = message;
        let expected_revision = Some(expected_revision);
        let result: SnapshotResult = request!(
            self,
            "edit_message",
            EditMessage {
                submission_id,
                runtime_id,
                conversation_id,
                message_id,
                placement,
                target_runtime_id,
                expected_revision,
                selection,
                turn
            }
        )?;
        let outcome = FirstTurnOutcome::of_result(result.clone());
        let target = match (target, &result.snapshot) {
            (Some(target), Some(snapshot)) if outcome.accepted() => {
                Some(self.save_edited_target(snapshot.conversation.id.clone(), placement, target))
            }
            _ => None,
        };
        Ok(EditedMessage {
            result,
            target,
            outcome,
        })
    }

    pub(super) fn save_edited_target(
        &self,
        conversation_id: String,
        placement: EditPlacement,
        target: EditedTarget,
    ) -> EditedTargetSync {
        let EditedTarget {
            choices,
            expected_revision,
        } = target;
        let saved = self.composer_owner_id().and_then(|owner_id| {
            let context = ComposerContextKey::Conversation {
                owner_id,
                conversation_id: conversation_id.clone(),
            };
            let choices = normalize_composer_target_choices(choices);
            let expected_revision = if matches!(placement, EditPlacement::Fork) {
                let seeded = self.manage_composer_inputs(ComposerInputOperation::EnsureTarget {
                    context: context.clone(),
                    seed: choices.clone(),
                })?;
                if seeded.state.as_ref().is_some_and(|state| {
                    state
                        .targets
                        .iter()
                        .any(|target| target.context == context && target.choices == choices)
                }) {
                    return Ok(seeded);
                }
                None
            } else {
                expected_revision
            };
            self.manage_composer_inputs(ComposerInputOperation::SaveTarget {
                context,
                expected_revision,
                choices,
            })
        });
        EditedTargetSync {
            conversation_id,
            outcome: match saved {
                Ok(update) => EditedTargetOutcome::Saved { update },
                Err(error) => EditedTargetOutcome::Pending {
                    detail: error.to_string(),
                },
            },
        }
    }
}
