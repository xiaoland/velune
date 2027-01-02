use super::*;

fn message(text: &str) -> Command {
    let Command::SendCurrentTurn {
        source_runtime_id,
        conversation_id,
        turn,
    } = send(text)
    else {
        unreachable!()
    };
    Command::SendTurn {
        target_runtime_id: source_runtime_id.clone(),
        source_runtime_id,
        conversation_id,
        turn,
        selection: None,
        submission_id: None,
    }
}

#[test]
fn outbox_survives_restart_cancels_before_dispatch_and_runs_after_connecting() {
    run(async {
        let directory = tempfile::tempdir().unwrap();
        let sender = persistent_full_device(directory.path(), "offline", 100).await;
        let host = full_device("receiver", 200).await;
        pair_devices(&sender, &host).await;
        let enqueue = |text| {
            sender
                .service
                .enqueue_operation(&host.id, "first".into(), message(text))
                .unwrap()
        };
        let cancel = enqueue("cancel me");
        let id = enqueue("keep me");
        assert_eq!(sender.service.outbox_text(&id).unwrap(), "keep me");
        assert_eq!(sender.service.read_state().unwrap().outbox.len(), 2);
        let public = serde_json::to_string(&sender.service.read_state().unwrap()).unwrap();
        assert!(!public.contains("keep me"));
        sender.service.remove_outbox_item(&cancel).unwrap();
        assert!(
            sender
                .service
                .enqueue_operation(&host.id, "".into(), approve())
                .is_err()
        );
        assert_eq!(host.handler.sends.load(Ordering::SeqCst), 0);
        sender.service.close().await.unwrap();
        drop(sender);
        let sender = persistent_full_device(directory.path(), "offline", 100).await;
        let backlog = sender.service.read_state().unwrap().outbox;
        assert_eq!(backlog.len(), 1);
        assert_eq!(backlog[0].id, id);
        assert_eq!(backlog[0].attempts, 0);
        sender
            .service
            .set_controller_activity(&host.id, true, true)
            .unwrap();
        eventually("恢复后自动投递", || {
            sender.service.read_state().unwrap().outbox.is_empty()
        })
        .await;
        assert_eq!(host.handler.sends.load(Ordering::SeqCst), 1);
        sender.service.close().await.unwrap();
        host.service.close().await.unwrap();
    });
}

#[test]
fn outbox_never_replays_an_uncertain_business_result_or_cancels_a_live_send() {
    run(async {
        let sender = full_device("offline", 100).await;
        let host = full_device("receiver", 200).await;
        pair_devices(&sender, &host).await;
        let submit = |text| {
            sender
                .service
                .enqueue_operation(&host.id, "".into(), message(text))
                .unwrap()
        };
        let id = submit(HELD_MESSAGE);
        let unknown = submit(UNKNOWN_MESSAGE);
        sender
            .service
            .controller(&host.id)
            .unwrap()
            .connect()
            .await
            .unwrap();
        eventually("首条正在执行", || {
            host.handler.sends.load(Ordering::SeqCst) == 1
        })
        .await;
        let stop = sender
            .service
            .enqueue_operation(
                &host.id,
                "target".into(),
                Command::CancelObservedTurn {
                    runtime_id: RUNTIME.into(),
                    conversation_id: CONVERSATION.into(),
                    turn_id: "observed".into(),
                },
            )
            .unwrap();
        eventually("停止操作不排在未完成的消息后面", || {
            sender
                .service
                .read_state()
                .unwrap()
                .outbox
                .iter()
                .all(|e| e.id != stop)
        })
        .await;
        assert!(sender.service.remove_outbox_item(&id).is_err());
        assert_eq!(sender.service.read_state().unwrap().outbox[1].attempts, 0);
        host.handler.finish_held_send.add_permits(1);
        eventually("明确区分结果未知", || {
            sender
                .service
                .read_state()
                .unwrap()
                .outbox
                .iter()
                .any(|e| e.id == unknown && e.phase == OutboxPhase::Uncertain)
        })
        .await;
        let backlog = sender.service.read_state().unwrap().outbox;
        assert_eq!(backlog.len(), 1);
        assert_eq!(backlog[0].attempts, 1);
        assert_eq!(host.handler.sends.load(Ordering::SeqCst), 2);
        sender.service.remove_outbox_item(&unknown).unwrap();
        sender.service.close().await.unwrap();
        host.service.close().await.unwrap();
    });
}

