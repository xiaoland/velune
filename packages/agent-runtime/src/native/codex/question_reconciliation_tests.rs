use super::*;
use crate::native::question_reconciliation_tests::{Fixture, pending};

fn async_question(id: &str) -> Value {
    json!({"type":"agentMessage","id":id,"delivery":"async","text":"Synthetic question?","questions":[{"title":"Synthetic question?"}]})
}
fn native_codex_question(session: &mut NativeSession, id: i32, thread: &str) -> String {
    session.codex_handle_record(json!({"id":id,"method":"item/tool/requestUserInput","params":{
        "threadId":thread,"isBlocking":false,"questions":[{"id":"choice","question":"Native question?","isOther":true}]
    }})).unwrap();
    pending(session).last().unwrap().id.clone()
}

#[test]
fn live_answers_and_new_turns_close_questions_but_a_finished_turn_keeps_them() {
    let mut f = Fixture::new();
    let session = &mut f.session;
    let question = async_question("ask");
    session.codex_item(&question, Some("turn"));
    assert_eq!(pending(session).len(), 1);
    session.codex_item(&json!({"type":"userMessage","id":"ordinary","content":[{"type":"text","text":"An unrelated steer"}]}),Some("turn"));
    assert_eq!(pending(session).len(), 1);
    let payload = json!({"questionItemId":json!(["request_user_input_async","ask",0]).to_string(),"question":"Synthetic question?","answer":"Yes"});
    let text = format!(
        "<send_user_message_question_reply>\n{payload}\n</send_user_message_question_reply>"
    );
    session.codex_item(
        &json!({"type":"userMessage","id":"reply","content":[{"type":"text","text":text}]}),
        Some("later"),
    );
    assert!(pending(session).is_empty());
    session.codex_item(&question, Some("turn"));
    assert!(
        pending(session).is_empty(),
        "repeated completed item must not revive the card"
    );
    let steered = async_question("steered");
    session.codex_item(&steered, Some("turn"));
    let payload = json!({"questionItemId":json!(["request_user_input_async","steered",0]).to_string(),"question":"Synthetic question?","answer":"Yes"});
    let text = format!(
        "<send_user_message_question_reply>\n{payload}\n</send_user_message_question_reply>"
    );
    session.codex_item(&json!({"type":"steeringUserMessage","id":"accepted-steer","status":"accepted","input":[{"type":"text","text":text}]}), Some("turn"));
    assert!(pending(session).is_empty());
    session.codex_item(&steered, Some("turn"));
    assert!(
        pending(session).is_empty(),
        "accepted steering resolves without waiting for a user-message echo"
    );
    session.codex_item(&async_question("still-open"), Some("turn"));
    session.settle(RunState::Idle);
    assert_eq!(
        pending(session).len(),
        1,
        "unanswered ConversationInput outlives the turn"
    );
    let started = |turn: &str| json!({"method":"turn/started","params":{"threadId":"parent","turn":{"id":turn,"status":"inProgress"}}});
    session.codex_handle_record(started("turn")).unwrap();
    assert_eq!(pending(session).len(), 1);
    session.codex_handle_record(started("next")).unwrap();
    assert!(
        pending(session).is_empty(),
        "a new turn retires questions the user skipped"
    );
    session.codex_item(&async_question("still-open"), Some("turn"));
    assert!(pending(session).is_empty());
    session.codex_item(&async_question("cut-off"), Some("next"));
    session
        .codex_handle_record(json!({"method":"turn/completed","params":{"threadId":"parent","turn":{"id":"next","status":"interrupted"}}}))
        .unwrap();
    assert!(pending(session).is_empty());
}

#[test]
fn codex_resolved_requests_are_settled_before_parent_child_and_old_turn_filters() {
    let mut f = Fixture::new();
    let session = &mut f.session;
    session.sub_agents.insert("runtime:child".into());
    let child = native_codex_question(session, 77, "child");
    let own = native_codex_question(session, 78, "parent");
    session.codex_item(&async_question("unrelated-async"), Some("turn"));
    session.codex_handle_record(json!({"method":"serverRequest/resolved","params":{"threadId":"child","requestId":999}})).unwrap();
    assert_eq!(pending(session).len(), 3);
    session
        .codex_handle_record(
            json!({"method":"serverRequest/resolved","params":{"threadId":"child","requestId":77}}),
        )
        .unwrap();
    assert!(
        !pending(session)
            .iter()
            .any(|interaction| interaction.id == child)
    );
    assert!(
        pending(session)
            .iter()
            .any(|interaction| interaction.id == own)
    );
    session.codex_handle_record(json!({"method":"serverRequest/resolved","params":{"threadId":"parent","turnId":"older-turn","requestId":78}})).unwrap();
    assert_eq!(pending(session).len(), 1);
    assert!(
        session
            .reply(&own, RuntimeInteractionReply::Cancel)
            .is_err()
    );
    native_codex_question(session, 79, "parent");
    session.fail_connection("test");
    assert!(!session.has_pending_requests());
    assert_eq!(
        pending(session).len(),
        1,
        "RPC loss clears NativeReply, not independent async output"
    );
    assert_eq!(pending(session)[0].id, "codex-async:unrelated-async");
}

#[test]
fn message_time_codex_prefers_later_native_time() {
    let mut f = Fixture::new();
    let session = &mut f.session;
    let item =
        json!({"type":"userMessage","id":"input","content":[{"type":"text","text":"hello"}]});
    session.codex_item(&item, Some("turn"));
    assert!(
        session.snapshot().unwrap().messages[0]
            .timestamp_unix_ms
            .is_some()
    );
    session
        .codex_handle_record(json!({"method":"item/completed","params":{
            "threadId":"parent","turnId":"turn","item":item,"startedAtMs":1234
        }}))
        .unwrap();
    assert_eq!(
        session.snapshot().unwrap().messages[0].timestamp_unix_ms,
        Some(1234)
    );
    session.codex_item(&item, Some("turn"));
    assert_eq!(
        session.snapshot().unwrap().messages[0].timestamp_unix_ms,
        Some(1234)
    );
}
