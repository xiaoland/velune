use super::*;

fn send(f: &mut Fixture) -> String {
    f.session.settle(RunState::Idle);
    f.session.send_claude_composed(&composed_input()).unwrap()
}

#[test]
fn claude_composed_queued_receipt_confirms_acceptance_before_start() {
    let mut f = Fixture::with_version("2.1.327");
    let id = send(&mut f);
    f.event(json!({"type":"command_lifecycle","state":"queued","command_uuid":"other","session_id":"parent"}));
    assert!(f.session.take_claude_composed_acceptance().is_none());
    f.event(json!({"type":"command_lifecycle","state":"queued","command_uuid":id,"session_id":"parent"}));
    assert_eq!(
        f.session.take_claude_composed_acceptance(),
        Some(ClaudeComposedAcceptance::Accepted {
            message_id: id.clone()
        })
    );
    f.event(json!({"type":"command_lifecycle","state":"started","command_uuid":id,"session_id":"parent"}));
    assert!(f.session.take_claude_composed_acceptance().is_none());
    assert_eq!(f.session.snapshot().unwrap().messages.len(), 1);
}

#[test]
fn claude_composed_cancelled_before_start_is_rejected_not_left_to_time_out() {
    let mut f = Fixture::with_version("2.1.327");
    let id = send(&mut f);
    f.event(json!({"type":"command_lifecycle","state":"cancelled","command_uuid":"other","session_id":"parent"}));
    assert!(f.session.take_claude_composed_acceptance().is_none());
    f.event(json!({"type":"command_lifecycle","state":"cancelled","command_uuid":id,"session_id":"parent"}));
    assert!(matches!(
        f.session.take_claude_composed_acceptance(),
        Some(ClaudeComposedAcceptance::Rejected { message_id, .. }) if message_id == id
    ));
    assert!(f.session.snapshot().unwrap().messages.is_empty());
}
