use super::*;

#[test]
fn managed_codex_sends_once_when_the_last_background_work_settles_during_submission() {
    use crate::config::{ExecutionBackend, Protocol, ProviderQuotaSource, RequestProfile};
    use crate::conversation::RunState;
    use velune_application_api::{ProviderDraft, ProviderModel};

    let fixture = Fixture::codex_control("managed-queue-background");
    let app = open_control_service(&fixture);
    let execute = |command| app.execute(ClientViewId("control-view".into()), command);
    let Response::SaveProvider(saved) = execute(Command::SaveProvider {
        gateway_id: "default".into(),
        provider: ProviderDraft {
            id: "synthetic".into(),
            name: "Synthetic transport".into(),
            protocol: Protocol::Responses,
            endpoint: "http://127.0.0.1:9/v1".into(),
            execution_backend: ExecutionBackend::Http,
            request_profile: RequestProfile::Native,
            codex_client_version: None,
            authentication_source: crate::ProviderAuthenticationSource::ApiKey,
            quota_source: ProviderQuotaSource::None,
            budget: None,
            quota_limits: Vec::new(),
            models: vec![ProviderModel {
                record_key: String::new(),
                provider_model_id: "synthetic-managed".into(),
                nickname: String::new(),
                icon: None,
                context_window: None,
                max_output_tokens: None,
                reasoning_levels: Some(vec!["low".into(), "high".into(), "xhigh".into()]),
                request_parameters: None,
            }],
            enabled: true,
        },
        authentication_edit: crate::AuthenticationEdit::SetApiKey {
            value: "synthetic-key".into(),
        },
        quota_authentication_edit: None,
    })
    .unwrap() else {
        panic!("save provider response");
    };
    let selection = Some(crate::ModelSelection::Managed {
        model_record_key: saved.gateways[0].providers[0].models[0].record_key.clone(),
    });
    let id = created_codex(&app, &fixture, "synthetic", selection.clone());
    let send = |text| {
        let Response::SendTurn(result) = execute(Command::SendTurn {
            submission_id: None,
            source_runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            target_runtime_id: "synthetic".into(),
            selection: selection.clone(),
            turn: control_turn(text),
        })
        .unwrap() else {
            panic!("send response");
        };
        assert_eq!(
            result.submission_receipt,
            Some(crate::SubmissionReceipt::Sending)
        );
    };
    let first_text = "start managed background";
    let next_text = "send during managed background settlement";
    send(first_text);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = control_snapshot(&app, &id);
        if snapshot.run_state == RunState::Idle && snapshot.sub_agents.len() == 2 {
            assert!(snapshot.actions.can_send);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "parent and background did not separate"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    fs::write(fixture.0.join("finish-background-during-provider-read"), []).unwrap();
    send(next_text);
    assert!(fixture.0.join("managed-background-finished").exists());

    let wire = fixture.wire();
    assert!(wire.iter().any(|record| {
        record["method"] == "thread/start" && record["params"]["modelProvider"] == "velune"
    }));
    let starts: Vec<_> = wire
        .iter()
        .filter(|record| record["method"] == "turn/start")
        .map(|record| &record["params"])
        .collect();
    assert_eq!(starts.len(), 2, "one native write per user input");
    for (start, text) in starts.iter().zip([first_text, next_text]) {
        assert_eq!(start["threadId"], "thread");
        assert_eq!(start["input"][0]["text"], text);
        assert!(start["effort"].is_null());
    }
    assert_eq!(starts[0]["model"], starts[1]["model"]);
    app.close(true).unwrap();
}

#[test]
fn codex_model_switch_keeps_live_child_and_accepts_queue_head() {
    codex_model_switch_with_live_child(false, false);
}

#[test]
fn codex_model_rejection_keeps_queue_head_unaccepted() {
    codex_model_switch_with_live_child(true, false);
}

#[test]
fn codex_unknown_turn_result_pauses_remaining_queue() {
    codex_model_switch_with_live_child(false, true);
}

fn codex_model_switch_with_live_child(reject_model: bool, fail_turn_read: bool) {
    use crate::conversation::{QueuePause, RunState};
    let fixture = Fixture::codex_control("queue-after-child-completed");
    let app = open_control_service(&fixture);
    let id = created_codex(&app, &fixture, "synthetic", native_selection());
    let execute = |command| {
        app.execute(ClientViewId("control-view".into()), command)
            .unwrap()
    };
    execute(Command::SendTurn {
        submission_id: None,
        source_runtime_id: "synthetic".into(),
        conversation_id: id.clone(),
        target_runtime_id: "synthetic".into(),
        selection: native_selection(),
        turn: control_turn("leave a child running"),
    });
    let wait_snapshot = |condition: &dyn Fn(&crate::DeliveredSnapshot) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snapshot = control_snapshot(&app, &id);
            if condition(&snapshot) {
                break;
            }
            assert!(Instant::now() < deadline, "{:?}", snapshot.follow_up);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait_snapshot(&|snapshot| {
        snapshot.run_state == RunState::Running && snapshot.follow_up.can_stop_sub_agents
    });
    let selection = Some(crate::ModelSelection::Native {
        provider_id: Some("openai".into()),
        model_id: velune_conversation::model_variant::codex_speed_model("next-model", "fast"),
    });
    let text = "queued with a different model";
    execute(Command::EditSendQueue {
        submission_id: None,
        runtime_id: "synthetic".into(),
        conversation_id: id.clone(),
        operation: crate::SendQueueOperation::Add {
            source_runtime_id: "synthetic".into(),
            target_runtime_id: "synthetic".into(),
            selection,
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                effort: Some("high".into()),
                permission_mode: Some("read-only".into()),
                ..control_turn(text)
            },
        },
    });
    if fail_turn_read {
        fs::write(fixture.0.join("fail-turn-read"), []).unwrap();
    }
    if reject_model {
        fs::write(fixture.0.join("reject-model"), []).unwrap();
    }
    fs::write(fixture.0.join("finish-parent"), []).unwrap();
    if fail_turn_read {
        wait_snapshot(&|snapshot| snapshot.follow_up.paused == Some(QueuePause::TurnStopped));
        assert_eq!(control_snapshot(&app, &id).follow_up.queue.len(), 1);
        execute(Command::EditSendQueue {
            submission_id: None,
            runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            operation: crate::SendQueueOperation::Resume,
        });
    }
    wait_snapshot(&|snapshot| {
        if reject_model {
            snapshot.follow_up.paused == Some(QueuePause::SendFailed)
        } else {
            snapshot.follow_up.queue.is_empty()
                && snapshot
                    .transcript_turns
                    .iter()
                    .any(|turn| turn.user_message_id.contains("user-next-turn"))
        }
    });
    let snapshot = control_snapshot(&app, &id);
    if reject_model {
        assert_unaccepted_queue_head(&snapshot, text);
        assert!(
            !snapshot
                .messages
                .iter()
                .any(|message| message.id.contains("user-next-turn"))
        );
    }
    assert_eq!(
        snapshot
            .sub_agents
            .iter()
            .map(|child| child.conversation_id.as_str())
            .collect::<Vec<_>>(),
        ["synthetic:child-a"]
    );
    let wire = fixture.wire();
    let turns: Vec<_> = wire
        .iter()
        .filter(|r| r["method"] == "turn/start")
        .collect();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1]["params"]["model"], "next-model");
    assert_eq!(turns[1]["params"]["effort"], "high");
    assert_eq!(turns[1]["params"]["serviceTierForTurn"], "fast");
    assert_eq!(turns[1]["params"]["sandboxPolicy"]["type"], "readOnly");
    assert_eq!(
        turns[0]["params"]["threadId"],
        turns[1]["params"]["threadId"]
    );
    let processes = fs::read_to_string(fixture.0.join("turn-processes")).unwrap();
    let pids: Vec<_> = processes.lines().collect();
    assert_eq!(pids, [pids[0], pids[0]]);
    fs::write(fixture.0.join("finish-child"), []).unwrap();
    wait_snapshot(&|snapshot| !snapshot.follow_up.can_stop_sub_agents);
    app.close(true).unwrap();
}