#[test]
fn outbox_recovers_a_lost_reply_without_running_the_turn_twice() {
    run(async {
        let sender = full_device("sender", 100).await;
        let host = full_device("receiver", 200).await;
        pair_devices(&sender, &host).await;
        let controller = sender.service.controller(&host.id).unwrap();
        controller.connect().await.unwrap();
        sender
            .service
            .enqueue_operation(&host.id, "".into(), message(HELD_MESSAGE))
            .unwrap();
        eventually("已由执行端接收", || {
            host.handler.sends.load(Ordering::SeqCst) == 1
        })
        .await;
        controller.disconnect().unwrap();
        eventually("丢失回执后等待核对", || {
            sender
                .service
                .read_state()
                .unwrap()
                .outbox
                .first()
                .is_some_and(|e| {
                    e.phase == OutboxPhase::Retrying && e.attempts == 1 && !e.can_cancel
                })
        })
        .await;
        host.handler.finish_held_send.add_permits(1);
        eventually("执行端在断线期间完成", || {
            host.handler.completed_sends.load(Ordering::SeqCst) == 1
        })
        .await;
        controller.set_enabled(true).unwrap();
        eventually("恢复同一请求的结果", || {
            sender.service.read_state().unwrap().outbox.is_empty()
        })
        .await;
        assert_eq!(host.handler.sends.load(Ordering::SeqCst), 1);
        sender.service.close().await.unwrap();
        host.service.close().await.unwrap();
    });
}

#[test]
fn outbox_never_replays_an_action_after_trust_is_revoked() {
    run(async {
        let sender = full_device("sender", 100).await;
        let host = full_device("receiver", 200).await;
        pair_devices(&sender, &host).await;
        let id = sender
            .service
            .enqueue_operation(&host.id, "".into(), message("unsent"))
            .unwrap();
        sender.service.revoke_control(&host.id).unwrap();
        assert!(
            sender
                .service
                .enqueue_operation(&host.id, "".into(), message("later"))
                .is_err()
        );
        let backlog = sender.service.read_state().unwrap().outbox;
        assert_eq!(backlog[0].phase, OutboxPhase::Rejected);
        assert_eq!(sender.service.outbox_text(&id).unwrap(), "unsent");
        sender.service.forget_device(&host.id).unwrap();
        assert!(sender.service.read_state().unwrap().outbox.is_empty());
        sender.service.close().await.unwrap();
        host.service.close().await.unwrap();
    });
}

#[test]
fn outbox_delivers_another_conversations_queue_add_over_a_relay_while_a_send_waits() {
    run(async {
        let chain = Chain::new(&["outbox-controller", "outbox-relay", "outbox-host"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let [sender, relay, host] = &chain.devices[..] else {
            unreachable!()
        };
        let waiting = sender
            .service
            .enqueue_operation(&host.id, "first".into(), message(HELD_MESSAGE))
            .unwrap();
        chain.connect_last().await;
        eventually("第一条消息已到达，等待回执", || {
            host.handler.sends.load(Ordering::SeqCst) == 1
        })
        .await;
        let before = relay.forwards();
        let Command::SendTurn { turn, .. } = message("next queue item") else {
            unreachable!()
        };
        let operation = SendQueueOperation::Add {
            source_runtime_id: RUNTIME.into(),
            target_runtime_id: RUNTIME.into(),
            selection: None,
            turn,
        };
        let expected = serde_json::to_value(&operation).unwrap();
        sender
            .service
            .enqueue_operation(
                &host.id,
                "second".into(),
                Command::EditSendQueue {
                    submission_id: None,
                    runtime_id: RUNTIME.into(),
                    conversation_id: "second".into(),
                    operation,
                },
            )
            .unwrap();
        eventually("另一会话的追加操作通过中继完成", || {
            let backlog = sender.service.read_state().unwrap().outbox;
            backlog.len() == 1 && backlog[0].id == waiting
        })
        .await;
        assert!(relay.forwards() > before);
        assert_eq!(
            host.handler
                .calls
                .lock()
                .unwrap()
                .iter()
                .filter(|call| call.queue_operation.as_ref() == Some(&expected))
                .count(),
            1
        );
        host.handler.finish_held_send.add_permits(1);
        eventually("第一条消息收到回执", || {
            sender.service.read_state().unwrap().outbox.is_empty()
        })
        .await;
        chain.close().await;
    });
}
