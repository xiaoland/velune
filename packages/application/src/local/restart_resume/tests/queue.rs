use super::*;
use std::os::unix::process::ExitStatusExt;

const CHILD_ROOT: &str = "VELUNE_TEST_RESTART_QUEUE_CHILD_ROOT";

impl Fixture {
    fn kill_during_startup(&self, reached: impl Fn() -> bool) {
        let (_, test_module) = module_path!().split_once("::").unwrap();
        let mut first_open = velune_process::command(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("{test_module}::restart_queue_survives_crash_during_history_check"),
            ])
            .env(CHILD_ROOT, self.0.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        let reached = loop {
            if reached() {
                break true;
            }
            if Instant::now() >= deadline || first_open.try_wait().unwrap().is_some() {
                break false;
            }
            thread::sleep(POLL_INTERVAL);
        };
        let killed = first_open.kill();
        let status = first_open.wait().unwrap();
        assert!(reached, "first startup did not reach the native gate");
        killed.unwrap();
        assert_eq!(status.signal(), Some(9));
    }
}

#[test]
fn restart_queue_survives_crash_during_history_check() {
    const QUEUED: &str = "queue B04";

    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(root);
        let _service = ApplicationService::open(Options {
            home_directory: root.join("app"),
            resources_directory: root,
        })
        .unwrap();
        // Holding stdin open keeps this process alive without running normal shutdown.
        std::io::stdin().read_line(&mut String::new()).unwrap();
        return;
    }

    for crash in [false, true] {
        let fixture = Fixture::new();
        let id = fixture.seed_codex_queue(&[QUEUED]);
        assert_eq!(fixture.turn_texts("codex"), ["original turn"]);
        fixture.write("codex-recovery-outcome", "completed");

        if crash {
            fixture.write("block-codex-read", codex_native(&id));
            fixture.kill_during_startup(|| fixture.0.exists("codex-read-entered"));
            fixture.write("codex-read-release", "");
            assert_eq!(fixture.turn_texts("codex"), ["original turn"]);
        }

        let ledger_at_reopen = fixture.ledger().exists();
        let mut reopened = fixture.app();
        tick_recovery(&mut reopened);
        let Response::ReadConversation(read) = reopened
            .execute_command(
                Command::ReadConversation {
                    runtime_id: "codex".into(),
                    conversation_id: id,
                },
                false,
                &ClientViewId("restart-crash-eval".into()),
            )
            .unwrap()
        else {
            panic!("expected ReadConversation")
        };
        let recovered = read.snapshot.unwrap();
        let history_contains = |expected: &str| {
            recovered
                .messages
                .iter()
                .filter(|message| message.role == MessageRole::User)
                .filter(|message| {
                    message.blocks.iter().any(|block| match block {
                        crate::DeliveredBlock::Text { text } => text == expected,
                        _ => false,
                    })
                })
                .count()
        };
        let queued = recovered
            .follow_up
            .queue
            .iter()
            .filter(|item| item.text == QUEUED)
            .count();
        assert_eq!(history_contains("original turn"), 1);
        let delivered = history_contains(QUEUED);
        fixture.write("codex-recovery-release", "");
        reopened.close_stopping_work().unwrap();
        assert_eq!(
            queued + delivered,
            1,
            "saved input should survive exactly once (crash: {crash}, ledger at reopen: {ledger_at_reopen}, queued: {queued}, delivered: {delivered})"
        );
    }
}

