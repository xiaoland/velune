use super::*;
use std::time::Duration;

fn submit(
    workers: &ExecutionWorkers,
    target: ExecutionTarget,
    command: u64,
    operation: impl FnOnce(&mut ActiveState) -> Result<(), RuntimeError> + Send + 'static,
) -> PendingExecution {
    workers
        .submit(
            ActiveState::Empty,
            target,
            ExecutionTicket {
                command,
                session: session::SessionKey::default(),
            },
            None,
            "synthetic",
            move |state| operation(state).into(),
        )
        .unwrap_or_else(|(_, error)| panic!("synthetic admission: {error}"))
}

fn wait_completed(pending: &PendingExecution) {
    let slot = pending.completion.state.lock().unwrap();
    let (slot, timeout) = pending
        .completion
        .changed
        .wait_timeout_while(slot, Duration::from_secs(2), |slot| {
            slot.completed.is_none() && !slot.failed
        })
        .unwrap();
    assert!(!timeout.timed_out());
    assert!(slot.completed.is_some());
}

#[test]
fn reaped_work_releases_the_worker_before_the_owner_consumes_the_receipt() {
    let workers = ExecutionWorkers::start().unwrap();
    let mut pending = (0..3)
        .map(|command| {
            workers
                .submit(
                    ActiveState::Empty,
                    None::<ExecutionTarget>,
                    ExecutionTicket {
                        command,
                        session: session::SessionKey::default(),
                    },
                    None,
                    "synthetic cleanup",
                    |_| Ok(()).into(),
                )
                .unwrap_or_else(|(_, error)| panic!("synthetic admission: {error}"))
        })
        .collect::<Vec<_>>();
    for completed in &pending {
        wait_completed(completed);
    }
    for completed in &mut pending {
        assert!(completed.complete().unwrap().2.result.is_ok());
    }
}

