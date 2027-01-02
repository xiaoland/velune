use super::*;

#[test]
fn first_conversation_read_survives_connection_intent_change() {
    run(async {
        let phone = Phone::new("synthetic-phone").await;
        let host = full_device("synthetic-host", 100).await;
        pair_services(&phone.service, &host.service).await;
        let controller = phone.service.controller(&host.id).unwrap();
        assert!(matches!(
            controller.connection_info(),
            Err(RemoteError::Unavailable)
        ));

        let first = controller.connect();
        tokio::pin!(first);
        tokio::select! {
            biased;
            result = &mut first => panic!("first dial completed without waiting: {result:?}"),
            _ = std::future::ready(()) => {}
        }
        controller.network_changed();
        let (first, second) = tokio::join!(first, controller.connect());
        first.unwrap();
        second.unwrap();

        let reply = controller
            .request(view(), execution(), read())
            .await
            .unwrap();
        assert!(matches!(reply.response, Response::ReadConversation(_)));
        assert_eq!(controller.status().unwrap().connection_epoch, 1);
        assert!(host.service.read_state().unwrap().control_ingress);
        host.handler
            .assert_operator(&phone.id, &[CommandKind::ReadConversation]);

        phone.service.set_device_enabled(&host.id, false).unwrap();
        assert!(matches!(
            controller.connection_info(),
            Err(RemoteError::Closed)
        ));
        phone.service.close().await.unwrap();
        host.service.close().await.unwrap();
    });
}

#[test]
fn concurrent_change_waits_reuse_the_connection_across_a_reconnect() {
    run(async {
        let phone = Phone::new("wait-client").await;
        let host = full_device("wait-host", 100).await;
        pair_services(&phone.service, &host.service).await;
        let controller = phone.service.controller(&host.id).unwrap();
        let mut previous = None;
        for _ in 0..2 {
            let (first, second) = tokio::join!(controller.connect(), controller.connect());
            first.unwrap();
            second.unwrap();
            let client = controller.client().unwrap();
            let id = client.connection_status().connection_id;
            let epoch = controller.connection_info().unwrap().epoch;
            if let Some((last_epoch, last_id, was_direct)) = previous {
                assert!(epoch > last_epoch);
                if was_direct && !client.is_routed() {
                    assert_ne!(id, last_id);
                }
            }
            let wait = || {
                controller.request(
                    view(),
                    execution(),
                    Command::AwaitChanges {
                        list: Some(9),
                        composer: Some(5),
                        conversations: Vec::new(),
                        topics: Vec::new(),
                        wait_ms: 2_500,
                    },
                )
            };
            let (a, b) = tokio::join!(wait(), wait());
            for result in [a, b] {
                assert!(matches!(
                    result.unwrap().response,
                    Response::AwaitChanges(_)
                ));
            }
            assert_eq!(controller.connection_status().unwrap().connection_id, id);
            assert_eq!(controller.connection_info().unwrap().epoch, epoch);
            previous = Some((epoch, id, !client.is_routed()));
            client.close();
            assert!(controller.client().is_err());
        }
        host.handler
            .assert_operator(&phone.id, &[CommandKind::AwaitChanges; 4]);
        phone.service.close().await.unwrap();
        host.service.close().await.unwrap();
    });
}

