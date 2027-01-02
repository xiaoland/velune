use crate::{
    Command, ComposedTurn, ComposerInputOperation, ComposerInputUpdate, ComposerPromotion,
    ComposerTargetChoices, DeliveredSnapshot, Failure, FailureClass, ModelSelection,
    SnapshotResult,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FirstTurn {
    pub submission_id: Option<String>,
    pub target_runtime_id: String,
    pub turn: ComposedTurn,
    pub composer: Option<FirstTurnComposer>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FirstTurnComposer {
    pub input_id: String,
    pub owner_id: String,
    pub choices: Option<ComposerTargetChoices>,
    pub source_draft_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct CreatedConversationTurn {
    pub created: SnapshotResult,
    pub composer: Option<ComposerInputUpdate>,
    pub turn: FirstTurnOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum FirstTurnOutcome {
    Sent {
        result: Box<SnapshotResult>,
    },
    Accepted {
        failure: Failure,
    },
    NotSent {
        failure: Failure,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Box<SnapshotResult>>,
    },
    Unknown {
        failure: Failure,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Box<SnapshotResult>>,
    },
}

impl FirstTurnOutcome {
    /// A response can contain a committed continuation without a dispatched input.
    pub fn of_result(mut result: SnapshotResult) -> Self {
        if let Some(receipt) = &result.continuation {
            if let Some(failure) = receipt.input_failure() {
                let unknown = matches!(
                    receipt.association,
                    crate::ContinuationAssociation::Committed
                ) && matches!(
                    receipt.dispatch,
                    crate::ContinuationDispatch::Unknown { .. }
                        | crate::ContinuationDispatch::AwaitingReceipt
                );
                let result = Some(Box::new(result));
                return if unknown {
                    Self::Unknown { failure, result }
                } else {
                    Self::NotSent { failure, result }
                };
            }
            if let crate::ContinuationDispatch::Queued { queue_id } = &receipt.dispatch {
                result.submission_receipt = Some(crate::SubmissionReceipt::Queued {
                    queue_id: queue_id.clone(),
                });
            }
        }
        Self::Sent {
            result: Box::new(result),
        }
    }

    pub fn accepted(&self) -> bool {
        matches!(self, Self::Sent { .. } | Self::Accepted { .. })
    }

    pub fn of_failure(mut failure: Failure) -> Self {
        match failure.code.as_str() {
            "message_delivery_accepted" | "runtime_operation_completed" => Self::Accepted {
                failure: failure.with_code("message_delivery_accepted"),
            },
            _ if failure.class() == FailureClass::OutcomeUnknown
                || failure.code == "runtime_operation_indeterminate" =>
            {
                failure.failure_class = FailureClass::OutcomeUnknown;
                Self::Unknown {
                    failure,
                    result: None,
                }
            }
            _ => Self::NotSent {
                failure,
                result: None,
            },
        }
    }
}

#[uniffi::export]
pub fn submission_outcome(result: SnapshotResult) -> FirstTurnOutcome {
    FirstTurnOutcome::of_result(result)
}

// Transport diagnostics are converted at the binding boundary. Clients need
// not interpret either the diagnostic code or the continuation receipt.
#[uniffi::export]
pub fn submission_failure_outcome(
    code: String,
    failure_class: FailureClass,
    message: String,
) -> FirstTurnOutcome {
    FirstTurnOutcome::of_failure(Failure::new(failure_class, message).with_code(code))
}

/// The host refused to continue until the source context is summarized.
#[uniffi::export]
pub fn submission_needs_context_preparation(code: String) -> bool {
    code == "portable_summary_required"
}

pub struct FirstTurnRequest {
    pub runtime_id: String,
    pub cwd: Option<String>,
    pub temporary: bool,
    pub project: Option<String>,
    pub selection: Option<ModelSelection>,
    pub first_turn: FirstTurn,
}

impl FirstTurnRequest {
    pub fn create(&self) -> Command {
        Command::CreateConversation {
            runtime_id: self.runtime_id.clone(),
            cwd: self.cwd.clone(),
            temporary: self.temporary,
            project: self.project.clone(),
            selection: self.selection.clone(),
        }
    }

    pub fn promotion(&self, created: &DeliveredSnapshot) -> Option<Command> {
        let composer = self.first_turn.composer.as_ref()?;
        Some(Command::ManageComposerInputs {
            operation: ComposerInputOperation::PromoteWithTarget {
                promotion: ComposerPromotion {
                    input_id: composer.input_id.clone(),
                    owner_id: composer.owner_id.clone(),
                    conversation_id: created.conversation.id.clone(),
                    runtime_id: created.conversation.runtime_id.clone(),
                    choices: composer.choices.clone(),
                    source_draft_id: composer.source_draft_id.clone(),
                    submission_id: self.first_turn.submission_id.clone(),
                },
            },
        })
    }

    pub fn send(&self, created: &DeliveredSnapshot) -> Command {
        Command::SendTurn {
            submission_id: self.first_turn.submission_id.clone(),
            source_runtime_id: created.conversation.runtime_id.clone(),
            conversation_id: created.conversation.id.clone(),
            target_runtime_id: self.first_turn.target_runtime_id.clone(),
            selection: self.selection.clone(),
            turn: self.first_turn.turn.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuation_results_classify_dispatch_not_association() {
        let receipt = |association, dispatch| crate::SnapshotResult {
            snapshot: None,
            composer_target_basis: None,
            submitted_message_id: None,
            submission_receipt: None,
            continuation: Some(crate::ContinuationReceipt {
                conversation_id: "conversation".into(),
                target: crate::ContinuationTarget::Prepared {
                    runtime_id: "runtime".into(),
                    native_conversation_id: "native".into(),
                },
                association,
                dispatch,
            }),
        };
        let failure = || Failure::new(FailureClass::Unavailable, "detail");
        assert!(matches!(
            FirstTurnOutcome::of_result(receipt(
                crate::ContinuationAssociation::Committed,
                crate::ContinuationDispatch::AwaitingReceipt,
            )),
            FirstTurnOutcome::Unknown { .. }
        ));
        assert!(matches!(
            FirstTurnOutcome::of_result(receipt(
                crate::ContinuationAssociation::Committed,
                crate::ContinuationDispatch::Rejected { failure: failure() },
            )),
            FirstTurnOutcome::NotSent { .. }
        ));
        assert!(matches!(
            FirstTurnOutcome::of_result(receipt(
                crate::ContinuationAssociation::Pending {
                    failure: failure(),
                    recovery_id: None,
                    recovery_failure: None,
                },
                crate::ContinuationDispatch::AwaitingReceipt,
            )),
            FirstTurnOutcome::NotSent { .. }
        ));
        let queued = FirstTurnOutcome::of_result(receipt(
            crate::ContinuationAssociation::Committed,
            crate::ContinuationDispatch::Queued {
                queue_id: "queue".into(),
            },
        ));
        let FirstTurnOutcome::Sent { result } = queued else {
            panic!("queued input must be accepted")
        };
        assert!(matches!(
            result.submission_receipt,
            Some(crate::SubmissionReceipt::Queued { ref queue_id }) if queue_id == "queue"
        ));
    }

    #[test]
    fn send_failures_keep_the_meaning_controllers_gave_them() {
        let outcome = |code: &str, class| {
            FirstTurnOutcome::of_failure(Failure::new(class, "detail").with_code(code))
        };
        for code in ["message_delivery_accepted", "runtime_operation_completed"] {
            assert!(matches!(
                outcome(code, FailureClass::Unavailable),
                FirstTurnOutcome::Accepted { failure } if failure.code == "message_delivery_accepted"
            ));
        }
        assert!(matches!(
            outcome("runtime_operation_indeterminate", FailureClass::OutcomeUnknown),
            FirstTurnOutcome::Unknown { failure, .. } if failure.code == "runtime_operation_indeterminate"
        ));
        assert!(matches!(
            outcome("timeout", FailureClass::OutcomeUnknown),
            FirstTurnOutcome::Unknown { failure, .. } if failure.code == "timeout"
        ));
        assert!(matches!(
            outcome("application_failed", FailureClass::Defect),
            FirstTurnOutcome::NotSent { failure, .. } if failure.class() == FailureClass::Defect
        ));
    }
}
