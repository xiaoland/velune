use super::*;
use crate::conversation::{ConversationSnapshot, Message, MessageRole};

fn history_snapshot() -> ConversationSnapshot {
    let mut snapshot = PiProjection::new(ConversationSummary {
        initiator: None,
        native_read_state: None,
        id: "native:thread".into(),
        runtime_id: "native".into(),
        title: velune_conversation::ConversationTitle::Untitled,
        created_at_unix_ms: None,
        updated_at_unix_ms: None,
        cwd: None,
        native_activity: None,
        content_version: None,
        can_rename: false,
        can_delete: false,
        parent_conversation_id: None,
        fork_parent_id: None,
    })
    .snapshot
    .unwrap();
    snapshot.messages = vec![
        user("u1", "turn-1"),
        user("u2", "turn-2"),
        Message {
            id: "provisional-anchor".into(),
            role: MessageRole::Assistant,
            blocks: Vec::new(),
            completed: true,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
        },
    ];
    snapshot
}

fn user(id: &str, turn: &str) -> Message {
    Message {
        id: id.into(),
        role: MessageRole::User,
        blocks: Vec::new(),
        completed: true,
        timestamp_unix_ms: None,
        timestamp_is_observed: false,
        turn_settings: None,
        turn_usage: None,
        branch_point: Some(turn.into()),
        agent_source: None,
        phase: None,
        delivery: Default::default(),
    }
}

#[test]
fn submission_boundary_resolves_provisional_identity_and_selects_only_the_accepted_turn() {
    let mut snapshot = history_snapshot();
    let boundary = SubmissionMessageBoundary::capture(&snapshot);
    assert!(matches!(
        boundary.submitted_user(&snapshot, Some("turn-3")),
        SubmittedUser::AwaitingEcho
    ));
    snapshot.messages.last_mut().unwrap().id = "confirmed-anchor".into();
    snapshot.message_identity_confirmations = vec![
        crate::conversation::MessageIdentityConfirmation {
            previous_id: "provisional-anchor".into(),
            current_id: "intermediate-anchor".into(),
        },
        crate::conversation::MessageIdentityConfirmation {
            previous_id: "intermediate-anchor".into(),
            current_id: "confirmed-anchor".into(),
        },
    ];
    snapshot.messages.push(user("u3", "turn-3"));
    assert!(
        matches!(boundary.submitted_user(&snapshot, Some("turn-3")), SubmittedUser::Echo(id) if id == "u3")
    );
    assert!(matches!(
        boundary.submitted_user(&snapshot, Some("different-turn")),
        SubmittedUser::BoundaryUnavailable
    ));
    let mut user_anchor = history_snapshot();
    user_anchor.messages.pop();
    let boundary = SubmissionMessageBoundary::capture(&user_anchor);
    user_anchor.messages.last_mut().unwrap().id = "confirmed-u2".into();
    user_anchor.message_identity_confirmations.push(
        crate::conversation::MessageIdentityConfirmation {
            previous_id: "u2".into(),
            current_id: "confirmed-u2".into(),
        },
    );
    assert!(matches!(
        boundary.submitted_user(&user_anchor, Some("turn-3")),
        SubmittedUser::AwaitingEcho
    ));
    user_anchor.messages.push(user("u3", "turn-3"));
    assert!(
        matches!(boundary.submitted_user(&user_anchor, Some("turn-3")), SubmittedUser::Echo(id) if id == "u3")
    );
}

#[test]
fn submission_boundary_missing_anchor_or_confirmation_cycle_never_guesses_a_user() {
    let mut changed_prefix = history_snapshot();
    let boundary = SubmissionMessageBoundary::capture(&changed_prefix);
    changed_prefix.messages.remove(0);
    assert!(matches!(
        boundary.submitted_user(&changed_prefix, Some("turn-3")),
        SubmittedUser::BoundaryUnavailable
    ));
    let mut snapshot = history_snapshot();
    let boundary = SubmissionMessageBoundary::capture(&snapshot);
    snapshot.messages.pop();
    snapshot.messages.push(user("u3", "turn-3"));
    assert!(matches!(
        boundary.submitted_user(&snapshot, Some("turn-3")),
        SubmittedUser::BoundaryUnavailable
    ));
    snapshot.message_identity_confirmations = vec![
        crate::conversation::MessageIdentityConfirmation {
            previous_id: "provisional-anchor".into(),
            current_id: "intermediate-anchor".into(),
        },
        crate::conversation::MessageIdentityConfirmation {
            previous_id: "intermediate-anchor".into(),
            current_id: "provisional-anchor".into(),
        },
    ];
    assert!(matches!(
        boundary.submitted_user(&snapshot, Some("turn-3")),
        SubmittedUser::BoundaryUnavailable
    ));
}