#[cfg(unix)]
#[test]
fn recovery_worker_loss_rechecks_native_source_without_replaying_work() {
    use std::os::unix::fs::PermissionsExt;
    use velune_conversation::{ExecutionKind, InputAccess};

    let home = std::env::temp_dir().join(format!("velune-recovery-{}", crate::new_record_key()));
    fs::create_dir(&home).unwrap();
    let home = home.canonicalize().unwrap();
    let binary = home.join("claude");
    fs::write(
        &binary,
        r#"#!/usr/bin/python3
import json, sys
if "--version" in sys.argv:
    print("2.1.286 (Claude Code)")
    sys.exit(0)
for line in sys.stdin:
    record = json.loads(line)
    assert record["request"]["subtype"] == "initialize"
    print(json.dumps({"type": "control_response", "response": {
        "subtype": "success", "request_id": record["request_id"], "response": {"models": []},
    }}), flush=True)
"#,
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: home.clone(),
        resources_directory: home.clone(),
    })
    .unwrap();
    let core = &mut application.runtime;
    let runtime = RuntimeInstance {
        enabled: true,
        id: "claude".into(),
        name: "Claude".into(),
        type_id: RuntimeKind::ClaudeCode,
        gateway_id: "default".into(),
        settings: [
            ("binary".into(), binary.display().to_string()),
            ("agentDir".into(), home.display().to_string()),
        ]
        .into(),
    };
    for (child, source_changed) in [(false, false), (true, false), (false, true)] {
        core.session.send_queue = Default::default();
        core.runtime_instances = vec![runtime.clone()];
        let mut native =
            NativeSession::connect(core.native_config(&runtime, None).unwrap()).unwrap();
        let created = native.create(Some(&home), "claude").unwrap();
        let id = created.conversation.id.clone();
        if child {
            let mut summary = created.conversation.clone();
            summary.parent_conversation_id = Some("claude:parent".into());
            native.set_conversation(Retained::from_parts(summary, DataRetention::default()));
        }
        core.queue_after_work(
            crate::local::TurnRequest {
                question_id: None,
                submission_id: None,
                cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
                source_runtime_id: runtime.id.clone(),
                conversation_id: id.clone(),
                runtime_id: runtime.id.clone(),
                selection: None,
                turn: crate::ComposedTurn {
                    ignore_daily_limit: false,
                    text: "still queued".into(),
                    effort: None,
                    permission_mode: None,
                    attachments: Vec::new(),
                },
            },
            None,
        );
        let ticket = ExecutionTicket {
            command: 1,
            session: core.session.key,
        };
        let pending = core
            .execution_workers
            .submit(
                ActiveState::Native(Box::new(native)),
                ExecutionTarget::Local,
                ticket,
                None,
                "synthetic execution loss",
                |_| panic!("synthetic execution worker unwind"),
            )
            .unwrap_or_else(|(_, error)| panic!("worker admission: {error}"));
        if source_changed {
            let other = home.join("other-source");
            fs::create_dir(&other).unwrap();
            core.runtime_instances[0]
                .settings
                .insert("agentDir".into(), other.display().to_string());
        }
        wait_completed(&pending);
        core.session.install_execution(
            ActiveState::Pending(Box::new(pending)),
            execution::SessionExecution::native(runtime.clone()),
        );
        core.session.scheduled_run = Some(("interrupted-schedule".into(), false));
        core.drain_runtime().unwrap();
        let failure = core
            .execution_results
            .remove(&ticket)
            .unwrap()
            .err()
            .unwrap();
        assert_eq!(
            crate::Failure::from(failure).code,
            "runtime_operation_indeterminate"
        );
        let view = core.current_snapshot().unwrap();
        assert_eq!(view.conversation.id, id);
        assert_eq!(view.run_state, RunState::Failed);
        assert_eq!(view.actions.can_send, !child && !source_changed);
        assert_eq!(
            view.actions.input_access == InputAccess::ReadOnly,
            child || source_changed
        );
        assert!(!view.actions.can_cancel);
        assert!(view.follow_up.paused.is_some());
        assert_eq!(view.follow_up.queue[0].text, "still queued");
        assert!(
            !view
                .executions
                .records
                .iter()
                .any(|record| record.kind == ExecutionKind::UserTurn)
        );
        assert!(core.session.scheduled_run.is_none());
        core.invalidate_execution().unwrap();
        assert_eq!(
            core.current_snapshot().unwrap().actions.can_send,
            !child && !source_changed
        );
    }
    drop(application);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn completed_operations_retain_location_capacity_until_consumed() {
    let mut workers = ExecutionWorkers::start().unwrap();
    let mut first = submit(&workers, ExecutionTarget::Local, 1, |_| Ok(()));
    let second = submit(&workers, ExecutionTarget::Local, 2, |_| Ok(()));
    wait_completed(&first);
    wait_completed(&second);
    assert!(
        workers
            .submit(
                ActiveState::Empty,
                ExecutionTarget::Local,
                first.ticket,
                None,
                "rejected",
                |_| Ok(()).into(),
            )
            .is_err()
    );
    let remote = ExecutionTarget::Ssh(velune_agent_runtime::execution::SshTarget {
        binary: "/synthetic/not-executed".into(),
        destination: "synthetic".into(),
        port: None,
    });
    let third = submit(&workers, remote, 3, |_| Ok(()));
    wait_completed(&third);
    let outcome = first.complete().unwrap().2;
    assert!(outcome.result.is_ok());
    assert!(!outcome.cancellation_accepted);
    let mut fourth = workers
        .submit(
            ActiveState::Empty,
            ExecutionTarget::Local,
            ExecutionTicket {
                command: 4,
                session: session::SessionKey::default(),
            },
            None,
            "synthetic partial cancellation",
            |_| {
                OperationOutcome::after_cancellation(Err(RuntimeError::operation_indeterminate(
                    "synthetic background stop failure",
                )))
            },
        )
        .unwrap_or_else(|(_, error)| panic!("synthetic admission: {error}"));
    wait_completed(&fourth);
    let (_, _, outcome) = fourth.complete().unwrap();
    assert!(outcome.cancellation_accepted);
    assert_eq!(
        crate::Failure::from(outcome.result.err().expect("failed operation")).code,
        "runtime_operation_indeterminate"
    );
    let mut fifth = submit(&workers, ExecutionTarget::Local, 5, |_| {
        panic!("synthetic operation unwind")
    });
    wait_completed(&fifth);
    let (_, _, outcome) = fifth.complete().unwrap();
    assert!(!outcome.cancellation_accepted);
    assert_eq!(
        crate::Failure::from(outcome.result.err().expect("failed operation")).code,
        "runtime_operation_indeterminate"
    );
    let mut rejected = submit(&workers, ExecutionTarget::Local, 6, |_| {
        Err(RuntimeError::invalid("synthetic explicit rejection"))
    });
    wait_completed(&rejected);
    let (_, _, outcome) = rejected.complete().unwrap();
    assert!(!outcome.cancellation_accepted);
    assert_eq!(
        crate::Failure::from(outcome.result.err().expect("failed operation")).class(),
        crate::FailureClass::Defect
    );
    drop((first, second, third, fourth, fifth, rejected));
    workers.shutdown();
    assert!(workers.locations.lock().unwrap().is_empty());
}

