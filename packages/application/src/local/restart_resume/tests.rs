use super::*;
use crate::{
    Application, ApplicationService, ClientViewId, Command, ComposedTurn, ModelSelection, Options,
    Response, SendQueueOperation,
};
use std::{os::unix::fs::PermissionsExt, process::Stdio, thread};
use velune_test_support::TempRoot;

mod queue;

struct Fixture(TempRoot);

impl Fixture {
    fn new() -> Self {
        let root = TempRoot::new("restart-resume");
        for binary in ["codex", "claude", "pi", "pi_rpc.mjs", "pi_sessions.mjs"] {
            fs::write(root.join(binary), include_str!("fixture.py")).unwrap();
            fs::set_permissions(root.join(binary), fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(
            root.join("node"),
            r#"#!/usr/bin/env python3
import json, os, pathlib, sys
if '--input-type=module' in sys.argv:
    print(json.dumps({'binary':str(pathlib.Path(__file__).with_name('pi'))}))
elif sys.argv[1:] == ['--version']:
    print('24.1.0')
else:
    os.execv(sys.executable,[sys.executable]+sys.argv[1:])
"#,
        )
        .unwrap();
        fs::set_permissions(root.join("node"), fs::Permissions::from_mode(0o700)).unwrap();
        root.dir("home");
        Self(root)
    }

    fn options(&self) -> Options {
        Options {
            home_directory: self.0.join("app"),
            resources_directory: self.0.to_path_buf(),
        }
    }

    fn ledger(&self) -> PathBuf {
        self.options().home_directory.join(FILE)
    }

    fn service(&self) -> ApplicationService {
        ApplicationService::open(self.options()).unwrap()
    }

    fn app(&self) -> Application {
        Application::open(self.options()).unwrap()
    }

    fn install(&self, service: &ApplicationService, runtime: &str) {
        let agent = self.0.dir(format!("{runtime}-agent"));
        let mut settings = BTreeMap::from([
            (
                "binary".into(),
                self.0.join(runtime).to_string_lossy().into_owned(),
            ),
            ("agentDir".into(), agent.to_string_lossy().into_owned()),
            (
                "nodeBinary".into(),
                self.0.join("node").to_string_lossy().into_owned(),
            ),
        ]);
        if runtime == "pi" {
            settings.insert("sessionDir".into(), self.0.to_string_lossy().into_owned());
        }
        run(
            service,
            Command::UpsertRuntimeWithExecution {
                runtime: RuntimeInstance {
                    enabled: true,
                    id: runtime.into(),
                    type_id: match runtime {
                        "codex" => RuntimeKind::Codex166,
                        "claude" => RuntimeKind::ClaudeCode,
                        "pi" => RuntimeKind::Pi,
                        _ => unreachable!(),
                    },
                    gateway_id: "default".into(),
                    name: runtime.into(),
                    settings,
                },
                execution: crate::RuntimeExecution {
                    home: crate::RuntimeHome::Existing {
                        path: self.0.join("home").to_string_lossy().into_owned(),
                    },
                    ..Default::default()
                },
            },
        );
    }

    fn create_and_send(&self, service: &ApplicationService, runtime: &str) -> String {
        let selection = selection(runtime);
        let Response::CreateConversation(created) = run(
            service,
            Command::CreateConversation {
                runtime_id: runtime.into(),
                cwd: Some(self.0.to_string_lossy().into_owned()),
                temporary: false,
                project: None,
                selection: selection.clone(),
            },
        ) else {
            panic!("conversation creation response")
        };
        let id = created.snapshot.unwrap().conversation.id;
        let mut turn = compose("original turn");
        if runtime == "codex" {
            turn.effort = Some("high".into());
            turn.permission_mode = Some("workspace".into());
        }
        run(
            service,
            Command::SendTurn {
                submission_id: None,
                conversation_id: id.clone(),
                source_runtime_id: runtime.into(),
                target_runtime_id: runtime.into(),
                selection,
                turn,
            },
        );
        wait(|| {
            snapshot(service, runtime, &id).is_some_and(|snapshot| {
                snapshot.run_state == RunState::Running
                    && snapshot.transcript_turns.iter().any(|turn| turn.is_running)
            })
        });
        id
    }

    fn seed_codex(&self) -> String {
        self.seed_codex_queue(&[])
    }

    fn seed_codex_queue(&self, messages: &[&str]) -> String {
        let service = self.service();
        self.install(&service, "codex");
        let id = self.create_and_send(&service, "codex");
        wait(|| {
            service
                .shutdown_impact()
                .unwrap()
                .resumable_stopping_work_count
                == 1
        });
        for text in messages {
            queue(&service, "codex", &id, compose(text));
        }
        service.close_stopping_work_for_restart().unwrap();
        let ledger = self.read_ledger();
        assert_eq!(ledger.turns.len(), 1);
        assert_eq!(ledger.turns[0].queue.len(), messages.len());
        id
    }

    fn write(&self, name: &str, value: &str) {
        fs::write(self.0.join(name), value).unwrap();
    }

    fn read_ledger(&self) -> Ledger {
        serde_json::from_slice(&fs::read(self.ledger()).unwrap()).unwrap()
    }

    fn wire(&self, runtime: &str) -> Vec<Value> {
        fs::read_to_string(self.0.join(format!("{runtime}-wire")))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn turn_texts(&self, runtime: &str) -> Vec<String> {
        self.wire(runtime)
            .iter()
            .filter(|frame| frame["kind"] == "turn")
            .map(|frame| frame["text"].as_str().unwrap().to_owned())
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for marker in [
            "codex-read-release",
            "codex-recovery-release",
            "codex-turn-release",
        ] {
            let _ = fs::write(self.0.join(marker), []);
        }
    }
}

#[track_caller]
fn wait(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "synthetic restart condition timed out"
        );
        thread::sleep(POLL_INTERVAL);
    }
}

fn run(service: &ApplicationService, command: Command) -> Response {
    let kind = command.kind();
    service
        .execute(ClientViewId("restart-fixture".into()), command)
        .unwrap_or_else(|error| panic!("{kind:?}: {error}"))
}

fn snapshot(
    service: &ApplicationService,
    runtime: &str,
    id: &str,
) -> Option<crate::DeliveredSnapshot> {
    let Response::ReadSnapshot(result) = run(
        service,
        Command::ReadSnapshot {
            runtime_id: runtime.into(),
            conversation_id: id.into(),
        },
    ) else {
        panic!("expected ReadSnapshot")
    };
    result.snapshot
}

fn compose(text: &str) -> ComposedTurn {
    ComposedTurn {
        ignore_daily_limit: false,
        text: text.into(),
        attachments: Vec::new(),
        effort: None,
        permission_mode: None,
    }
}

fn selection(runtime: &str) -> Option<ModelSelection> {
    (runtime == "codex").then(|| ModelSelection::Native {
        provider_id: Some("openai".into()),
        model_id: "fixture-model".into(),
    })
}

fn queue(service: &ApplicationService, runtime: &str, id: &str, turn: ComposedTurn) {
    run(
        service,
        Command::EditSendQueue {
            runtime_id: runtime.into(),
            conversation_id: id.into(),
            submission_id: None,
            operation: SendQueueOperation::Add {
                source_runtime_id: runtime.into(),
                target_runtime_id: runtime.into(),
                selection: selection(runtime),
                turn,
            },
        },
    );
}

fn tick_recovery(app: &mut Application) {
    wait(|| {
        app.runtime.advance().unwrap();
        app.runtime.restart_recovery.checks_finished()
    });
}

fn codex_native(id: &str) -> &str {
    id.strip_prefix("codex:").unwrap()
}

#[test]
fn restart_service_reaps_current_and_parked_before_saving_the_ledger() {
    let fixture = Fixture::new();
    let cleanup = crate::cleanup_fixture::CleanupFixture::default();
    let _trace = cleanup.observe();
    let service = fixture.service();
    for runtime in ["codex", "claude", "pi"] {
        fixture.install(&service, runtime);
    }
    let codex = fixture.create_and_send(&service, "codex");
    let claude = fixture.create_and_send(&service, "claude");
    fixture.create_and_send(&service, "pi");
    for text in ["queue one", "queue two"] {
        queue(&service, "codex", &codex, compose(text));
    }
    queue(&service, "claude", &claude, compose("queue first"));
    fixture.write("attachment.txt", "fixture attachment");
    let mut attached = compose("queue attachment");
    attached.attachments.push(
        fixture
            .0
            .join("attachment.txt")
            .to_string_lossy()
            .into_owned(),
    );
    queue(&service, "claude", &claude, attached);
    let impact = service.shutdown_impact().unwrap();
    assert_eq!(impact.stopping_work_count, 3);
    assert_eq!(impact.resumable_stopping_work_count, 3);
    assert_eq!(impact.non_restorable_stopping_queued_message_count, 2);
    let pi_pid: i32 = fs::read_to_string(fixture.0.join("pi-pid"))
        .unwrap()
        .parse()
        .unwrap();

    let (entered, release) = cleanup.hold();
    let (reply, closed) = std::sync::mpsc::channel();
    thread::spawn(move || {
        reply
            .send(service.close_stopping_work_for_restart())
            .unwrap()
    });
    entered
        .recv_timeout(Duration::from_secs(8))
        .expect("restart cleanup worker did not reach its gate");
    assert!(matches!(
        closed.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    assert!(!fixture.ledger().exists());
    assert!(crate::repository::Repository::lock_home(&fixture.options().home_directory).is_err());
    release.send(()).unwrap();
    closed
        .recv_timeout(Duration::from_secs(8))
        .unwrap()
        .unwrap();
    assert!(
        !velune_process::command("kill")
            .args(["-0", &pi_pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        fs::metadata(fixture.ledger()).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let ledger = fixture.read_ledger();
    assert_eq!(ledger.turns.len(), 3);
    let codex_saved = ledger
        .turns
        .iter()
        .find(|turn| turn.runtime_id == "codex")
        .unwrap();
    assert_eq!(codex_saved.effort.as_deref(), Some("high"));
    assert_eq!(codex_saved.permission_mode.as_deref(), Some("workspace"));
    assert_eq!(codex_saved.selection, selection("codex"));
    assert_eq!(codex_saved.queue.len(), 2);
    assert_eq!(
        ledger
            .turns
            .iter()
            .find(|turn| turn.runtime_id == "claude")
            .unwrap()
            .queue
            .len(),
        0
    );
    for runtime in ["codex", "claude", "pi"] {
        assert!(
            fixture
                .wire(runtime)
                .iter()
                .any(|frame| frame["kind"] == "interrupt")
        );
    }
}

#[test]
fn natural_completion_and_late_native_approval_exclude_only_their_own_turns() {
    let fixture = Fixture::new();
    let service = fixture.service();
    fixture.install(&service, "codex");
    let natural = fixture.create_and_send(&service, "codex");
    let late = fixture.create_and_send(&service, "codex");
    let interrupted = fixture.create_and_send(&service, "codex");
    fixture.write(&format!("cancel-{}", codex_native(&natural)), "natural");
    fixture.write(&format!("cancel-{}", codex_native(&late)), "approval");
    service.close_stopping_work_for_restart().unwrap();
    let ledger = fixture.read_ledger();
    assert_eq!(ledger.turns.len(), 1);
    assert_eq!(ledger.turns[0].native_conversation_id, interrupted);
}

#[test]
fn expiry_bounds_and_timestamp_overflow() {
    let now = 1_000_000;
    assert!(within_ttl(now - 899_999, now));
    assert!(!within_ttl(now - 900_000, now));
    assert!(!within_ttl(now + 1, now));
    assert!(!within_ttl(i64::MIN, i64::MAX));
}

#[test]
fn expired_and_future_ledgers_are_consumed_before_any_submission() {
    let fixture = Fixture::new();
    fixture.seed_codex();
    let mut ledger = fixture.read_ledger();
    for created in [
        organization::unix_ms_now() - TTL_MS,
        organization::unix_ms_now() + TTL_MS,
    ] {
        ledger.created_at_unix_ms = created;
        fs::write(fixture.ledger(), serde_json::to_vec(&ledger).unwrap()).unwrap();
        let mut app = fixture.app();
        tick_recovery(&mut app);
        assert!(!fixture.ledger().exists());
        assert_eq!(fixture.turn_texts("codex"), ["original turn"]);
        app.close().unwrap();
    }
}

#[test]
fn ordinary_close_clears_only_recognized_ledgers() {
    let fixture = Fixture::new();
    for stop in [false, true] {
        for (bytes, recognized) in [
            (
                br#"{"schemaVersion":1,"createdAtUnixMs":0,"turns":[]}"#.as_slice(),
                true,
            ),
            (
                br#"{"schemaVersion":3,"createdAtUnixMs":0,"turns":[]}"#.as_slice(),
                false,
            ),
            (br#"{"schemaVersion":1,"turns":[false]}"#.as_slice(), false),
            (b"broken ledger".as_slice(), false),
        ] {
            let mut app = fixture.app();
            fs::write(fixture.ledger(), bytes).unwrap();
            if stop {
                app.close_stopping_work()
            } else {
                app.close()
            }
            .unwrap();
            if recognized {
                assert!(!fixture.ledger().exists());
            } else {
                assert_eq!(fs::read(fixture.ledger()).unwrap(), bytes);
            }
        }
    }
}

#[test]
fn codex_rechecks_the_digest_after_acquiring_the_writer() {
    let fixture = Fixture::new();
    let id = fixture.seed_codex();
    fixture.write("mutate-after-writer", codex_native(&id));
    let mut app = fixture.app();
    tick_recovery(&mut app);
    let wire = fixture.wire("codex");
    assert!(
        wire.iter()
            .any(|frame| frame["kind"] == "writer" && frame["id"] == codex_native(&id))
    );
    assert_eq!(fixture.turn_texts("codex"), ["original turn"]);
    assert!(!fixture.ledger().exists());
    app.close().unwrap();
}

#[test]
fn same_length_history_edit_and_external_writer_skip_independently() {
    let fixture = Fixture::new();
    let service = fixture.service();
    fixture.install(&service, "codex");
    let edited = fixture.create_and_send(&service, "codex");
    let held = fixture.create_and_send(&service, "codex");
    let valid = fixture.create_and_send(&service, "codex");
    service.close_stopping_work_for_restart().unwrap();
    let filename = format!("{}-turns", codex_native(&edited));
    let before = fs::read_to_string(fixture.0.join(&filename)).unwrap();
    let after = before.replace("original turn", "modified turn");
    assert_ne!(before, after);
    assert_eq!(before.len(), after.len());
    fixture.write(&filename, &after);
    let lock = fs::File::open(fixture.0.join(format!(
        "codex-agent/thread-writer-locks/{}.lock",
        codex_native(&held)
    )))
    .unwrap();
    lock.try_lock().unwrap();

    let mut app = fixture.app();
    let initial_focus = app.runtime.session.key;
    tick_recovery(&mut app);
    assert!(app.runtime.session.key == initial_focus);
    let wire = fixture.wire("codex");
    let resumes: Vec<_> = wire
        .iter()
        .filter(|frame| frame["kind"] == "turn" && frame["text"] == "")
        .map(|frame| frame["id"].as_str().unwrap())
        .collect();
    assert_eq!(resumes, [codex_native(&valid)]);
    assert!(
        !wire
            .iter()
            .any(|frame| frame["kind"] == "writer" && frame["id"] == codex_native(&held))
    );
    app.close_stopping_work().unwrap();
}

#[test]
fn claude_external_busy_process_blocks_recovery() {
    let fixture = Fixture::new();
    let service = fixture.service();
    fixture.install(&service, "claude");
    let id = fixture.create_and_send(&service, "claude");
    service.close_stopping_work_for_restart().unwrap();
    assert_eq!(fixture.read_ledger().turns.len(), 1);
    let pid = std::process::id();
    fixture.0.dir("claude-agent/sessions");
    fixture.write(
        &format!("claude-agent/sessions/{pid}.json"),
        &json!({
            "pid": pid, "status": "busy", "sessionId": id.strip_prefix("claude:").unwrap()
        })
        .to_string(),
    );
    let mut app = fixture.app();
    tick_recovery(&mut app);
    assert_eq!(fixture.turn_texts("claude"), ["original turn"]);
    app.close().unwrap();
}

#[test]
fn manual_send_while_background_check_is_in_flight_wins() {
    let fixture = Fixture::new();
    let id = fixture.seed_codex();
    fixture.write("block-codex-read", codex_native(&id));
    let mut app = fixture.app();
    app.runtime.advance().unwrap();
    wait(|| fixture.0.join("codex-read-entered").exists());
    let core = &mut app.runtime;
    let source = core.read_history("codex", &id).unwrap();
    core.focus_conversation(&id);
    core.present_history(source, None);
    core.prepare_with_selection(
        core.owned_native_snapshot().unwrap().unwrap(),
        selection("codex").as_ref(),
        false,
    )
    .unwrap();
    core.send_turn(TurnRequest {
        question_id: None,
        submission_id: None,
        cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
        source_runtime_id: "codex".into(),
        conversation_id: id,
        runtime_id: "codex".into(),
        selection: selection("codex"),
        turn: compose("manual wins"),
    })
    .unwrap();
    fixture.write("codex-read-release", "");
    tick_recovery(&mut app);
    assert_eq!(
        fixture.turn_texts("codex"),
        ["original turn", "manual wins"]
    );
    app.close_stopping_work().unwrap();
}

#[test]
fn rejected_attachment_does_not_discard_a_turn_waiting_for_restart() {
    let fixture = Fixture::new();
    let id = fixture.seed_codex();
    fixture.write("block-codex-read", codex_native(&id));
    let service = fixture.service();
    wait(|| fixture.0.exists("codex-read-entered"));

    let mut turn = compose("must not reach the runtime");
    turn.attachments.push("attachment:not-uploaded".into());
    let result = service.execute(
        ClientViewId("restart-fixture".into()),
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: "codex".into(),
            conversation_id: id,
            target_runtime_id: "codex".into(),
            selection: selection("codex"),
            turn,
        },
    );
    fixture.write("codex-read-release", "");
    let Err(failure) = result else {
        panic!("a missing attachment must prevent submission")
    };
    assert!(failure.message.contains("附件"), "{failure}");
    wait(|| fixture.turn_texts("codex").len() >= 2);
    service.close(true).unwrap();
    assert_eq!(fixture.turn_texts("codex"), ["original turn", ""]);
}

#[test]
fn failed_or_cancelled_recovery_keeps_queue_paused() {
    for terminal in ["failed", "interrupted"] {
        let fixture = Fixture::new();
        let service = fixture.service();
        fixture.install(&service, "codex");
        let id = fixture.create_and_send(&service, "codex");
        queue(&service, "codex", &id, compose("queue one"));
        service.close_stopping_work_for_restart().unwrap();
        fixture.write("codex-recovery-outcome", terminal);

        let service = fixture.service();
        wait(|| fixture.turn_texts("codex").len() == 2);
        fixture.write("codex-recovery-release", "");
        wait(|| {
            snapshot(&service, "codex", &id).is_some_and(|snapshot| {
                matches!(snapshot.run_state, RunState::Idle | RunState::Failed)
                    && snapshot.follow_up.paused.is_some()
            })
        });
        let snapshot = snapshot(&service, "codex", &id).unwrap();
        assert_eq!(snapshot.follow_up.queue.len(), 1);
        assert!(snapshot.follow_up.paused.is_some());
        assert_eq!(fixture.turn_texts("codex"), ["original turn", ""]);
        service.close(false).unwrap();
    }
}

#[test]
fn source_change_skips_recovery_before_opening_a_writer() {
    let fixture = Fixture::new();
    fixture.seed_codex();
    let mut app = fixture.app();
    let new_source = fixture.0.dir("changed-agent");
    app.runtime
        .runtime_instances
        .iter_mut()
        .find(|runtime| runtime.id == "codex")
        .unwrap()
        .settings
        .insert("agentDir".into(), new_source.to_string_lossy().into_owned());
    tick_recovery(&mut app);
    assert_eq!(fixture.turn_texts("codex"), ["original turn"]);
    assert!(
        !fixture
            .wire("codex")
            .iter()
            .any(|frame| frame["kind"] == "writer")
    );
    app.close().unwrap();
}

#[test]
fn ledger_write_failure_is_returned_after_native_cleanup() {
    let fixture = Fixture::new();
    let service = fixture.service();
    fixture.install(&service, "codex");
    fixture.create_and_send(&service, "codex");
    fs::create_dir(crate::repository::commit_failure_path(&fixture.ledger())).unwrap();
    let failure = service.close_stopping_work_for_restart().unwrap_err();
    assert!(failure.to_string().contains("写入重启续跑账本"));
    assert!(!fixture.ledger().exists());
    assert!(
        fixture
            .wire("codex")
            .iter()
            .any(|frame| frame["kind"] == "interrupt")
    );
    service.close(false).unwrap();
}

#[test]
fn impact_excludes_side_chats_and_scheduled_runs_and_counts_paused_queues() {
    let fixture = Fixture::new();
    let service = fixture.service();
    fixture.install(&service, "codex");
    service.close(false).unwrap();

    let mut app = fixture.app();
    let core = &mut app.runtime;
    let id = core
        .create_conversation(
            "codex",
            Some(fixture.0.to_string_lossy().into_owned()),
            selection("codex"),
        )
        .unwrap()
        .snapshot
        .unwrap()
        .conversation
        .id;
    core.send_turn(TurnRequest {
        question_id: None,
        submission_id: None,
        cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
        source_runtime_id: "codex".into(),
        conversation_id: id.clone(),
        runtime_id: "codex".into(),
        selection: selection("codex"),
        turn: compose("original turn"),
    })
    .unwrap();
    wait(|| {
        core.advance().unwrap();
        candidate(&core.session)
    });
    core.queue_after_work(
        TurnRequest {
            question_id: None,
            submission_id: None,
            cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
            source_runtime_id: "codex".into(),
            conversation_id: id,
            runtime_id: "codex".into(),
            selection: selection("codex"),
            turn: compose("queued while active"),
        },
        None,
    );
    let impact = core.shutdown_impact();
    assert_eq!(impact.non_restorable_stopping_queued_message_count, 0);
    assert_eq!(
        impact.stopping_queued_message_count, 1,
        "退出时直接停止会丢失这条消息，重开恢复则可以保存"
    );
    core.session.send_queue.pause_after_stop();
    assert_eq!(
        core.shutdown_impact()
            .non_restorable_stopping_queued_message_count,
        1
    );

    let reference = core.session.projected().unwrap().clone();
    core.session.side = Some(session::SideChat::new(
        "synthetic-side".into(),
        reference.conversation.id.clone(),
        "测试",
        reference,
    ));
    assert_eq!(core.shutdown_impact().resumable_stopping_work_count, 0);
    core.session.side = None;
    core.session.scheduled_run = Some(("synthetic-run".into(), false));
    let scheduled = core.shutdown_impact();
    assert_eq!(scheduled.resumable_stopping_work_count, 0);
    assert!(scheduled.affected_work.iter().any(|work| {
        work.session.as_ref().and_then(|item| item.turn_source)
            == Some(velune_application_api::ShutdownTurnSource::Scheduled)
    }));
    core.session.scheduled_run = None;
    app.close_stopping_work().unwrap();
}
