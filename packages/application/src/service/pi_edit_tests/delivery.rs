use super::*;

#[test]
fn pi_prompt_terminal_response_without_echo_keeps_acceptance_and_cleanup_separate() {
    for mode in ["prompt-success-eof", "prompt-unmatched-eof", "prompt-eof"] {
        let fixture = Fixture::new(mode, false);
        let cleanup = crate::cleanup_fixture::CleanupFixture::default();
        let _trace = cleanup.observe();
        let service = fixture.open();
        let (entered, release) = cleanup.hold();
        let reply = start_edit(&service, &fixture, "replacement".into());
        let outcome = reply.recv_timeout(Duration::from_secs(5)).unwrap();
        if mode == "prompt-success-eof" {
            match outcome {
                Ok(Response::EditMessage(result)) => assert_eq!(
                    result.submission_receipt,
                    Some(crate::SubmissionReceipt::Sending)
                ),
                Err(error) => {
                    assert_eq!(error.code, "message_delivery_accepted", "{}", error.message)
                }
                _ => panic!("wrong edit terminal response"),
            }
        } else {
            let error = outcome.err().expect("EOF must not invent input acceptance");
            assert_ne!(error.code, "message_delivery_accepted");
        }
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        later(
            &service,
            "reader",
            Command::ReadRuntimeHomeDirectory {
                runtime_id: "pi".into(),
            },
        )
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap();
        assert!(
            service
                .execute(
                    ClientViewId("configuration".into()),
                    Command::DeleteRuntime { id: "pi".into() }
                )
                .is_err(),
            "cleanup released actual runtime lease before worker completion"
        );
        assert_eq!(
            fixture
                .requests("edit")
                .iter()
                .filter(|r| r["message"] == "replacement")
                .count(),
            1
        );
        release.send(()).unwrap();
        let end = Instant::now() + Duration::from_secs(4);
        loop {
            if service
                .execute(
                    ClientViewId("configuration".into()),
                    Command::DeleteRuntime { id: "pi".into() },
                )
                .is_ok()
            {
                break;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        close_after_cleanup(&service);
    }
}

#[test]
fn pi_prompt_outcome_controls_queue_continuation() {
    use crate::conversation::QueuePause;
    for (mode, paused) in [("queue-stop", false), ("queue-length", true)] {
        let fixture = Fixture::new(mode, false);
        let service = fixture.open();
        let id = fixture.id("edit");
        let _ = snapshot(&service, id.clone());
        let queue = |text: &str| {
            service
                .execute(
                    ClientViewId("edit".into()),
                    Command::EditSendQueue {
                        submission_id: None,
                        runtime_id: "pi".into(),
                        conversation_id: id.clone(),
                        operation: crate::SendQueueOperation::Add {
                            source_runtime_id: "pi".into(),
                            target_runtime_id: "pi".into(),
                            selection: None,
                            turn: crate::ComposedTurn {
                                ignore_daily_limit: false,
                                text: text.into(),
                                effort: None,
                                permission_mode: None,
                                attachments: vec![],
                            },
                        },
                    },
                )
                .unwrap();
        };
        queue("first");
        fixture.wait("entered-first");
        queue("next");
        fs::write(fixture.0.join("release"), []).unwrap();
        if paused {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let follow = snapshot(&service, id.clone()).follow_up;
                assert!(!fixture.0.join("entered-next").exists());
                if follow.paused == Some(QueuePause::TurnFailed) {
                    assert_eq!(follow.queue[0].text, "next");
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "Pi output limit must pause the queue as a failed turn, got {:?}",
                    follow.paused
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        } else {
            fixture.wait("entered-next");
            assert_eq!(snapshot(&service, id.clone()).follow_up.paused, None);
        }
        close_after_cleanup(&service);
    }
}

#[test]
fn pi_live_model_switch_preserves_background_work_and_send_acceptance() {
    use crate::{SendQueueOperation, conversation::QueuePause};

    for mode in [
        "live-model",
        "live-model-reject",
        "live-model-unconfirmed",
        "live-model-timeout",
    ] {
        let fixture = Fixture::new(mode, false);
        let service = fixture.open();
        let id = fixture.id("edit");
        let _ = snapshot(&service, id.clone());
        let selection = |model_id: &str| {
            Some(crate::ModelSelection::Native {
                provider_id: Some("synthetic".into()),
                model_id: model_id.into(),
            })
        };
        let turn = |text: &str, effort: Option<&str>| crate::ComposedTurn {
            ignore_daily_limit: false,
            text: text.into(),
            effort: effort.map(str::to_owned),
            permission_mode: None,
            attachments: vec![],
        };
        let send = |model, text| {
            service.execute(
                ClientViewId("edit".into()),
                Command::SendTurn {
                    submission_id: None,
                    source_runtime_id: "pi".into(),
                    conversation_id: id.clone(),
                    target_runtime_id: "pi".into(),
                    selection: selection(model),
                    turn: turn(text, None),
                },
            )
        };
        send("alpha", "hold parent for tasks").unwrap();
        let pid = fs::read_to_string(fixture.0.join("edit-pid")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let view = snapshot(&service, id.clone());
            if view.actions.can_send && view.follow_up.can_stop_sub_agents {
                break;
            }
            assert!(Instant::now() < deadline, "{}: {:?}", mode, view.run_state);
            std::thread::sleep(Duration::from_millis(5));
        }
        if mode == "live-model" {
            use velune_application_api::{
                ComposerTargetRequest, EffortSource, TurnChoice, resolve_next_turn,
            };
            let selected = selection("alpha");
            let Response::ReadComposerTargetBasis(basis) = service
                .execute(
                    ClientViewId("edit".into()),
                    Command::ReadComposerTargetBasis {
                        request: ComposerTargetRequest {
                            runtime_id: "pi".into(),
                            conversation_id: Some(id.clone()),
                        },
                        choices: None,
                    },
                )
                .unwrap()
            else {
                panic!("composer basis")
            };
            let mut input = basis.input;
            input.kept = Some(TurnChoice {
                model: selected.clone(),
                effort: Some("high".into()),
                ..Default::default()
            });
            let preview = resolve_next_turn(input);
            let evidence = preview.effort_observation.as_ref().unwrap();
            assert_eq!(evidence.source, EffortSource::ActiveSession);
            assert_eq!(evidence.conversation_id.as_deref(), Some(id.as_str()));
            assert!(!preview.can_start);
            let rejection = service.execute(
                ClientViewId("edit".into()),
                Command::SendTurn {
                    submission_id: None,
                    source_runtime_id: "pi".into(),
                    target_runtime_id: "pi".into(),
                    conversation_id: id.clone(),
                    selection: selected,
                    turn: turn("must not send", Some("high")),
                },
            );
            assert!(rejection.is_err());
        }
        let next = "next Pi input";
        service
            .execute(
                ClientViewId("edit".into()),
                Command::EditSendQueue {
                    submission_id: Some("queue-native-model-change".into()),
                    runtime_id: "pi".into(),
                    conversation_id: id.clone(),
                    operation: SendQueueOperation::Add {
                        source_runtime_id: "pi".into(),
                        target_runtime_id: "pi".into(),
                        selection: selection("beta"),
                        turn: turn(next, Some("low")),
                    },
                },
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(9);
        let follow = loop {
            let view = snapshot(&service, id.clone());
            let follow = view.follow_up;
            if follow.queue.is_empty() || follow.paused.is_some() {
                assert!(follow.can_stop_sub_agents, "{mode}: background work lost");
                break follow;
            }
            assert!(
                Instant::now() < deadline,
                "{mode}: queue waiting {:?}",
                follow.waiting
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        if matches!(mode, "live-model-reject" | "live-model-unconfirmed") {
            let error = send("beta", "direct input must not be written")
                .err()
                .expect("direct input should be rejected");
            assert!(
                error.message.contains("set_model")
                    || error.message.contains("synthetic model rejection"),
                "{mode}: {}",
                error.message
            );
        }
        assert_eq!(fs::read_to_string(fixture.0.join("edit-pid")).unwrap(), pid);
        let wire = fixture.requests("edit");
        let next_model = wire
            .iter()
            .position(|request| request["modelId"] == "beta")
            .unwrap();
        if mode == "live-model" {
            assert!(follow.queue.is_empty());
            // Pi acknowledges the prompt before recording the model used to deliver it.
            fixture.wait("next-model-written");
            let next_prompt = wire
                .iter()
                .position(|request| request["message"] == next)
                .unwrap();
            assert!(
                wire[next_model + 1..next_prompt]
                    .iter()
                    .any(|request| request["type"] == "set_thinking_level")
            );
            assert_eq!(
                fs::read_to_string(fixture.0.join("next-model")).unwrap(),
                "synthetic/beta"
            );
        } else {
            assert_eq!(follow.paused, Some(QueuePause::SendFailed));
            assert_eq!(follow.queue[0].text, next);
            assert!(follow.queue[0].operation_id.is_some());
            assert_eq!(
                wire.iter()
                    .filter(|request| request["modelId"] == "beta")
                    .count(),
                if mode == "live-model-timeout" { 1 } else { 2 }
            );
            assert!(wire.iter().all(|request| request["message"] != next
                && request["message"] != "direct input must not be written"));
        }
        // Pi asks for its tasks again between turns, and they are not live until it answers.
        let deadline = Instant::now() + Duration::from_secs(9);
        loop {
            let Response::ReadBackgroundTasks(work) = service
                .execute(
                    ClientViewId("edit".into()),
                    Command::ReadBackgroundTasks {
                        runtime_id: "pi".into(),
                        conversation_id: id.clone(),
                        manual: false,
                    },
                )
                .unwrap()
            else {
                panic!("expected live Pi background tasks");
            };
            if work.live
                && work.tasks.iter().any(|task| {
                    task.id == "one"
                        && task.status == crate::conversation::BackgroundTaskStatus::Running
                })
            {
                break;
            }
            assert!(Instant::now() < deadline, "{mode}: {work:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
        close_after_cleanup(&service);
    }
}

#[test]
fn pi_composed_send_waits_for_exact_prompt_receipt_and_rejects_before_delivery() {
    use std::sync::mpsc::TryRecvError;

    for (mode, rejected) in [("composed-send", false), ("composed-reject", true)] {
        let fixture = Fixture::new(mode, false);
        let service = fixture.open();
        let id = fixture.id("edit");
        let _ = snapshot(&service, id.clone());
        let reply = later(
            &service,
            "edit",
            Command::SendTurn {
                submission_id: Some("pi-composed-acceptance-test".into()),
                source_runtime_id: "pi".into(),
                conversation_id: id.clone(),
                target_runtime_id: "pi".into(),
                selection: None,
                turn: crate::ComposedTurn {
                    ignore_daily_limit: false,
                    text: "ordinary composed prompt".into(),
                    effort: None,
                    permission_mode: None,
                    attachments: Vec::new(),
                },
            },
        );
        fixture.wait("entered-composed-send");
        assert!(
            matches!(reply.try_recv(), Err(TryRecvError::Empty)),
            "SendTurn replied after local enqueue, before Pi's exact prompt response"
        );

        fs::write(fixture.0.join("release-composed-send"), []).unwrap();
        let outcome = reply.recv_timeout(Duration::from_secs(5)).unwrap();
        if rejected {
            let Err(error) = outcome else {
                panic!("explicit Pi rejection must fail the submission");
            };
            assert_ne!(error.code, "message_delivery_accepted");
            let failed = snapshot(&service, id);
            assert_eq!(failed.run_state, RunState::Failed);
            assert!(
                failed.actions.can_send,
                "rejected input must release Pi's send gate"
            );
        } else {
            let Response::SendTurn(result) = outcome.unwrap() else {
                panic!("expected composed SendTurn response");
            };
            assert_eq!(
                result.submission_receipt,
                Some(crate::SubmissionReceipt::Sending)
            );
            assert!(
                result.submitted_message_id.is_none(),
                "no native echo was fabricated"
            );
        }
        close_after_cleanup(&service);
    }
}

#[test]
fn pi_delete_retains_mutation_facts_across_cancel_and_source_switch() {
    for action in ["cancel", "source"] {
        let fixture = Fixture::new("delete-hold", false);
        let service = fixture.open();
        let view = snapshot(&service, fixture.id("edit"));
        let choice = view
            .follow_up
            .editable
            .iter()
            .find(|item| item.message_id.contains("edited-user"))
            .unwrap();
        let reply = later(
            &service,
            "delete",
            Command::DeleteUserMessage {
                runtime_id: "pi".into(),
                conversation_id: fixture.id("edit"),
                message_id: choice.message_id.clone(),
                truncate: false,
                expected_revision: choice.revision.clone().unwrap(),
            },
        );
        fixture.wait("delete-mutated");
        assert_eq!(
            fs::read_to_string(fixture.0.join("delete-count")).unwrap(),
            "delete\n"
        );
        let mut new_id = None;
        if action == "cancel" {
            later(
                &service,
                "cancel",
                Command::Cancel {
                    runtime_id: "pi".into(),
                    conversation_id: fixture.id("edit"),
                },
            )
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        } else {
            let changed = fixture.0.join("new-source");
            fs::create_dir(&changed).unwrap();
            fs::write(
                changed.join("other.jsonl"),
                pi_fixture_header(&changed, "other"),
            )
            .unwrap();
            fs::write(changed.join("other-history.json"),serde_json::json!({"cwd":changed,"messages":[{"id":"pi:new:sentinel:0","role":"user","content":"new source sentinel"}]}).to_string()).unwrap();
            later(
                &service,
                "configuration",
                Command::UpsertRuntime {
                    runtime: crate::config::RuntimeInstance {
                        enabled: true,
                        id: "pi".into(),
                        name: "Synthetic Pi".into(),
                        type_id: crate::conversation::RuntimeKind::Pi,
                        gateway_id: "default".into(),
                        settings: BTreeMap::from([
                            (
                                "binary".into(),
                                fixture.0.join("pi").to_string_lossy().into_owned(),
                            ),
                            (
                                "nodeBinary".into(),
                                fixture.0.join("node").to_string_lossy().into_owned(),
                            ),
                            ("agentDir".into(), changed.to_string_lossy().into_owned()),
                            ("sessionDir".into(), changed.to_string_lossy().into_owned()),
                        ]),
                    },
                },
            )
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
            let id = format!("pi:{}", changed.join("other.jsonl").display());
            assert!(
                snapshot(&service, id.clone())
                    .message_ids
                    .iter()
                    .any(|id| id == "pi:new:sentinel:0")
            );
            new_id = Some(id);
        }
        assert!(
            matches!(reply.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "in-flight mutation lost its final outcome channel"
        );
        fs::write(fixture.0.join("release-delete"), []).unwrap();
        let error = reply
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .err()
            .expect("completed-with-refresh-error required");
        assert_eq!(error.code, "runtime_operation_completed");
        assert!(
            error.message.contains("消息删除已执行"),
            "{}",
            error.message
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("delete-count")).unwrap(),
            "delete\n"
        );
        let history: serde_json::Value =
            serde_json::from_slice(&fs::read(fixture.0.join("edit-history.json")).unwrap())
                .unwrap();
        assert!(
            history["messages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m["id"] != choice.message_id)
        );
        assert!(fixture.requests("edit").iter().all(|r| {
            r["type"] != "set_model"
                && r["message"].as_str().is_none_or(|text| {
                    text.starts_with("/velune-projection-sync ")
                        || text.starts_with("/velune-background-work ")
                })
        }));
        if let Some(id) = new_id {
            assert!(
                snapshot(&service, id)
                    .message_ids
                    .iter()
                    .any(|id| id == "pi:new:sentinel:0"),
                "old delete history overwrote the new source"
            );
        }
        close_after_cleanup(&service);
    }
}