#[test]
fn observation_finishes_on_the_submit_stream() {
    run(async {
        use crate::protocol::MAX_SUBMIT_WAIT_MS;
        let chain = Chain::new(&["observe-client", "observe-relay", "observe-host"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let source = &chain.devices[0];
        let relay = &chain.devices[1];
        for host in &chain.devices[1..] {
            let client = source
                .service
                .connect_client(&host.id, ClientSession::new().unwrap())
                .await
                .unwrap();
            let observe = Command::ReadConversation {
                runtime_id: RUNTIME.into(),
                conversation_id: CONVERSATION.into(),
            };
            let id = client.next_request_id().unwrap();
            let before = relay.forwards();
            assert!(matches!(
                client.rpc(Request::Submit {
                    id: id.clone(),
                    view: view(),
                    execution: execution(),
                    command: Box::new(observe.clone()),
                    trace_context: None,
                    retained: None,
                    completion_wait_ms: Some(MAX_SUBMIT_WAIT_MS),
                }).await.unwrap(),
                Reply::Status(RequestStatus::Completed(Ok(reply)))
                    if matches!(reply.response, Response::ReadConversation(_))
            ));
            if host.id != relay.id {
                assert_eq!(relay.forwards() - before, 1);
            }
            assert!(matches!(
                client.query(id).await.unwrap(),
                RequestStatus::Completed(Ok(_))
            ));
            let before = relay.forwards();
            client
                .call(view(), execution(), observe.clone())
                .await
                .unwrap();
            if host.id != relay.id {
                assert_eq!(relay.forwards() - before, 1);
            }
        }
        chain.close().await;
    });
}

#[test]
fn quick_effect_completes_in_one_forward_without_losing_recovery() {
    run(async {
        let chain = Chain::new(&["sender", "relay", "owner"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let controller = chain.connect_last().await;
        let (sender, relay, host) = (&chain.devices[0], &chain.devices[1], &chain.devices[2]);
        let before = relay.forwards();
        let reply = controller
            .request(view(), execution(), send("quick effect"))
            .await
            .unwrap();
        assert!(matches!(reply.response, Response::SendTurn(_)));
        assert_eq!(relay.forwards() - before, 1, "快速写入不应再发查询");
        assert_eq!(host.handler.sends.load(Ordering::SeqCst), 1);
        assert!(sender.store.snapshot().unwrap().pending.is_empty());
        chain.close().await;
    });
}

#[test]
fn queue_revisions_round_trip_over_direct_and_routed_links() {
    run(async {
        let chain = Chain::new(&["queue-client", "queue-relay", "queue-host"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let [source, relay, host] = &chain.devices[..] else {
            unreachable!()
        };
        for (target, routed) in [(relay, false), (host, true)] {
            let connect = |session| async move {
                if routed {
                    source.service.connect_client(&target.id, session).await
                } else {
                    source
                        .service
                        .connect_direct_client(&target.id, session)
                        .await
                }
            };
            let client = connect(ClientSession::new().unwrap()).await.unwrap();
            exercise_queue(&client, target).await;
        }
        chain.close().await;
    });
}

async fn exercise_queue(client: &RemoteClient, target: &Device) {
    for operation in [
        SendQueueOperation::Remove {
            id: "queued-item".into(),
            expected_revision: Some(2),
        },
        SendQueueOperation::Move {
            id: "queued-item".into(),
            index: 0,
            expected_revision: Some(2),
        },
        SendQueueOperation::Steer {
            id: "queued-item".into(),
            expected_revision: Some(2),
        },
    ] {
        let expected = serde_json::to_value(&operation).unwrap();
        let reply = client
            .call(
                view(),
                execution(),
                Command::EditSendQueue {
                    submission_id: None,
                    runtime_id: RUNTIME.into(),
                    conversation_id: CONVERSATION.into(),
                    operation,
                },
            )
            .await
            .unwrap();
        assert!(matches!(reply.response, Response::EditSendQueue(_)));
        let mut calls = target.handler.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let invocation = calls.pop().unwrap();
        assert_eq!(invocation.queue_operation, Some(expected));
    }
}

pub(super) async fn exercise_history_operations(
    client: &crate::client::RemoteClient,
    source: &Device,
    relay: &Device,
    host: &Device,
    routed: bool,
) {
    let commands = [
        Command::ReadConversationHistoryPage {
            runtime_id: RUNTIME.into(),
            conversation_id: CONVERSATION.into(),
            before: None,
            retain: false,
        },
        Command::ReadConversationHistoryPayloads {
            runtime_id: RUNTIME.into(),
            conversation_id: CONVERSATION.into(),
            messages: Vec::new(),
        },
        Command::InspectCloudflareDeployEnvironment,
    ];
    let mut responses = Vec::new();
    for command in &commands {
        let before = relay.forwards();
        let reply = client
            .call(view(), execution(), command.clone())
            .await
            .unwrap();
        responses.push(reply.response);
        if routed {
            assert!(relay.forwards() > before);
        }
    }
    assert!(matches!(responses.as_slice(), [
        Response::ReadConversationHistoryPage(None),
        Response::ReadMessagePayloads(messages),
        Response::CloudflareDeployEnvironment(_),
    ] if messages.is_empty()));
    host.handler
        .assert_operator(&source.id, &commands.each_ref().map(Command::kind));
    host.handler.calls.lock().unwrap().clear();
    exercise_change_feed(client, host).await;
}

pub(super) async fn exercise_change_feed(client: &crate::client::RemoteClient, host: &Device) {
    use velune_application_api::{ConversationWatch, SnapshotUpdate, TranscriptCursor};

    let watch = |sequence| ConversationWatch {
        observation_cursor: 0,
        runtime_id: "runtime".into(),
        conversation_id: "conversation".into(),
        since: TranscriptCursor {
            generation: 1,
            sequence,
        },
    };
    let lagging = watch(3);
    let result = client
        .call(
            view(),
            execution(),
            Command::AwaitChanges {
                list: Some(9),
                composer: Some(5),
                conversations: vec![watch(5), lagging.clone()],
                topics: Vec::new(),
                wait_ms: 10,
            },
        )
        .await
        .unwrap();
    let Response::AwaitChanges(ChangeNotice {
        list: 10,
        conversations,
        ..
    }) = result.response
    else {
        panic!("expected change notice");
    };
    let [change] = conversations.as_slice() else {
        panic!("expected an update for one cursor");
    };
    assert_eq!(change.runtime_id, lagging.runtime_id);
    assert_eq!(change.conversation_id, lagging.conversation_id);
    assert_eq!(change.since, lagging.since);
    assert!(matches!(change.update, SnapshotUpdate::Absent));
    let calls = std::mem::take(&mut *host.handler.calls.lock().unwrap());
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].kind, CommandKind::AwaitChanges);
}

#[test]
fn reads_writes_and_replays_round_trip_over_direct_and_routed_links() {
    run(async {
        let chain = Chain::new(&["compat-client", "compat-relay", "compat-host"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let source = &chain.devices[0];
        let relay = &chain.devices[1];
        for host in &chain.devices[1..] {
            let via = if host.id == relay.id {
                Vec::new()
            } else {
                vec![relay.id.clone()]
            };
            let client = source
                .service
                .connect_client(&host.id, ClientSession::new().unwrap())
                .await
                .unwrap();
            assert_eq!(client.via_device_ids(), via);
            exercise_application_requests(&client, relay, host, &source.id).await;
        }
        source.handler.assert_idle();
        chain.close().await;
    });
}

pub(super) async fn wait_for_reply(
    client: &crate::client::RemoteClient,
    id: &RequestId,
    mut status: RequestStatus,
) -> RequestStatus {
    tokio::time::timeout(WAIT, async {
        while matches!(status, RequestStatus::Running) {
            tokio::time::sleep(Duration::from_millis(20)).await;
            status = client.query(id.clone()).await.unwrap();
        }
        status
    })
    .await
    .expect("等待请求完成")
}

async fn exercise_application_requests(
    client: &crate::client::RemoteClient,
    relay: &Device,
    host: &Device,
    operator: &str,
) {
    let routed = host.id != relay.id;
    let relayed_before = relay.forwards();
    assert!(matches!(
        client
            .call(view(), execution(), read())
            .await
            .unwrap()
            .response,
        Response::ReadConversation(_)
    ));
    if routed {
        assert!(relay.forwards() > relayed_before, "读取须经过实际中转");
    }

    let sent_before = host.handler.sends.load(Ordering::SeqCst);
    let turn = client
        .call(view(), execution(), send("synthetic mesh session"))
        .await
        .unwrap();
    assert!(matches!(turn.response, Response::SendTurn(_)));
    assert_eq!(host.handler.sends.load(Ordering::SeqCst), sent_before + 1);

    let runtime = RuntimeInstance {
        enabled: true,
        id: RUNTIME.into(),
        name: "Synthetic SSH runtime".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: "default".into(),
        settings: Default::default(),
    };
    let ssh = |port| RuntimeExecution {
        transport: RuntimeTransport::Ssh {
            binary: if cfg!(windows) {
                r"C:\OpenSSH\ssh.exe"
            } else {
                "/usr/bin/ssh"
            }
            .into(),
            destination: "synthetic@mesh.invalid".into(),
            port: Some(port),
        },
        home: RuntimeHome::Existing {
            path: "/home/synthetic".into(),
        },
        remote_resources_directory: Some("/opt/velune/resources".into()),
    };
    let id = client.next_request_id().unwrap();
    let submit = |port| {
        client.submit(
            id.clone(),
            view(),
            execution(),
            Command::UpsertRuntimeWithExecution {
                runtime: runtime.clone(),
                execution: ssh(port),
            },
        )
    };
    let relayed_before = relay.forwards();
    let status = submit(2222).await.unwrap();
    if routed {
        assert!(relay.forwards() > relayed_before, "写入须经过实际中转");
    }
    let status = wait_for_reply(client, &id, status).await;
    let RequestStatus::Completed(Ok(reply)) = &status else {
        panic!("写入应返回已完成结果");
    };
    assert_eq!(reply.revision, Revision(host.handler.revision));
    let Response::UpsertRuntimeWithExecution(update) = &reply.response else {
        panic!("SSH 写入应返回 RuntimeUpdate");
    };
    assert!(update.execution_invalidated);
    assert_eq!(update.runtime_instances[0].id, RUNTIME);
    assert_eq!(update.runtime_instances[0].execution().unwrap(), ssh(2222));
    assert_eq!(update.runtime_instances.len(), 2);
    let relayed_before = relay.forwards();
    let query = client.query(id.clone()).await.unwrap();
    if routed {
        assert!(relay.forwards() > relayed_before, "查询须经过实际中转");
    }
    let expected = serde_json::to_value(status).unwrap();
    assert_eq!(serde_json::to_value(query).unwrap(), expected);
    assert_eq!(
        serde_json::to_value(submit(2222).await.unwrap()).unwrap(),
        expected
    );
    assert!(matches!(
        submit(2223).await,
        Err(RemoteError::RequestIdConflict)
    ));

    let mut calls = host.handler.calls.lock().unwrap();
    let calls = std::mem::take(&mut *calls);
    assert_eq!(calls.len(), 3, "重放不应再次调用 owner");
    assert_eq!(calls[0].kind, CommandKind::ReadConversation);
    assert_eq!(calls[1].kind, CommandKind::SendTurn);
    assert_eq!(calls[2].kind, CommandKind::UpsertRuntimeWithExecution);
    for call in calls {
        assert_eq!(call.operator, operator);
        assert_eq!(call.view, view());
        assert_eq!(
            call.execution.expected_revision,
            execution().expected_revision
        );
    }
}

pub(super) async fn exercise_requests(
    controller: &Controller,
    target: &Device,
    relays: &[&Arc<RemoteAccessService>],
    via: &[String],
) {
    for (command, kind) in [
        (read(), CommandKind::ReadConversation),
        (send("synthetic-message"), CommandKind::SendTurn),
        (approve(), CommandKind::ReplyRuntimeInteraction),
    ] {
        let before: Vec<_> = relays.iter().map(|relay| forwarded(relay)).collect();
        let reply = controller
            .request(view(), execution(), command)
            .await
            .unwrap_or_else(|error| panic!("目标业务调用失败：{error:?}"));
        assert_eq!(reply.revision, Revision(target.handler.revision));
        match (kind, reply.response) {
            (CommandKind::ReadConversation, Response::ReadConversation(_)) => {}
            (CommandKind::SendTurn, Response::SendTurn(snapshot)) => {
                assert_eq!(
                    snapshot.submitted_message_id,
                    Some(format!(
                        "synthetic-owner-{}-message-1",
                        target.handler.revision
                    ))
                );
            }
            (CommandKind::ReplyRuntimeInteraction, Response::ReplyRuntimeInteraction(_)) => {}
            _ => panic!("业务响应必须由最终目标按原命令返回"),
        }
        assert_via(controller, via);
        for (relay, previous) in relays.iter().zip(before) {
            assert!(
                forwarded(relay) > previous,
                "本次业务调用未进入中转 {} 的真实字节通道",
                relay.descriptor().unwrap().endpoint_id
            );
        }
    }
}

pub(super) fn business_kinds() -> [CommandKind; 3] {
    [
        CommandKind::ReadConversation,
        CommandKind::SendTurn,
        CommandKind::ReplyRuntimeInteraction,
    ]
}
