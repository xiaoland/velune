use crate::conversation::{Message, MessageBlock};

/// Cohub helpers transport upstream failure text. They do not classify it:
/// this registered input boundary applies the shared classifier and credential
/// redaction before the live session or history projection stores the block.
pub(super) fn normalize_message(message: &mut Message) {
    for block in &mut message.blocks {
        if let MessageBlock::RuntimeFailure {
            failure, detail, ..
        } = block
        {
            *detail = crate::conversation::sanitize_upstream_failure_text(detail);
            *failure = crate::conversation::classify_upstream_failure_text(detail);
        }
    }
}

pub(super) fn normalize_messages(messages: &mut [Message]) {
    for message in messages {
        normalize_message(message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{MessageRole, RuntimeFailureKind};

    #[test]
    fn cohub_helper_failure_text_is_classified_and_redacted_at_the_boundary() {
        let mut message = Message {
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
            id: "failure".into(),
            completed: true,
            role: MessageRole::System,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![MessageBlock::RuntimeFailure {
                failure: RuntimeFailureKind::Other,
                detail: "Provider rate limit reached Authorization: Bearer cohub-secret".into(),
                retry: None,
            }],
        };
        normalize_message(&mut message);
        let MessageBlock::RuntimeFailure {
            failure, detail, ..
        } = &message.blocks[0]
        else {
            panic!("failure block")
        };
        assert_eq!(*failure, RuntimeFailureKind::RateLimited);
        assert_eq!(
            detail,
            "Provider rate limit reached Authorization: Bearer [redacted]"
        );
    }
}
