use super::*;

#[test]
fn queue_steer_and_stop_through_live_bridge() {
    let root = TempRoot::new("cohub-live-bridge");
    let server = loopback::start_mock_server(&loopback::node_binary());
    server.testing("external");
    let app = live_bridge(&root, &server);
    let execute = |command| app.execute(ClientViewId("bridge".into()), command).unwrap();
    let id = format!("{RUNTIME_ID}:space-home/sess-1");
    execute(Command::OpenConversation {
        runtime_id: RUNTIME_ID.into(),
        conversation_id: id.clone(),
    });
    let edit = |operation| {
        let Response::EditSendQueue(result) = execute(Command::EditSendQueue {
            submission_id: Some("ours".into()),
            runtime_id: RUNTIME_ID.into(),
            conversation_id: id.clone(),
            operation,
        }) else {
            panic!("queue response")
        };
        result.snapshot.unwrap()
    };
    let queued = edit(SendQueueOperation::Add {
        source_runtime_id: RUNTIME_ID.into(),
        target_runtime_id: RUNTIME_ID.into(),
        selection: None,
        turn: input("from Velune"),
    });
    assert_eq!(
        queue_ids(&queued),
        ["cohub-queued:web-queue", "cohub-queued:turn-4"]
    );
    let steered = edit(SendQueueOperation::Steer {
        id: queued.follow_up.queue[1].id.clone(),
        expected_revision: None,
    });
    assert!(steered.follow_up.queue[1].pending_steer && !steered.follow_up.queue[0].pending_steer);
    for _ in 0..2 {
        let Response::Cancel(result) = execute(Command::Cancel {
            runtime_id: RUNTIME_ID.into(),
            conversation_id: id.clone(),
        }) else {
            panic!("cancel response")
        };
        assert_eq!(result.snapshot.unwrap().run_state, RunState::Stopping);
    }
    app.close(false).unwrap();
    let state = server.testing("state");
    assert_eq!(
        state["writes"],
        json!([
            ["prompt", "ours"],
            ["steer", "turn-4"],
            ["abort", "external"]
        ])
    );
    assert_eq!(state["turns"]["external"]["status"], "abort_requested");
    assert_eq!(state["turns"]["turn-4"]["intent"], "steer");
}

#[test]
fn cancel_waits_for_prompt_receipt_and_aborts_the_accepted_server_turn() {
    let root = TempRoot::new("cohub-stop-pending");
    let server = loopback::start_mock_server(&loopback::node_binary());
    let (app, requests) = observe_live_bridge_writes(&root, &server, 2);
    let draft = bridge_draft(&app);
    let execute = |command| app.execute(ClientViewId("bridge".into()), command).unwrap();
    let begin = |command| begin_live_command(&app, command);
    server.testing("hold-prompt");
    let send = begin(Command::SendTurn {
        submission_id: None,
        source_runtime_id: RUNTIME_ID.into(),
        conversation_id: draft.clone(),
        target_runtime_id: RUNTIME_ID.into(),
        selection: None,
        turn: input("stop after receipt"),
    });
    assert_eq!(requests.recv_timeout(LIMIT).unwrap(), "send");
    let cancel = |id: &str| Command::Cancel {
        runtime_id: RUNTIME_ID.into(),
        conversation_id: id.into(),
    };
    let stopped = begin(cancel(&draft));
    let written_before_ack = requests.recv_timeout(LIMIT);
    let owner_reply = begin(Command::ReadComposerOwner).recv_timeout(LIMIT);
    input::pending(&send);
    server.testing("release-prompt");
    assert_eq!(written_before_ack.unwrap(), "cancel");
    owner_reply.unwrap().unwrap();
    let Response::SendTurn(sent) = response(send).unwrap() else {
        panic!("send response")
    };
    assert_eq!(sent.submission_receipt, Some(SubmissionReceipt::Sending));
    assert_eq!(
        sent.submitted_message_id.as_deref(),
        Some("cohub-user:turn-2")
    );
    let id = sent.snapshot.unwrap().conversation.id;
    assert_eq!(id, format!("{RUNTIME_ID}:space-home/sess-1"));
    let Response::Cancel(stopped) = response(stopped).unwrap() else {
        panic!("cancel response")
    };
    let stopped = stopped.snapshot.unwrap();
    assert_eq!(stopped.conversation.id, id);
    assert_eq!(stopped.run_state, RunState::Stopping);
    let Response::Cancel(repeated) = execute(cancel(&id)) else {
        panic!("repeated cancel response")
    };
    assert_eq!(repeated.snapshot.unwrap().run_state, RunState::Stopping);
    let state = server.testing("state");
    assert_eq!(state["writes"].as_array().unwrap().len(), 2);
    assert_eq!(state["writes"][0][0], "prompt");
    assert_eq!(state["writes"][1], json!(["abort", "turn-2"]));
    assert_eq!(state["turns"]["turn-2"]["status"], "abort_requested");
    app.close(false).unwrap();
}