#[test]
fn restored_queue_survives_crashes_before_and_during_dispatch() {
    for in_flight in [false, true] {
        let fixture = Fixture::new();
        let id = fixture.seed_codex_queue(&["queue one", "queue two"]);
        let first = fixture.read_ledger().turns[0].queue[0].id.clone();
        fixture.write("codex-recovery-outcome", "completed");
        if in_flight {
            fixture.write("codex-recovery-release", "");
            fixture.write("block-codex-turn", "queue one");
        }
        fixture.kill_during_startup(|| {
            if in_flight {
                fixture.0.exists("codex-turn-entered")
            } else {
                fixture.turn_texts("codex") == ["original turn", ""]
            }
        });
        let before = fixture.turn_texts("codex");
        let saved = fixture.read_ledger();
        let attempt = match &saved.turns[0].queue[0].delivery {
            follow_up::QueueDelivery::Unknown { operation_id } => Some(operation_id.as_str()),
            follow_up::QueueDelivery::Ready => None,
            _ => panic!("unexpected saved delivery state"),
        };
        assert_eq!(attempt.is_some(), in_flight);
        fixture.write("codex-recovery-release", "");
        fixture.write("codex-turn-release", "");

        let mut reopened = fixture.app();
        tick_recovery(&mut reopened);
        assert!(reopened.runtime.focus_existing(&id));
        let snapshot = reopened
            .runtime
            .read_conversation("codex", &id)
            .unwrap()
            .snapshot
            .unwrap();
        let queue = &snapshot.follow_up.queue;
        assert_eq!(
            queue
                .iter()
                .map(|turn| turn.text.as_str())
                .collect::<Vec<_>>(),
            ["queue one", "queue two"]
        );
        assert_eq!(queue[0].id, first);
        assert_eq!(queue[0].operation_id.as_deref(), attempt);
        assert_eq!(
            snapshot.follow_up.paused,
            Some(if in_flight {
                crate::conversation::QueuePause::DeliveryUnknown
            } else {
                crate::conversation::QueuePause::TurnStopped
            })
        );
        assert_eq!(fixture.turn_texts("codex"), before);
        reopened.close().unwrap();
        assert_eq!(fixture.read_ledger().turns[0].queue.len(), 2);
    }
}

#[test]
fn restart_queue_consumes_only_the_accepted_head_and_preserves_fifo() {
    let fixture = Fixture::new();
    let id = fixture.seed_codex_queue(&["queue one", "queue two", "queue three"]);
    let initial = fixture.read_ledger();
    fixture.write("codex-recovery-outcome", "completed");
    fixture.write("codex-recovery-release", "");
    fixture.write("block-codex-turn", "queue two");
    let service = fixture.service();
    wait(|| fixture.0.exists("codex-turn-entered"));
    let saved = fixture.read_ledger();
    assert_eq!(saved.turns[0].queue.len(), 2);
    assert_eq!(saved.turns[0].queue[0].id, initial.turns[0].queue[1].id);
    assert_eq!(saved.turns[0].queue[1].id, initial.turns[0].queue[2].id);
    assert_eq!(
        fixture.turn_texts("codex"),
        ["original turn", "", "queue one", "queue two"]
    );
    fixture.write("codex-turn-release", "");
    wait(|| !fixture.ledger().exists());
    assert_eq!(
        fixture.turn_texts("codex"),
        ["original turn", "", "queue one", "queue two", "queue three"]
    );
    wait(|| snapshot(&service, "codex", &id).is_some_and(|s| s.run_state == RunState::Idle));
    service.close(false).unwrap();
}

#[test]
fn restart_queue_write_failure_blocks_dispatch_at_the_head() {
    let fixture = Fixture::new();
    let id = fixture.seed_codex_queue(&["queue one", "queue two"]);
    fixture.write("codex-recovery-outcome", "completed");
    let service = fixture.service();
    wait(|| fixture.turn_texts("codex") == ["original turn", ""]);
    let blocker = crate::repository::commit_failure_path(&fixture.ledger());
    fs::create_dir(&blocker).unwrap();
    fixture.write("codex-recovery-release", "");
    wait(|| {
        snapshot(&service, "codex", &id).is_some_and(|s| {
            s.follow_up.paused == Some(crate::conversation::QueuePause::SendFailed)
        })
    });
    assert_eq!(fixture.turn_texts("codex"), ["original turn", ""]);
    let saved = fixture.read_ledger();
    assert_eq!(saved.turns[0].queue.len(), 2);
    assert!(matches!(
        saved.turns[0].queue[0].delivery,
        follow_up::QueueDelivery::Ready
    ));
    fs::remove_dir(blocker).unwrap();
    run(
        &service,
        Command::EditSendQueue {
            runtime_id: "codex".into(),
            conversation_id: id.clone(),
            submission_id: None,
            operation: SendQueueOperation::Resume,
        },
    );
    wait(|| !fixture.ledger().exists());
    assert_eq!(
        fixture.turn_texts("codex"),
        ["original turn", "", "queue one", "queue two"]
    );
    wait(|| snapshot(&service, "codex", &id).is_some_and(|s| s.run_state == RunState::Idle));
    service.close(false).unwrap();
}

