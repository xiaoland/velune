use crate::{DeliveredBlock, DeliveredMessage};
use velune_conversation::{
    MessageIdentityConfirmation, MessageRole, TranscriptOutlineEntry, resolve_message_identity,
};

/// A content candidate is display evidence only. It cannot settle delivery.
#[derive(Debug, Clone, uniffi::Record)]
pub struct SubmissionEchoCandidate {
    pub message_id: String,
    pub confirmed: bool,
}

#[uniffi::export]
pub fn submission_echo_candidate(
    submitted_message_id: Option<String>,
    previous_anchor: Option<String>,
    previous_count: Option<u64>,
    outline: Vec<TranscriptOutlineEntry>,
    confirmations: Vec<MessageIdentityConfirmation>,
) -> Option<SubmissionEchoCandidate> {
    if let Some(id) = submitted_message_id {
        let current = resolve_message_identity(id, confirmations);
        return outline
            .iter()
            .any(|row| row.message_id == current)
            .then_some(SubmissionEchoCandidate {
                message_id: current,
                confirmed: true,
            });
    }
    let index = match previous_anchor {
        None => 0,
        Some(anchor) => match outline.iter().position(|row| row.id == anchor) {
            Some(index) => index + 1,
            None if previous_count.and_then(|count| count.checked_add(1))
                == Some(outline.len() as u64) =>
            {
                outline.len().checked_sub(1)?
            }
            None => return None,
        },
    };
    Some(SubmissionEchoCandidate {
        message_id: outline.get(index)?.message_id.clone(),
        confirmed: false,
    })
}

#[uniffi::export]
pub fn submission_echo_matches(
    candidate: SubmissionEchoCandidate,
    text: String,
    has_attachments: bool,
    message: Option<DeliveredMessage>,
) -> bool {
    if candidate.confirmed {
        return true;
    }
    // The native preview has no immutable attachment byte evidence. A filename,
    // media type or attachment count cannot identify the submitted input.
    if has_attachments {
        return false;
    }
    let Some(message) = message else {
        return false;
    };
    if message.id != candidate.message_id || message.role != MessageRole::User {
        return false;
    }
    let mut parts = Vec::new();
    for block in &message.blocks {
        match block {
            DeliveredBlock::Text { text } => parts.push(text.as_str()),
            _ => return false,
        }
    }
    parts.join("\n\n").trim() == text.trim()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DeliveredImageSource;

    fn row(id: &str) -> TranscriptOutlineEntry {
        TranscriptOutlineEntry {
            id: id.into(),
            message_id: id.into(),
        }
    }

    #[test]
    fn known_identity_never_falls_back_to_another_input() {
        let outline = vec![row("changed-anchor"), row("different-input")];
        assert!(
            submission_echo_candidate(
                Some("receipt".into()),
                Some("anchor".into()),
                Some(1),
                outline.clone(),
                vec![]
            )
            .is_none()
        );
        let candidate = submission_echo_candidate(
            Some("receipt".into()),
            Some("anchor".into()),
            Some(1),
            outline,
            vec![MessageIdentityConfirmation {
                previous_id: "receipt".into(),
                current_id: "different-input".into(),
            }],
        )
        .unwrap();
        assert!(submission_echo_matches(
            candidate,
            "anything".into(),
            true,
            None
        ));
    }

    #[test]
    fn same_text_and_attachment_type_do_not_pair_distinct_images() {
        let candidate = submission_echo_candidate(
            None,
            Some("anchor".into()),
            Some(1),
            vec![row("anchor"), row("image")],
            vec![],
        )
        .unwrap();
        let message = DeliveredMessage {
            stamp: 0,
            completed: true,
            id: "image".into(),
            role: MessageRole::User,
            timestamp_unix_ms: None,
            blocks: vec![
                DeliveredBlock::Text {
                    text: "same".into(),
                },
                DeliveredBlock::Image {
                    media_type: None,
                    source: DeliveredImageSource::Path {
                        path: "same.png".into(),
                    },
                },
            ],
            delivery: None,
        };
        assert!(!submission_echo_matches(
            candidate,
            "same".into(),
            true,
            Some(message)
        ));
    }
}