#[test]
fn codex_connection_loss_settles_the_queued_send_as_unknown_once() {
    use crate::{
        SendQueueOperation as Op,
        conversation::{QueuePause, RunState},
    };
    let fixture = Fixture::codex_control("send-disconnect");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    let deadline = Instant::now() + Duration::from_secs(5);
    while control_snapshot(&app, &id).run_state != RunState::Idle {
        assert!(Instant::now() < deadline, "initial turn did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
    let queue = |operation| {
        app.execute(
            ClientViewId("control-view".into()),
            Command::EditSendQueue {
                submission_id: None,
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                operation,
            },
        )
        .unwrap()
    };
    queue(Op::Add {
        source_runtime_id: "synthetic".into(),
        target_runtime_id: "synthetic".into(),
        selection: native_selection(),
        turn: control_turn("lost with the executor"),
    });
    queue(Op::Resume);
    fixture.wait("send-entered");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let snapshot = app.execute(
            ClientViewId("observer".into()),
            Command::ReadSnapshot {
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
            },
        );
        match snapshot {
            Ok(Response::ReadSnapshot(result)) => {
                let follow = result.snapshot.unwrap().follow_up;
                if follow.paused == Some(QueuePause::DeliveryUnknown) {
                    assert_eq!(follow.queue[0].text, "lost with the executor");
                    assert!(follow.queue[0].operation_id.is_some());
                    break;
                }
            }
            Err(error) => {
                assert_eq!(error.code, "invalid", "{error:?}");
                assert_eq!(error.message, "运行时事件读取失败：运行时进程已退出");
            }
            Ok(_) => panic!("expected a snapshot response"),
        }
        assert!(
            Instant::now() < deadline,
            "queue head did not settle after losing the executor"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        fixture
            .wire()
            .iter()
            .filter(|row| row["method"] == "turn/start")
            .count(),
        2
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    while app.close(true).is_err() {
        assert!(Instant::now() < deadline, "executor did not finish cleanup");
        std::thread::sleep(Duration::from_millis(5));
    }
}