#[test]
fn shutdown_waits_for_abandoned_operation_cleanup() {
    let home = std::env::temp_dir().join(format!(
        "velune-execution-cleanup-{}",
        crate::new_record_key()
    ));
    fs::create_dir(&home).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: home.clone(),
        resources_directory: home.clone(),
    })
    .unwrap();
    let workers = &application.runtime.execution_workers;
    let (started, start) = mpsc::sync_channel(1);
    let (release, released) = mpsc::sync_channel(1);
    let pending = submit(workers, ExecutionTarget::Local, 1, move |_| {
        started.send(()).unwrap();
        released.recv().unwrap();
        Ok(())
    });
    start.recv_timeout(Duration::from_secs(2)).unwrap();
    let locations = workers.locations.clone();
    application.runtime.session.active_state = ActiveState::Pending(Box::new(pending));
    let impact = application.shutdown_impact();
    let close = application.close();
    let close_stopping = application.close_stopping_work();
    assert_eq!(
        locations
            .lock()
            .unwrap()
            .get(&ExecutionTarget::Local.target_identity_key()),
        Some(&1)
    );
    let (finished, finish) = mpsc::sync_channel(1);
    let owner = std::thread::spawn(move || {
        drop(application);
        finished.send(()).unwrap();
    });
    assert!(matches!(
        finish.recv_timeout(Duration::from_millis(30)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    assert!(
        crate::repository::Repository::lock_home(&home).is_err(),
        "home must remain locked until execution cleanup returns"
    );
    release.send(()).unwrap();
    finish.recv_timeout(Duration::from_secs(2)).unwrap();
    owner.join().unwrap();
    assert_eq!(
        crate::ShutdownImpact {
            affected_work: Vec::new(),
            ..impact
        },
        crate::ShutdownImpact {
            stopping_work_count: 1,
            ..Default::default()
        }
    );
    assert!(matches!(close, Err(RuntimeError::Busy(_))));
    assert!(matches!(close_stopping, Err(RuntimeError::Busy(_))));
    assert!(locations.lock().unwrap().is_empty());
    drop(crate::repository::Repository::lock_home(&home).unwrap());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn stopping_for_an_edit_keeps_the_edit_ticket() {
    assert_eq!(
        LiveOperation::StopForEdit.command(),
        ExecutionCommandKind::Edit
    );
    assert_eq!(
        LiveOperation::StopChild.command(),
        ExecutionCommandKind::Cancel
    );
    assert!(!LiveOperation::StopForEdit.can_start_from_history());
    assert!(LiveOperation::RebuildEdit.can_start_from_history());
}

#[test]
fn only_a_handoff_can_start_a_send_without_live_execution() {
    for operation in [LiveOperation::Handoff, LiveOperation::ClaudeRelaunch] {
        assert_eq!(operation.command(), ExecutionCommandKind::Send);
    }
    assert!(LiveOperation::Handoff.can_start_from_history());
    assert!(!LiveOperation::ClaudeRelaunch.can_start_from_history());
}

#[test]
fn an_accepted_reap_does_not_require_permission_to_stop_work() {
    let root = velune_test_support::TempRoot::new("shutdown-waits-for-reap");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.join("app"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    let (finished, receipt) = mpsc::channel();
    let (release, hold) = mpsc::channel();
    core.session.native_controls.cleanup_required = true;
    assert_eq!(core.shutdown_impact().stopping_work_count, 1);
    let pending = core
        .execution_workers
        .submit(
            ActiveState::Empty,
            None::<ExecutionTarget>,
            ExecutionTicket {
                command: 0,
                session: core.session.key,
            },
            None,
            "synthetic terminal reap",
            move |_| {
                let _ = hold.recv();
                finished.send(()).unwrap();
                Ok(()).into()
            },
        )
        .unwrap_or_else(|(_, error)| panic!("{error}"));
    core.session.active_state = ActiveState::Pending(Box::new(pending));
    core.queue_after_work(
        crate::local::TurnRequest {
            question_id: None,
            submission_id: None,
            cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
            source_runtime_id: "fixture".into(),
            conversation_id: "fixture:closed".into(),
            runtime_id: "fixture".into(),
            selection: None,
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: "still queued".into(),
                effort: None,
                permission_mode: None,
                attachments: Vec::new(),
            },
        },
        None,
    );
    core.session.send_queue.pause_after_stop();
    let impact = core.shutdown_impact();
    assert_eq!(impact.stopping_work_count, 0);
    assert_eq!(impact.non_restorable_stopping_queued_message_count, 1);
    let failure = crate::Failure::from(core.close_if_idle(false, Instant::now()).unwrap_err());
    assert_eq!(failure.class(), crate::FailureClass::OutcomeUnknown);

    release.send(()).unwrap();
    app.close().unwrap();
    receipt
        .try_recv()
        .expect("close returned before the accepted reap finished");
}

#[test]
fn pending_history_rebuild_retains_the_source_snapshot() {
    let snapshot: crate::conversation::ConversationSnapshot = serde_json::from_value(serde_json::json!({
        "revision": 1,
        "conversation": {"id": "linked-conversation", "runtimeId": "claude", "title": {"source": "untitled"}},
        "contextRuntimeId": "claude",
        "runState": "idle",
        "messages": [{"id": "first", "role": "user", "completed": true, "blocks": [{"kind": "text", "text": "original"}]}],
        "transcriptItems": [], "transcriptOutline": [], "transcriptMessageIdentities": [],
        "actions": {"canSend": true, "canCancel": false, "canSwitch": true}
    })).unwrap();
    let workers = ExecutionWorkers::start().unwrap();
    let (release, gate) = std::sync::mpsc::channel();
    let mut pending = workers
        .submit(
            ActiveState::History(Box::new(
                Retained::from_parts(snapshot.clone(), DataRetention::default()).into(),
            )),
            ExecutionTarget::Local,
            ExecutionTicket {
                command: 1,
                session: session::SessionKey::default(),
            },
            None,
            "history rebuild",
            move |_| {
                gate.recv().unwrap();
                Ok(()).into()
            },
        )
        .unwrap_or_else(|(_, error)| panic!("worker admission: {error}"));
    let source = pending.view.snapshot().cloned();
    release.send(()).unwrap();
    wait_completed(&pending);
    assert!(pending.complete().unwrap().2.result.is_ok());
    assert_eq!(
        source.as_ref().map(|s| &s.conversation.id),
        Some(&snapshot.conversation.id)
    );
    assert_eq!(source.unwrap().messages, snapshot.messages);
}
