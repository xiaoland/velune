use super::*;

#[test]
fn pi_shutdown_settles_the_original_ticket_once_with_the_best_available_fact() {
    use crate::{ClientViewId, Command, ModelSelection};
    use execution_workers::ExecutionCommandKind;

    for (mode, accepted) in [("retire-held", false), ("retire-accepted", true)] {
        let (root, mut app) = pi_execution_fixture(mode);
        app.execute_command(
            Command::CreateConversation {
                runtime_id: "pi".into(),
                cwd: Some(root.display().to_string()),
                temporary: false,
                project: None,
                selection: Some(ModelSelection::Native {
                    provider_id: Some("synthetic-native".into()),
                    model_id: "shared-model-name".into(),
                }),
            },
            false,
            &ClientViewId("pi-retirement".into()),
        )
        .unwrap();
        let core = &mut app.runtime;
        let (dispatch, ticket, _) = core.dispatch_send(|core| {
            let application = core
                .execution_control_ticket(ExecutionCommandKind::Send)?
                .expect("send command");
            let native = core
                .session
                .pi()?
                .begin_submission_prompt(&pi::TurnInput {
                    text: "retire this prompt".into(),
                    effort: None,
                    permission_mode: None,
                    images: vec![],
                })
                .unwrap();
            core.session.pi_submission = Some(editing::PiSubmission {
                application,
                native,
                is_steer: false,
                archive: None,
            });
            core.mark_execution_started(application);
            Ok(())
        });
        dispatch.unwrap();
        let ticket = ticket.expect("started Pi Send");
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        while !root.join("wire").exists() || (accepted && core.turn_running()) {
            core.poll_runtime_events().unwrap();
            assert!(
                std::time::Instant::now() < deadline,
                "Pi did not reach its fixture boundary"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        core.shutdown_active().unwrap();
        let result = core.drain_execution_results().remove(&ticket);
        if accepted {
            assert!(
                matches!(result, Some(Ok(_))),
                "Pi ACK was already harvested by the adapter"
            );
        } else {
            assert!(matches!(result, Some(Err(error)) if error.delivery_unknown()));
        }
        core.drain_runtime().unwrap();
        assert!(core.drain_execution_results().remove(&ticket).is_none());
        drop(app);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn pi_create_returns_the_native_identity_for_immediate_first_send() {
    use crate::{ClientViewId, Command, ComposedTurn, ModelSelection, Response, SubmissionReceipt};
    use std::time::Instant;

    for selection in [
        ModelSelection::Native {
            provider_id: Some("synthetic-native".into()),
            model_id: "shared-model-name".into(),
        },
        ModelSelection::Managed {
            model_record_key: "synthetic".into(),
        },
    ] {
        let (root, mut app) = pi_execution_fixture("create");
        let managed = matches!(&selection, ModelSelection::Managed { .. });
        if managed {
            save(
                &mut app.runtime,
                provider("synthetic", "http://127.0.0.1:9/v1"),
                "fake",
            );
        }
        let view = ClientViewId("pi-create".into());
        let Response::CreateConversation(created) = app
            .execute_command(
                Command::CreateConversation {
                    runtime_id: "pi".into(),
                    cwd: Some(root.display().to_string()),
                    temporary: false,
                    project: None,
                    selection: Some(selection.clone()),
                },
                false,
                &view,
            )
            .unwrap()
        else {
            panic!("expected creation response");
        };
        let session_file = root.join("session.jsonl");
        let id = created.snapshot.unwrap().conversation.id;
        assert_eq!(id, format!("pi:{}", session_file.display()));
        assert!(
            !session_file.exists(),
            "the native identity precedes persistence"
        );

        let Response::SendTurn(sent) = app
            .execute_command(
                Command::SendTurn {
                    submission_id: None,
                    source_runtime_id: "pi".into(),
                    conversation_id: id.clone(),
                    target_runtime_id: "pi".into(),
                    selection: Some(selection),
                    turn: ComposedTurn {
                        ignore_daily_limit: false,
                        text: "first input".into(),
                        effort: None,
                        permission_mode: None,
                        attachments: Vec::new(),
                    },
                },
                false,
                &view,
            )
            .unwrap()
        else {
            panic!("expected send response");
        };
        assert_eq!(sent.submission_receipt, Some(SubmissionReceipt::Sending));
        assert_eq!(sent.snapshot.unwrap().conversation.id, id);

        fs::write(root.join("release"), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(4);
        while !fs::metadata(&session_file).is_ok_and(|file| file.len() > 0)
            || app.runtime.session.executing()
        {
            assert!(
                Instant::now() < deadline,
                "first input did not settle in the created session"
            );
            app.runtime.drain_runtime().unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        app.close().unwrap();
        assert_eq!(fs::read_to_string(&session_file).unwrap(), "first input\n");
        assert_eq!(
            fs::read_to_string(root.join("wire")).unwrap(),
            "first input\n"
        );
        assert_eq!(
            fs::read_to_string(root.join("launches")).unwrap(),
            format!("{}\n", session_file.display())
        );
        assert!(!root.join("effort-wire").exists());
        assert!(!root.join("new-session").exists());
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn managed_pi_terminal_settles_queue_after_cleanup() {
    use crate::conversation::QueuePause;
    use std::time::Instant;

    fn until(core: &mut CoreRuntime, stage: &str, condition: impl Fn(&CoreRuntime) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(4);
        while !condition(core) {
            assert!(
                Instant::now() < deadline,
                "synthetic Pi did not reach {stage}"
            );
            core.drain_runtime().unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    for (mode, pause) in [
        ("completed", None),
        ("failed", Some(QueuePause::TurnFailed)),
        ("stopped", Some(QueuePause::TurnStopped)),
    ] {
        let (root, mut app) = pi_execution_fixture(mode);
        let core = &mut app.runtime;
        save(core, provider("synthetic", "http://127.0.0.1:9/v1"), "fake");
        let selection = Some(crate::ModelSelection::Managed {
            model_record_key: "synthetic".into(),
        });
        let id = format!("pi:{}", root.join("session.jsonl").display());
        let mut summary = snapshot(&id).conversation;
        summary.cwd = Some(root.display().to_string());
        let mut existing = PiProjection::new(summary);
        let prior = [
            json!({"id":"older-user", "role":"user", "content":"earlier question"}),
            json!({"id":"older-reply", "role":"assistant", "content":"earlier reply",
                       "stopReason":"stop"}),
        ];
        existing.begin_turn();
        existing.apply_event(&json!({"type":"agent_start"}));
        for message in &prior {
            existing.apply_event(&json!({"type":"message_start", "message":message}));
            existing.apply_event(&json!({"type":"message_end", "message":message}));
        }
        existing.apply_event(&json!({"type":"agent_settled"}));
        assert!(existing.turn_ended());
        fs::write(
            root.join("messages.json"),
            serde_json::to_vec(&prior).unwrap(),
        )
        .unwrap();
        core.session.set_history(existing.snapshot.unwrap());
        let turn = |text: &str| crate::ComposedTurn {
            ignore_daily_limit: false,
            text: text.into(),
            effort: None,
            permission_mode: None,
            attachments: Vec::new(),
        };
        core.send_turn(crate::local::TurnRequest {
            question_id: None,
            submission_id: None,
            cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
            source_runtime_id: "pi".into(),
            conversation_id: id.clone(),
            runtime_id: "pi".into(),
            selection: selection.clone(),
            turn: turn("first"),
        })
        .unwrap();
        until(core, "running first turn", |core| {
            core.turn_running()
                && core
                    .session
                    .projected()
                    .is_some_and(|view| view.messages.iter().any(|message| message.id == "user-1"))
        });
        core.send_queue(
            &id,
            crate::SendQueueOperation::Add {
                source_runtime_id: "pi".into(),
                target_runtime_id: "pi".into(),
                selection,
                turn: turn("queued"),
            },
        )
        .unwrap();
        fs::write(root.join("hold-cleanup"), []).unwrap();
        if mode == "stopped" {
            core.cancel("pi").unwrap();
        } else {
            fs::write(root.join("release"), "").unwrap();
        }
        until(core, "cleanup worker admission", |core| {
            matches!(core.session.active_state, ActiveState::Pending(_))
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        while !root.join("cleanup-entered").exists() {
            assert!(
                Instant::now() < deadline,
                "{mode}: Pi did not observe stdin closing"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(fs::read_to_string(root.join("wire")).unwrap(), "first\n");
        assert_eq!(core.current_snapshot().unwrap().follow_up.queue.len(), 1);
        fs::write(root.join("release-cleanup"), []).unwrap();

        until(core, "idle after cleanup", |core| {
            matches!(core.session.active_state, ActiveState::History(_))
                && core.session.gateway().is_none()
        });
        let shown = core.current_snapshot().unwrap();
        assert!(
            shown
                .messages
                .iter()
                .any(|message| message.id == "older-user")
        );
        assert_eq!(shown.follow_up.paused, pause, "{mode}");
        assert_eq!(
            shown.follow_up.queue.len(),
            usize::from(pause.is_some()),
            "{mode}"
        );
        let expected = if pause.is_some() {
            "first\n"
        } else {
            "first\nqueued\n"
        };
        assert_eq!(
            fs::read_to_string(root.join("wire")).unwrap(),
            expected,
            "{mode}"
        );
        app.close().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}