#[test]
fn concurrent_prompts_keep_their_receipts_and_server_order() {
    let root = TempRoot::new("cohub-pending-prompts");
    let server = loopback::start_mock_server(&loopback::node_binary());
    let (app, requests) = observe_live_bridge_writes(&root, &server, 2);
    let draft = bridge_draft(&app);
    server.testing("hold-prompt");
    server.testing("hold-prompt");

    let first = begin_live_command(
        &app,
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: RUNTIME_ID.into(),
            conversation_id: draft.clone(),
            target_runtime_id: RUNTIME_ID.into(),
            selection: None,
            turn: input("first pending"),
        },
    );
    assert_eq!(requests.recv_timeout(LIMIT).unwrap(), "send");
    let second = begin_live_command(
        &app,
        Command::EditSendQueue {
            submission_id: Some("second-pending".into()),
            runtime_id: RUNTIME_ID.into(),
            conversation_id: draft,
            operation: SendQueueOperation::Add {
                source_runtime_id: RUNTIME_ID.into(),
                target_runtime_id: RUNTIME_ID.into(),
                selection: None,
                turn: input("second pending"),
            },
        },
    );
    let second_written = requests.recv_timeout(LIMIT);
    input::pending(&first);
    server.testing("release-prompt");
    assert_eq!(second_written.unwrap(), "send");
    let Response::SendTurn(first) = response(first).unwrap() else {
        panic!("first reply")
    };
    assert_eq!(first.submission_receipt, Some(SubmissionReceipt::Sending));
    assert_eq!(
        first.submitted_message_id.as_deref(),
        Some("cohub-user:turn-2")
    );
    assert_eq!(
        first.snapshot.unwrap().conversation.id,
        format!("{RUNTIME_ID}:space-home/sess-1")
    );
    input::pending(&second);
    server.testing("release-prompt");
    assert_eq!(
        Peer::queued("second-pending", response(second).unwrap()),
        "cohub-queued:turn-3"
    );

    let state = server.testing("state");
    let first_submission = &state["turns"]["turn-2"]["meta"]["clientMessageId"];
    assert!(first_submission.is_string());
    assert_eq!(state["turns"]["turn-2"]["userText"], "first pending");
    assert_eq!(state["turns"]["turn-3"]["userText"], "second pending");
    assert_eq!(
        state["writes"],
        json!([["prompt", first_submission], ["prompt", "second-pending"]])
    );
    app.close(false).unwrap();
}

#[test]
fn c02_owner_progress_while_waiting_for_prompt() {
    let mut peer = Peer::new(&COHUB);
    let send = peer.send("direct");
    let turn = peer.prompt("direct");
    let observer = peer.begin_as("observer", Command::ReadComposerOwner);
    let progress = observer.recv_timeout(LIMIT);
    peer.signal(Signal::Accepted, &turn);
    response(send).unwrap();
    peer.done();
    progress
        .expect("C02 other view blocked waiting for Cohub prompt ACK")
        .unwrap();
}
