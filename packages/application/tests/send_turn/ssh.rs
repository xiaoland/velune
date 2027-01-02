use super::*;

#[test]
fn ssh_send_places_attachments_where_codex_reads_them() {
    let fixture = Fixture::with_execution(None, true);
    let document = fixture
        .root
        .write("controller/notes.bin", [0, 1, 7, 10, 255]);
    let image = fixture
        .root
        .write("controller/image.png", b"\x89PNG\r\n\x1a\nsynthetic");
    let before = fixture.snapshot_when(|snapshot| snapshot.actions.can_send);
    assert_eq!(before.conversation.id, CONVERSATION);

    fixture.execute(Command::SendTurn {
        submission_id: None,
        source_runtime_id: "synthetic".into(),
        target_runtime_id: "synthetic".into(),
        conversation_id: CONVERSATION.into(),
        selection: None,
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: NEW_TEXT.into(),
            effort: None,
            permission_mode: None,
            attachments: vec![document.display().to_string(), image.display().to_string()],
        },
    });
    let settled = fixture.snapshot_when(|snapshot| {
        snapshot
            .messages
            .iter()
            .any(|message| message.id == "new-user")
    });
    let message = settled
        .messages
        .iter()
        .find(|message| message.id == "new-user")
        .unwrap();
    let wire: Value =
        serde_json::from_str(&fs::read_to_string(fixture.root.join("turns.jsonl")).unwrap())
            .unwrap();
    let remote = fixture.root.join("guest-resources/agent-files");
    let image_path = std::path::Path::new(wire["params"]["input"][1]["path"].as_str().unwrap());
    assert!(image_path.starts_with(&remote));
    assert_eq!(fs::read(image_path).unwrap(), fs::read(image).unwrap());
    let (block_index, path) = message
        .blocks
        .iter()
        .enumerate()
        .find_map(|(index, block)| match block {
            DeliveredBlock::File { path, .. } => Some((index, std::path::Path::new(path))),
            _ => None,
        })
        .expect("native user record retains the delivered ordinary file");
    assert!(path.starts_with(remote));
    assert_eq!(fs::read(path).unwrap(), fs::read(document).unwrap());
    let read = Command::ReadAttachment {
        runtime_id: "synthetic".into(),
        conversation_id: CONVERSATION.into(),
        message_id: message.id.clone(),
        block_index: block_index as u32,
        message_stamp: Some(message.stamp),
        range: Some(velune_application_api::AttachmentRange {
            offset: 1,
            length: 3,
        }),
    };
    let Response::ReadAttachment(content) = fixture.execute(read.clone()) else {
        panic!("read remote attachment")
    };
    assert_eq!(content.bytes, [1, 7, 10]);
    assert_eq!(content.total_bytes, Some(5));

    let Response::ListAgentHarnesses(catalog) = fixture.execute(Command::ListAgentHarnesses) else {
        panic!("expected harnesses");
    };
    let harness = catalog
        .harnesses
        .into_iter()
        .find(|item| item.id == "synthetic")
        .unwrap();
    let AgentHarnessBindingSummary::Bound { runtime_id, .. } = harness.runtime_binding else {
        panic!("expected the SSH environment binding");
    };
    let read_runtime = Command::ReadAgentRuntime { runtime_id };
    let Response::ReadAgentRuntime(view) = fixture.execute(read_runtime.clone()) else {
        panic!("expected the bound environment");
    };
    let mut runtime = view.runtime;
    let replacement = fixture
        .root
        .executable("other-ssh", velune_test_support::BOOTSTRAP_SSH);
    let RuntimeEnvironmentSpec::Ssh { binary, .. } = &mut runtime.spec else {
        panic!("expected SSH");
    };
    *binary = replacement.display().to_string();
    fixture.execute(Command::UpsertAgentRuntime {
        runtime: runtime.clone(),
    });
    let Response::ReadAgentRuntime(updated) = fixture.execute(read_runtime) else {
        panic!("expected the updated SSH environment");
    };
    assert_eq!(updated.runtime.spec, runtime.spec);
    let Response::ReadAttachment(content) = fixture.execute(read.clone()) else {
        panic!("read the original attachment through the new launcher");
    };
    assert_eq!(content.bytes, [1, 7, 10]);

    // Characterize a different backing file system presented at the same SSH address.
    fs::write(path, [0, 9, 8, 7, 255]).unwrap();
    let replacement_is_read = matches!(
        fixture.service.execute(ClientViewId("sender".into()), read),
        Ok(Response::ReadAttachment(content)) if content.bytes == [9, 8, 7]
    );
    eprintln!("D10 same-address backing store decoy read: {replacement_is_read}");
}

