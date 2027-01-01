use crate::{ConfigurationSnapshot, Failure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ConversationListing {
    Refreshed {
        snapshot: Box<ConfigurationSnapshot>,
    },
    Failed {
        failure: Failure,
    },
    NotAttempted,
}

impl ConversationListing {
    pub fn into_snapshot(self) -> Option<ConfigurationSnapshot> {
        match self {
            Self::Refreshed { snapshot } => Some(*snapshot),
            Self::Failed { .. } | Self::NotAttempted => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum OrganizationEvidence {
    NativeApplied,
    LocalCommitted,
    NativeAndLocal,
    AlreadySatisfied,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum OrganizationItemStatus {
    Applied {
        evidence: OrganizationEvidence,
    },
    Rejected {
        failure: Failure,
    },
    Unknown {
        failure: Failure,
    },
    NotAttempted,
    Partial {
        evidence: OrganizationEvidence,
        pending: Failure,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationItemResult {
    pub runtime_id: String,
    pub conversation_id: String,
    pub status: OrganizationItemStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationReceipt {
    pub items: Vec<OrganizationItemResult>,
    pub listing: ConversationListing,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ConversationRenameEffect {
    Applied,
    Rejected { failure: Failure },
    Unknown { failure: Failure },
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationRenameReceipt {
    pub effect: ConversationRenameEffect,
    pub listing: ConversationListing,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum DeletionEvidence {
    NativeApplied,
    ConfirmedAbsent,
    PreviouslyConfirmed,
    LocalDraftDiscarded,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum SegmentEffect {
    Deleted { evidence: DeletionEvidence },
    Partial { pending: Failure },
    Rejected { failure: Failure },
    Unknown { failure: Failure },
    NotAttempted,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SegmentDeletion {
    pub runtime_id: String,
    pub conversation_id: String,
    pub status: SegmentEffect,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum DeletionAssociation {
    NotApplicable,
    Committed { removed: bool },
    Retained,
    Pending { failure: Failure },
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationDeletionReceipt {
    pub segments: Vec<SegmentDeletion>,
    pub association: DeletionAssociation,
    pub listing: ConversationListing,
    pub cleanup_failures: Vec<Failure>,
}

impl ConversationDeletionReceipt {
    pub fn complete(&self) -> bool {
        match self.association {
            DeletionAssociation::NotApplicable => matches!(
                self.segments.as_slice(),
                [SegmentDeletion {
                    status: SegmentEffect::Deleted { .. },
                    ..
                }]
            ),
            DeletionAssociation::Committed { removed } => removed,
            DeletionAssociation::Retained | DeletionAssociation::Pending { .. } => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Response;

    #[test]
    fn receipts_round_trip_with_their_effect_outcomes() {
        let failure = Failure::invalid("synthetic");
        let receipts = [
            Response::OrganizeConversations(OrganizationReceipt {
                items: vec![OrganizationItemResult {
                    runtime_id: "fixture".into(),
                    conversation_id: "fixture:one".into(),
                    status: OrganizationItemStatus::Partial {
                        evidence: OrganizationEvidence::NativeApplied,
                        pending: failure.clone(),
                    },
                }],
                listing: ConversationListing::NotAttempted,
            }),
            Response::RenameConversation(ConversationRenameReceipt {
                effect: ConversationRenameEffect::Applied,
                listing: ConversationListing::Failed {
                    failure: failure.clone(),
                },
            }),
            Response::DeleteConversation(ConversationDeletionReceipt {
                segments: vec![SegmentDeletion {
                    runtime_id: "fixture".into(),
                    conversation_id: "fixture:one".into(),
                    status: SegmentEffect::NotAttempted,
                }],
                association: DeletionAssociation::Pending { failure },
                listing: ConversationListing::NotAttempted,
                cleanup_failures: Vec::new(),
            }),
        ];
        for receipt in receipts {
            let encoded = serde_json::to_value(receipt).unwrap();
            let decoded: Response = serde_json::from_value(encoded.clone()).unwrap();
            assert_eq!(serde_json::to_value(decoded).unwrap(), encoded);
        }
    }
}
