use super::*;
use crate::service::{history_workers::HistoryWorkers, runtime_catalog::CatalogWorker};
use velune_test_support::TempRoot;

#[test]
fn watch_failure_does_not_abort_other_changes() {
    failure_with_other_change("history_source_validation");
}

#[test]
fn watch_failure_outside_history_validation_is_delivered() {
    failure_with_other_change("synthetic_read");
}

fn failure_with_other_change(phase: &str) {
    let root = TempRoot::new("watch-failure");
    let application = Application::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let (send, jobs) = mpsc::channel();
    let mut owner = Owner::new(
        application,
        send,
        Default::default(),
        HistoryWorkers::start().unwrap(),
        CatalogWorker::start().unwrap(),
    );
    let origin = || WaitOrigin {
        view: ClientView::Primary(ClientViewId("watch-failure".into())),
        context: None,
        dispatch: tracing::dispatcher::get_default(Clone::clone),
        span: tracing::Span::none(),
    };
    let watches = ["x", "y"].map(|id| ConversationWatch {
        observation_cursor: 0,
        runtime_id: "synthetic".into(),
        conversation_id: id.into(),
        since: TranscriptCursor {
            generation: 1,
            sequence: 1,
        },
    });
    let (reply, receive) = mpsc::channel();
    owner.park_changes(
        origin(),
        Command::AwaitChanges {
            list: Some(0),
            composer: Some(u64::MAX),
            conversations: watches.to_vec(),
            topics: vec![DataCursor {
                topic: velune_application_api::DataTopic::SessionInfo,
                cursor: 0,
            }],
            wait_ms: 2500,
        },
        reply.into(),
    );
    let mut failure =
        Failure::new(FailureClass::Unavailable, "synthetic history timeout").with_code("timeout");
    failure.phase = phase.into();
    let updated = serde_json::from_value(serde_json::json!({
        "cursor": {"generation": 1, "sequence": 2}, "base": null,
        "messageIds": ["new"], "messages": [{"id":"new", "stamp":1, "completed":true, "role":"user", "blocks":[{"kind":"text","text":"new message"}]}],
        "conversation": {"id":"y","runtimeId":"synthetic","title":{"source":"untitled"}},
        "contextRuntimeId":"synthetic", "runState":"idle",
        "transcriptTurns":[], "usage": velune_application_api::ConversationUsage::default(),
        "transcriptItems":[], "transcriptOutline":[], "transcriptMessageIdentities":[],
        "messageIdentityConfirmations":[], "pendingInteractions":[],
        "actions":{"canSend":true,"canCancel":false,"canSwitch":false},
        "followUp":{"queue":[],"canSteer":false,"canResume":false,"canCompact":false,"editable":[]},
        "subAgents":[], "collaborators":[]
    })).expect("valid delivered snapshot");
    let responses = [
        Err(failure),
        Ok(ApplicationReply {
            revision: owner.revision,
            response: Response::ReadSnapshotUpdate(SnapshotUpdate::Changed { snapshot: updated }),
            host_clock_unix_ms: None,
        }),
    ];
    // Deliver deterministic worker replies to the real parked wait. This avoids
    // depending on an external Cage instance or on a wall-clock network timeout.
    for (watch, response) in watches.iter().zip(responses) {
        let (reply, receiver) = mpsc::channel();
        reply.send(response).unwrap();
        let key = cold_read_key(&owner.change_waits[0].origin, watch, watch.since);
        owner.watch_feed.checking.insert(
            key,
            ColdCheck {
                source: SourceVersion {
                    revision: owner.revision,
                    file_event: 0,
                },
                receiver,
            },
        );
    }
    owner.advance_change_waits();
    let result = receive
        .try_recv()
        .unwrap()
        .expect("a conversation failure must not fail the wait");
    let Response::AwaitChanges(notice) = result.response else {
        panic!("expected change notice");
    };
    assert_eq!(
        notice.conversations.len(),
        2,
        "failure and independent change must both arrive"
    );
    assert_eq!(notice.conversations[0].conversation_id, "x");
    let status = notice.conversations[0]
        .observation
        .as_ref()
        .expect("failure status");
    assert_eq!(status.failure.as_ref().unwrap().code, "timeout");
    assert_ne!(status.cursor, 0);
    assert_eq!(notice.conversations[1].conversation_id, "y");
    let SnapshotUpdate::Changed { snapshot } = &notice.conversations[1].update else {
        panic!("Y must deliver its updated transcript");
    };
    assert_eq!(snapshot.message_ids, ["new"]);
    assert_ne!(notice.list, 0);
    assert_ne!(notice.composer, u64::MAX);
    assert!(!notice.topics.is_empty());
    let mut acknowledged = watches[0].clone();
    acknowledged.observation_cursor = status.cursor;
    let started = Instant::now();
    for _ in 0..4 {
        let (reply, receive) = mpsc::channel();
        owner.park_changes(
            origin(),
            Command::AwaitChanges {
                list: Some(notice.list),
                composer: Some(notice.composer),
                conversations: vec![acknowledged.clone()],
                topics: notice.topics.clone(),
                wait_ms: 2500,
            },
            reply.into(),
        );
        owner.advance_change_waits();
        assert!(
            receive.try_recv().is_err(),
            "idle acknowledged failure must stay parked"
        );
        assert!(
            owner.watch_feed.checking.is_empty(),
            "failed read must back off"
        );
        owner.change_waits[0].deadline = Instant::now();
        owner.advance_change_waits();
        let Response::AwaitChanges(idle) = receive.try_recv().unwrap().unwrap().response else {
            panic!("expected idle notice");
        };
        assert!(idle.conversations.is_empty());
        assert!(idle.topics.is_empty());
        assert_eq!(idle.composer, notice.composer);
        assert_eq!(idle.list, notice.list);
    }
    let reads = jobs.try_iter().filter(|job| matches!(job, Job::Execute(request) if matches!(request.command.as_ref(), Command::ReadSnapshotUpdate { .. }))).count();
    assert_eq!(reads, 0, "no foreground cold read during backoff");
    eprintln!(
        "four idle cycles, eight Changes passes: {:?}; extra cold reads: {reads}",
        started.elapsed()
    );
}
