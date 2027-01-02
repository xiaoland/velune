use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotResult {
    pub snapshot: Option<crate::DeliveredSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub composer_target_basis: Option<crate::ComposerTargetBasis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub submitted_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub submission_receipt: Option<SubmissionReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub continuation: Option<ContinuationReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContinuationReceipt {
    pub conversation_id: String,
    pub target: ContinuationTarget,
    pub association: ContinuationAssociation,
    pub dispatch: ContinuationDispatch,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ContinuationTarget {
    Imported {
        runtime_id: String,
        native_conversation_id: String,
    },
    Prepared {
        runtime_id: String,
        native_conversation_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ContinuationAssociation {
    Committed,
    NotAttempted {
        failure: crate::Failure,
    },
    Pending {
        failure: crate::Failure,
        recovery_id: Option<String>,
        recovery_failure: Option<crate::Failure>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ContinuationDispatch {
    NotAttempted,
    Queued { queue_id: String },
    AwaitingReceipt,
    Accepted { diagnostic: Option<crate::Failure> },
    Rejected { failure: crate::Failure },
    Unknown { failure: crate::Failure },
}

#[uniffi::export]
pub fn continuation_input_failure(receipt: ContinuationReceipt) -> Option<crate::Failure> {
    receipt.input_failure()
}

impl ContinuationReceipt {
    pub fn input_failure(&self) -> Option<crate::Failure> {
        if let ContinuationAssociation::NotAttempted { failure } = &self.association {
            let mut failure = failure.clone();
            failure.phase = "continuation_association".into();
            failure.message = format!("原生副本已创建，关联和派发均未开始。{}", failure.message);
            return Some(failure);
        }
        if let ContinuationAssociation::Pending {
            failure,
            recovery_failure,
            ..
        } = &self.association
        {
            let mut failure = failure.clone();
            failure.phase = "continuation_association".into();
            failure.message = format!(
                "原生副本已创建，关联待保存，输入尚未派发。{}",
                failure.message
            );
            if let Some(error) = recovery_failure {
                failure
                    .message
                    .push_str(&format!("。恢复记录保存失败：{}", error.message));
            }
            return Some(failure);
        }
        let (mut failure, detail) = match &self.dispatch {
            ContinuationDispatch::Rejected { failure } => {
                (failure.clone(), "会话关联已保存，输入派发失败")
            }
            ContinuationDispatch::Unknown { failure } => {
                let mut failure = failure.clone();
                failure.failure_class = crate::FailureClass::OutcomeUnknown;
                (failure, "会话关联已保存，派发结果待确认，请先核对")
            }
            ContinuationDispatch::AwaitingReceipt => (
                crate::Failure::new(crate::FailureClass::OutcomeUnknown, "请先核对会话结果"),
                "会话关联已保存，输入尚未确认接纳",
            ),
            ContinuationDispatch::NotAttempted => (
                crate::Failure::new(crate::FailureClass::Unavailable, "可在已关联的会话中继续"),
                "会话关联已保存，输入尚未确认接纳",
            ),
            ContinuationDispatch::Accepted { .. } | ContinuationDispatch::Queued { .. } => {
                return None;
            }
        };
        failure.phase = "continuation_dispatch".into();
        failure.message = format!("{detail}。{}", failure.message);
        Some(failure)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum SubmissionReceipt {
    #[serde(rename_all = "camelCase")]
    Queued {
        queue_id: String,
    },
    Sending,
}

#[cfg(test)]
mod submission_contract_tests {
    use super::*;

    #[test]
    fn awaiting_continuation_receipt_is_not_a_rejection() {
        let receipt = ContinuationReceipt {
            conversation_id: "conversation".into(),
            target: ContinuationTarget::Prepared {
                runtime_id: "runtime".into(),
                native_conversation_id: "native".into(),
            },
            association: ContinuationAssociation::Committed,
            dispatch: ContinuationDispatch::AwaitingReceipt,
        };
        assert_eq!(
            receipt.input_failure().unwrap().class(),
            crate::FailureClass::OutcomeUnknown,
        );
    }

    #[test]
    fn submission_metadata_is_optional_and_does_not_change_composed_input() {
        let old_reply: SnapshotResult = serde_json::from_value(serde_json::json!({
            "snapshot": null
        }))
        .unwrap();
        assert!(old_reply.submission_receipt.is_none());
        assert!(old_reply.submitted_message_id.is_none());
        let old_queue: crate::conversation::QueuedMessage = serde_json::from_value(
            serde_json::json!({"id":"q", "text":"same input", "attachments":[]}),
        )
        .unwrap();
        assert!(old_queue.submission_id.is_none());
        assert!(old_queue.edit_context.is_none());
        assert!(!old_queue.pending_steer);
        let mut queue = serde_json::to_value(old_queue).unwrap();
        assert!(queue.get("pendingSteer").is_none());
        queue["pendingSteer"] = true.into();
        let pending: crate::conversation::QueuedMessage =
            serde_json::from_value(queue.clone()).unwrap();
        assert!(pending.pending_steer);
        assert_eq!(serde_json::to_value(pending).unwrap(), queue);
        let input = serde_json::json!({"text":"same input", "effort":null,
            "permissionMode":null, "attachments":[]});
        let old_command = serde_json::json!({"command":"sendTurn", "parameters":{
            "source_runtime_id":"source", "conversation_id":"conversation",
            "target_runtime_id":"target", "selection":null, "turn":input
        }});
        let mut command: crate::Command = serde_json::from_value(old_command.clone()).unwrap();
        assert!(matches!(
            &command,
            crate::Command::SendTurn {
                submission_id: None,
                ..
            }
        ));
        let mut old_handoff = old_command.clone();
        old_handoff["command"] = "queueHandoffSummary".into();
        old_handoff["parameters"]["summary_model"] = serde_json::Value::Null;
        old_handoff["parameters"]["effort"] = serde_json::Value::Null;
        let old_handoff: crate::Command = serde_json::from_value(old_handoff).unwrap();
        assert!(matches!(
            old_handoff,
            crate::Command::QueueHandoffSummary {
                submission_id: None,
                ..
            }
        ));
        let mut tracked = old_command;
        tracked["parameters"]["submissionId"] = "opaque-client-token".into();
        let mut tracked: crate::Command = serde_json::from_value(tracked).unwrap();
        assert_eq!(
            serde_json::to_value(command.composed_turn_mut()).unwrap(),
            serde_json::to_value(tracked.composed_turn_mut()).unwrap()
        );
        assert_eq!(
            serde_json::to_value(SubmissionReceipt::Queued {
                queue_id: "q".into()
            })
            .unwrap(),
            serde_json::json!({"status":"queued", "queueId":"q"})
        );
        assert_eq!(
            serde_json::to_value(SubmissionReceipt::Sending).unwrap(),
            serde_json::json!({"status":"sending"})
        );
        let edit: crate::Command = serde_json::from_value(serde_json::json!({
            "command":"editSendQueue", "parameters": {"runtime_id":"source",
                "conversation_id":"conversation", "operation":{"kind":"resume"}}
        }))
        .unwrap();
        assert!(matches!(
            edit,
            crate::Command::EditSendQueue {
                submission_id: None,
                ..
            }
        ));
    }

    #[test]
    fn queue_replacement_resolves_new_attachments_and_preserves_retained_indices() {
        let wire = serde_json::json!({
            "command": "editSendQueue",
            "parameters": {
                "runtime_id": "source",
                "conversation_id": "conversation",
                "operation": {
                    "kind": "replace",
                    "id": "queue",
                    "expectedRevision": 4,
                    "targetRuntimeId": "target",
                    "selection": null,
                    "retainedAttachments": [1],
                    "turn": {"text": "edited", "attachments": ["attachment:uploaded"]}
                }
            }
        });
        let mut command: crate::Command = serde_json::from_value(wire).unwrap();
        let turn = command.composed_turn_mut().unwrap();
        assert_eq!(turn.attachments, ["attachment:uploaded"]);
        turn.attachments[0] = "/synthetic/uploaded".into();
        let serialized = serde_json::to_value(command).unwrap();
        let operation = &serialized["parameters"]["operation"];
        assert_eq!(operation["expectedRevision"], 4);
        assert_eq!(operation["targetRuntimeId"], "target");
        assert_eq!(operation["retainedAttachments"], serde_json::json!([1]));
        assert_eq!(operation["turn"]["attachments"][0], "/synthetic/uploaded");
    }
}
