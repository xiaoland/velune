use super::*;

/// Opening the phone installs the first file watch and acknowledges the displayed row.
/// A native reply written in the gap before the watch still has to reach that open phone.
#[test]
fn marking_the_displayed_row_read_cannot_hide_a_reply_behind_source_failure_backoff() {
    let (root, options, setup) = window_request_fixture();
    root.dir("sessions");
    let app = ApplicationService::open(options).unwrap();
    let view = "acknowledging-reader";
    let run = |command| app.execute(ClientViewId(view.into()), command).unwrap();
    run(setup);
    let Response::ReadConversationHistoryPage(Some(page)) =
        run(Command::ReadConversationHistoryPage {
            runtime_id: "codex".into(),
            conversation_id: WINDOW_CONVERSATION.into(),
            before: None,
            retain: true,
        })
    else {
        panic!("expected a retained page");
    };
    let shown = page.snapshot.conversation;
    let reply = "new result while the user was opening this row";
    root.write("external-final-reply", reply);
    root.write(
        "rollout.jsonl",
        "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\",\"turn_id\":\"400\"}}\n",
    );
    root.write("hold-items", "");
    let watch = |since, wait_ms| Command::AwaitChanges {
        list: None,
        composer: None,
        conversations: vec![velune_application_api::ConversationWatch {
            runtime_id: "codex".into(),
            conversation_id: WINDOW_CONVERSATION.into(),
            since,
        }],
        topics: vec![],
        wait_ms,
    };
    let waiting = request_later(&app, view, watch(page.snapshot.cursor, 5_000));
    assert!(
        velune_test_support::wait_until(Duration::from_secs(5), || {
            root.join("reader-pid").exists()
        }),
        "first file watch did not start reading the new head"
    );
    run(Command::OrganizeConversations {
        conversations: vec![crate::ConversationReference {
            runtime_id: "codex".into(),
            conversation_id: WINDOW_CONVERSATION.into(),
            native_read_state: shown.native_read_state,
            displayed_activity_unix_ms: shown.updated_at_unix_ms,
        }],
        change: crate::ConversationOrganizationChange::MarkRead,
    });
    fs::remove_file(root.join("hold-items")).unwrap();
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut next = waiting;
    loop {
        let Response::AwaitChanges(notice) = next
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("a successful read acknowledgement must not trigger source-failure backoff")
            .unwrap()
        else {
            panic!("expected a change notice")
        };
        let [change] = notice.conversations.as_slice() else {
            panic!("expected the acknowledged conversation")
        };
        let crate::SnapshotUpdate::Changed { snapshot } = &change.update else {
            panic!("expected an updated snapshot")
        };
        if snapshot
            .messages
            .iter()
            .flat_map(|row| &row.blocks)
            .any(|block| matches!(block, crate::DeliveredBlock::Text { text } if text == reply))
        {
            break;
        }
        next = request_later(&app, view, watch(snapshot.cursor, 5_000));
    }
    app.close(false).unwrap();
}