#[test]
fn ssh_attachment_io_keeps_other_commands_responsive_before_send_and_read() {
    let fixture = Fixture::with_execution(None, true);
    fixture.root.executable("ssh", BLOCKING_FILE_SSH);
    fixture.root.write(
        "bootstrap-source",
        velune_test_support::REMOTE_BOOTSTRAP.as_bytes(),
    );
    let document = fixture
        .root
        .write("controller/slow.bin", [0, 2, 7, 10, 255]);
    fixture.snapshot_when(|snapshot| snapshot.actions.can_send);
    let exercise = |operation: &str, command: Command, verify_wait: &dyn Fn()| {
        let started = fixture.root.join("file-io-started");
        let gate = fixture.root.write("blocked-file-operation", operation);
        std::thread::scope(|scope| {
            let attachment = scope.spawn(|| fixture.execute(command));
            assert!(
                wait_until(Duration::from_secs(12), || started.exists()),
                "the guest did not reach {operation}"
            );
            let (owner_reply, owner_result) = std::sync::mpsc::channel();
            let service = &fixture.service;
            scope.spawn(move || {
                let _ = owner_reply.send(service.execute(
                    ClientViewId("other-view".into()),
                    Command::ReadComposerOwner,
                ));
            });
            let unrelated = owner_result.recv_timeout(Duration::from_secs(3));
            let still_waiting = !attachment.is_finished();
            let inspect = std::panic::catch_unwind(std::panic::AssertUnwindSafe(verify_wait));
            fs::remove_file(&gate).unwrap();
            fs::remove_file(&started).unwrap();
            inspect.unwrap();
            assert!(
                still_waiting,
                "the file operation finished before the guest was released"
            );
            assert!(matches!(
                unrelated.unwrap().unwrap(),
                Response::ReadComposerOwner(_)
            ));
            attachment.join().unwrap()
        })
    };

    let send = exercise(
        "write",
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: "synthetic".into(),
            target_runtime_id: "synthetic".into(),
            conversation_id: CONVERSATION.into(),
            selection: None,
            turn: ComposedTurn {
                ignore_daily_limit: false,
                text: NEW_TEXT.into(),
                effort: None,
                permission_mode: None,
                attachments: vec![document.display().to_string()],
            },
        },
        &|| assert!(!fixture.root.join("turns.jsonl").exists()),
    );
    assert!(matches!(send, Response::SendTurn(_)));

    let delivered = fixture.snapshot_when(|snapshot| {
        snapshot
            .messages
            .iter()
            .any(|message| message.id == "new-user")
    });
    let message = delivered
        .messages
        .iter()
        .find(|message| message.id == "new-user")
        .unwrap();
    let block_index = message
        .blocks
        .iter()
        .position(|block| matches!(block, DeliveredBlock::File { .. }))
        .unwrap() as u32;
    let response = exercise(
        "read_file_slice",
        Command::ReadTranscriptFile {
            runtime_id: "synthetic".into(),
            conversation_id: CONVERSATION.into(),
            message: velune_application_api::HistoryPageMessageReference {
                id: message.id.clone(),
                stamp: message.stamp,
            },
            source: velune_application_api::TranscriptFileSource::Attachment { block_index },
            range: Some(velune_application_api::AttachmentRange {
                offset: 0,
                length: 4,
            }),
        },
        &|| {},
    );
    let Response::ReadTranscriptFile(velune_application_api::TranscriptFile::Content {
        content,
        ..
    }) = response
    else {
        panic!("expected file contents")
    };
    assert_eq!(content.bytes, [0, 2, 7, 10]);
}

