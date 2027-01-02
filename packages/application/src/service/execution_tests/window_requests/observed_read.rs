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
            observation_cursor: 0,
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
            displayed_content_version: None,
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

#[test]
fn concurrent_explicit_and_observed_refreshes_share_one_native_read() {
    use crate::service::conversation_history::{HistoryPurpose, StartHistoryRequest};

    for background_first in [true, false] {
        let (root, options, setup) = window_request_fixture();
        let app = ApplicationService::open(options).unwrap();
        let view = ClientViewId("primary-reader".into());
        app.execute(view.clone(), setup).unwrap();
        let Response::ReadConversation(opened) = app
            .execute(
                view.clone(),
                Command::ReadConversation {
                    runtime_id: "codex".into(),
                    conversation_id: WINDOW_CONVERSATION.into(),
                },
            )
            .unwrap()
        else {
            panic!("expected a full retained conversation");
        };
        assert!(opened.snapshot.is_some());
        root.write("history-calls", "");
        let latest = "reply from a shared history read";
        root.write("external-final-reply", latest);

        let (first_reply, first_result) = mpsc::channel();
        let (second_reply, second_result) = mpsc::channel();
        app.sender
            .send(Job::McpContinuation(Box::new(move |owner| {
                let refresh = |owner: &mut Owner, view, reply: CommandReply| {
                    owner.start_history(StartHistoryRequest {
                        view,
                        context: None,
                        runtime_id: "codex".into(),
                        id: WINDOW_CONVERSATION.into(),
                        purpose: HistoryPurpose::Refresh,
                        reply: reply.into(),
                        completion: owner.owner_sender.clone(),
                    });
                };
                let observe = |owner: &mut Owner| {
                    let request = owner
                        .application
                        .runtime
                        .take_observed_source_refresh(WINDOW_CONVERSATION);
                    assert!(request.is_some(), "one source refresh must be due");
                    owner.submit_source_refresh(
                        view.clone(),
                        None,
                        owner.owner_sender.clone(),
                        request,
                    );
                };
                owner
                    .application
                    .runtime
                    .observed_source_changed(WINDOW_CONVERSATION);
                // The owner cannot process a history completion until these three
                // requests have been admitted, even when the worker is fast.
                if background_first {
                    observe(owner);
                    refresh(owner, view.clone(), first_reply.into());
                } else {
                    refresh(owner, view.clone(), first_reply.into());
                    observe(owner);
                }
                refresh(
                    owner,
                    ClientViewId("secondary-reader".into()),
                    second_reply.into(),
                );
            })))
            .unwrap();
        for result in [first_result, second_result] {
            let Response::OpenConversation(result) = result
                .recv_timeout(Duration::from_secs(15))
                .expect("joined refresh must finish")
                .unwrap()
                .response
            else {
                panic!("expected an explicit refresh response");
            };
            let snapshot = result.snapshot.unwrap();
            assert!(snapshot.messages.iter().flat_map(|message| &message.blocks).any(
                |block| matches!(block, crate::DeliveredBlock::Text { text } if text == latest)
            ));
        }
        let calls = fs::read_to_string(root.join("history-calls")).unwrap();
        assert_eq!(
            calls.lines().filter(|line| *line == "full-turns").count(),
            1,
            "one native history read must satisfy both views and the watch ({background_first}): {calls}"
        );
        app.close(false).unwrap();
    }
}
