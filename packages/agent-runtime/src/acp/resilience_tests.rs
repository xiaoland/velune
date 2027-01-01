use super::tests::synthetic_client;
use super::*;

fn drive(client: &mut Client, ready: impl Fn(&Client) -> bool) {
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while !ready(client) {
        assert!(
            Instant::now() < deadline,
            "ACP peer did not reach the expected state"
        );
        client.poll().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn has_text(client: &Client, needle: &str) -> bool {
    client.snapshot().is_some_and(|snapshot| {
        snapshot
            .messages
            .iter()
            .flat_map(|message| &message.blocks)
            .any(|block| matches!(block, MessageBlock::Text { text } if text.contains(needle)))
    })
}

#[test]
fn malformed_known_update_is_dropped_without_tearing_down_the_connection() {
    let (mut client, home) = synthetic_client("bad-update");
    client.create(&home, "synthetic-acp").unwrap();
    client.send("go", &[]).unwrap();
    drive(&mut client, |client| !client.turn_running());
    assert!(!client.connection_closed());
    assert!(has_text(&client, "after bad update"));
    client.shutdown().unwrap();
}

#[test]
fn unknown_stop_reason_ends_the_turn_instead_of_failing_the_connection() {
    let (mut client, home) = synthetic_client("unknown-stop");
    client.create(&home, "synthetic-acp").unwrap();
    client.send("go", &[]).unwrap();
    drive(&mut client, |client| !client.turn_running());
    assert!(!client.connection_closed());
    assert!(has_text(&client, "finished work"));
    assert_ne!(client.snapshot().unwrap().run_state, RunState::Failed);
    client.shutdown().unwrap();
}

#[test]
fn permission_request_without_options_is_cancelled_not_fatal() {
    let (mut client, home) = synthetic_client("empty-permission");
    client.create(&home, "synthetic-acp").unwrap();
    client.send("go", &[]).unwrap();
    drive(&mut client, |client| !client.turn_running());
    assert!(!client.connection_closed());
    assert!(has_text(&client, "empty options cancelled"));
    client.shutdown().unwrap();
}

#[test]
fn full_interaction_queue_cancels_the_overflow_request_and_keeps_the_rest() {
    let (mut client, home) = synthetic_client("capacity");
    client.create(&home, "synthetic-acp").unwrap();
    client.send("go", &[]).unwrap();
    drive(&mut client, |client| has_text(client, "capacity cancelled"));
    assert!(!client.connection_closed());
    assert_eq!(client.snapshot().unwrap().pending_interactions.len(), 32);
    client.shutdown().unwrap();
}

#[test]
fn model_option_without_category_is_found_by_its_conventional_id() {
    let (mut client, home) = synthetic_client("model-id-only");
    client.create(&home, "synthetic-acp").unwrap();
    assert_eq!(client.models().unwrap().len(), 2);
    assert_eq!(client.current_model_id(), Some("model/a"));
    client.select_model("model/b").unwrap();
    assert_eq!(client.current_model_id(), Some("model/b"));
    client.shutdown().unwrap();
}

#[test]
fn silent_agent_after_cancel_is_force_ended_after_the_grace_period() {
    let (mut client, home) = synthetic_client("cancel-silent");
    client.create(&home, "synthetic-acp").unwrap();
    client.cancel_grace = std::time::Duration::from_millis(100);
    client.send("go", &[]).unwrap();
    client.cancel().unwrap();
    assert!(client.turn_running());
    drive(&mut client, |client| !client.turn_running());
    assert!(client.connection_closed());
}

#[test]
fn open_and_history_requests_wait_longer_than_ordinary_requests() {
    assert_eq!(
        request_timeout("session/set_config_option"),
        CONTROL_TIMEOUT
    );
    assert_eq!(request_timeout("session/close"), CONTROL_TIMEOUT);
    for method in [
        "initialize",
        "session/new",
        "session/resume",
        "session/load",
    ] {
        assert!(request_timeout(method) > CONTROL_TIMEOUT, "{method}");
    }
}