#[test]
fn ssh_files_commit_one_send_queue_entry_and_edited_fork() {
    let fixture = Fixture::with_execution(None, true);
    fixture.root.write("persist-turns", "");
    fixture.root.executable("ssh", BLOCKING_FILE_SSH);
    fixture.root.write(
        "bootstrap-source",
        velune_test_support::REMOTE_BOOTSTRAP.as_bytes(),
    );
    let image = fixture
        .root
        .write("controller/queued.png", b"\x89PNG\r\n\x1a\nsynthetic");
    let turn = |text: &str| ComposedTurn {
        ignore_daily_limit: false,
        text: text.into(),
        attachments: vec![image.display().to_string()],
        effort: Some("high".into()),
        permission_mode: None,
    };
    let settings = || fs::read(fixture.root.join("app/turn-requests.json")).unwrap_or_default();
    let requests = || {
        let bytes = settings();
        if bytes.is_empty() {
            return 0;
        }
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        value["conversations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|conversation| conversation["turns"].as_array().unwrap().len())
            .sum::<usize>()
    };
    let wire = || {
        fs::read_to_string(fixture.root.join("turns.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let block_guest = || fixture.root.write("blocked-file-operation", "write");
    let guest_entered = || {
        assert!(wait_until(Duration::from_secs(12), || fixture
            .root
            .join("file-io-started")
            .exists()));
    };
    let release_guest = |gate| {
        fs::remove_file(gate).unwrap();
        fs::remove_file(fixture.root.join("file-io-started")).unwrap();
    };
    let before = fixture.snapshot_when(|snapshot| snapshot.actions.can_send);
    let original_editable = before
        .follow_up
        .editable
        .first()
        .expect("original user message is editable");

    let initial = settings();
    let gate = block_guest();
    std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            fixture.execute(Command::SendTurn {
                submission_id: Some("direct".into()),
                source_runtime_id: "synthetic".into(),
                conversation_id: CONVERSATION.into(),
                target_runtime_id: "synthetic".into(),
                selection: None,
                turn: turn("hold echo for queue"),
            })
        });
        guest_entered();
        let before_send = (wire().len(), settings());
        release_guest(gate);
        assert_eq!(before_send, (0, initial));
        assert!(matches!(sender.join().unwrap(), Response::SendTurn(_)));
    });
    assert_eq!(wire().len(), 1);
    fixture.snapshot_when(|snapshot| snapshot.run_state == RunState::Running);
    let Response::EditSendQueue(added) = fixture.execute(Command::EditSendQueue {
        submission_id: Some("queued".into()),
        runtime_id: "synthetic".into(),
        conversation_id: CONVERSATION.into(),
        operation: SendQueueOperation::Add {
            source_runtime_id: "synthetic".into(),
            target_runtime_id: "synthetic".into(),
            selection: None,
            turn: turn("queued with image"),
        },
    }) else {
        panic!("queue response")
    };
    let Some(SubmissionReceipt::Queued { queue_id }) = added.submission_receipt else {
        panic!("expected one queue receipt")
    };
    let queue = added.snapshot.unwrap().follow_up.queue;
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].id, queue_id);
    let gate = block_guest();
    fixture.root.write("release-first-turn", "");
    guest_entered();
    let during = fixture.snapshot_when(|snapshot| snapshot.run_state == RunState::Idle);
    let before_queue_send = (wire().len(), requests());
    release_guest(gate);
    assert_eq!(before_queue_send, (1, 1));
    assert_eq!(during.follow_up.queue.len(), 1);
    assert_eq!(during.follow_up.queue[0].id, queue_id);
    assert!(
        during.follow_up.queue[0].operation_id.is_none(),
        "no send ticket during staging"
    );
    assert!(wait_until(Duration::from_secs(12), || wire().len() >= 2));
    let settled = fixture.snapshot_when(|snapshot| {
        snapshot.run_state == RunState::Idle && snapshot.follow_up.queue.is_empty()
    });
    assert_eq!(requests(), 2);

    let editable = settled
        .follow_up
        .editable
        .iter()
        .find(|item| item.message_id == original_editable.message_id)
        .unwrap();
    let gate = block_guest();
    let before_edit = settings();
    let edited = std::thread::scope(|scope| {
        let editor = scope.spawn(|| {
            fixture.execute(Command::EditMessage {
                submission_id: None,
                runtime_id: "synthetic".into(),
                conversation_id: CONVERSATION.into(),
                message_id: editable.message_id.clone(),
                placement: EditPlacement::Fork,
                target_runtime_id: None,
                expected_revision: editable.revision.clone(),
                selection: None,
                turn: turn("edited with image"),
            })
        });
        guest_entered();
        let pre_edit = (
            wire().len(),
            settings(),
            fixture.root.join("created-threads").exists(),
        );
        release_guest(gate);
        assert_eq!(pre_edit, (2, before_edit, false));
        editor.join().unwrap()
    });
    let Response::EditMessage(edited) = edited else {
        panic!("edit response")
    };
    assert_ne!(edited.snapshot.unwrap().conversation.id, CONVERSATION);
    assert!(wait_until(Duration::from_secs(12), || requests() >= 3));
    assert_eq!(requests(), 3);
    assert_eq!(fixture.root.read("created-threads").lines().count(), 1);
    let starts = wire();
    assert_eq!(starts.len(), 3);
    for (request, text) in starts.iter().zip([
        "hold echo for queue",
        "queued with image",
        "edited with image",
    ]) {
        assert_eq!(request["params"]["input"][0]["text"], text);
        let path = std::path::Path::new(request["params"]["input"][1]["path"].as_str().unwrap());
        assert!(path.starts_with(fixture.root.join("guest-resources/agent-files")));
        assert_eq!(fs::read(path).unwrap(), fs::read(&image).unwrap());
    }
}