#[test]
fn version_one_restart_queue_is_imported_as_pending() {
    let fixture = Fixture::new();
    let id = fixture.seed_codex_queue(&["queue one"]);
    let mut old = serde_json::to_value(fixture.read_ledger()).unwrap();
    old["schemaVersion"] = json!(1);
    let turn = old["turns"][0].as_object_mut().unwrap();
    turn.remove("resumePending");
    turn["queue"][0]["delivery"] = json!({"kind": "unknown", "operationId": "legacy"});
    fs::write(fixture.ledger(), serde_json::to_vec(&old).unwrap()).unwrap();
    fixture.write("codex-recovery-outcome", "completed");
    let mut reopened = fixture.app();
    tick_recovery(&mut reopened);
    assert!(reopened.runtime.focus_existing(&id));
    let snapshot = reopened
        .runtime
        .read_conversation("codex", &id)
        .unwrap()
        .snapshot
        .unwrap();
    assert_eq!(snapshot.follow_up.queue[0].text, "queue one");
    assert_eq!(snapshot.follow_up.queue[0].operation_id, None);
    let imported = fixture.read_ledger();
    assert_eq!(imported.schema_version, SCHEMA);
    assert!(matches!(
        imported.turns[0].queue[0].delivery,
        follow_up::QueueDelivery::Ready
    ));
    fixture.write("codex-recovery-release", "");
    reopened.close_stopping_work().unwrap();
}

#[test]
fn editing_a_restored_queue_preserves_the_changes_across_close() {
    let fixture = Fixture::new();
    let id = fixture.seed_codex_queue(&["queue one", "queue two", "queue three"]);
    let mut saved = fixture.read_ledger();
    saved.created_at_unix_ms -= TTL_MS;
    fs::write(fixture.ledger(), serde_json::to_vec(&saved).unwrap()).unwrap();
    let items = &saved.turns[0].queue;
    let mut app = fixture.app();
    tick_recovery(&mut app);
    assert!(app.runtime.focus_existing(&id));
    for operation in [
        SendQueueOperation::Edit {
            id: items[2].id.clone(),
            text: "queue edited".into(),
        },
        SendQueueOperation::Move {
            id: items[2].id.clone(),
            index: 0,
            expected_revision: None,
        },
        SendQueueOperation::Remove {
            id: items[0].id.clone(),
            expected_revision: None,
        },
    ] {
        app.runtime.send_queue(&id, operation).unwrap();
    }
    app.close().unwrap();

    let mut reopened = fixture.app();
    tick_recovery(&mut reopened);
    assert!(reopened.runtime.focus_existing(&id));
    let snapshot = reopened
        .runtime
        .read_conversation("codex", &id)
        .unwrap()
        .snapshot
        .unwrap();
    let queue = snapshot.follow_up.queue;
    assert_eq!(
        queue
            .iter()
            .map(|item| item.text.as_str())
            .collect::<Vec<_>>(),
        ["queue edited", "queue two"]
    );
    assert_eq!(queue[0].id, items[2].id);
    assert_eq!(queue[0].edit_context.as_ref().unwrap().revision, 2);
    assert_eq!(fixture.turn_texts("codex"), ["original turn"]);
    reopened.close().unwrap();
}
