#![cfg(unix)]

use velune_application::{
    ApplicationService, ClientViewId, Command, Options, Response, RuntimeExecution, RuntimeHome,
    RuntimeTransport,
};
use velune_application_api::ConversationWatch;
use velune_test_support::TempRoot;

const NATIVE: &str = "00000000-0000-4000-8000-0000000000a1";
const RUNTIME: &str = "synthetic-claude";

struct Fixture {
    service: ApplicationService,
    root: TempRoot,
}

impl Fixture {
    fn new() -> Self {
        let root = TempRoot::new("remote-history-fresh");
        let resources = root.dir("resources");
        for name in include_str!("../../agent-runtime/resource-scripts.txt").lines() {
            root.write(resources.join(name), []);
        }
        let bootstrap = velune_test_support::REMOTE_BOOTSTRAP.as_bytes();
        let ssh = root.executable(
            "ssh",
            include_str!("fixtures/remote-history-ssh.py")
                .replace("BOOTSTRAP_BYTES", &bootstrap.len().to_string()),
        );
        let service = ApplicationService::open(Options {
            home_directory: root.dir("state"),
            resources_directory: resources,
        })
        .unwrap();
        let guest = root.dir("guest");
        let claude = root.executable(
            "guest/claude",
            "#!/bin/sh\nprintf '2.1.327 (Claude Code)\\n'\n",
        );
        let fixture = Self { service, root };
        fixture
            .send(Command::UpsertRuntimeWithExecution {
                runtime: serde_json::from_value(serde_json::json!({
                    "id": RUNTIME, "name": RUNTIME, "enabled": true,
                    "typeId": "claude-code-2.1", "gatewayId": "default",
                    "settings": { "binary": claude, "agentDir": guest.join(".claude") },
                }))
                .unwrap(),
                execution: RuntimeExecution {
                    transport: RuntimeTransport::Ssh {
                        binary: ssh.display().to_string(),
                        destination: "synthetic.invalid".into(),
                        port: None,
                    },
                    home: RuntimeHome::Existing {
                        path: guest.display().to_string(),
                    },
                    remote_resources_directory: Some(guest.join("helpers").display().to_string()),
                },
            })
            .unwrap();
        fixture.append(1, "original remote message");
        fixture
    }

    fn send(&self, command: Command) -> Result<Response, velune_application::Failure> {
        self.service.execute(ClientViewId("mac".into()), command)
    }

    fn append(&self, turn: u8, text: &str) {
        let project = self.root.dir("guest/.claude/projects/synthetic");
        let record = serde_json::json!({
            "uuid": format!("user-{turn}"),
            "parentUuid": (turn > 1).then(|| format!("user-{}", turn - 1)),
            "sessionId": NATIVE, "cwd": project, "type": "user",
            "timestamp": format!("2026-01-0{turn}T00:00:00Z"),
            "message": {"role": "user", "content": text},
        });
        assert!(
            velune_process::command("/bin/sh")
                .args(["-c", "printf '%s\\n' \"$1\" >> \"$2\"", "append"])
                .arg(record.to_string())
                .arg(project.join(format!("{NATIVE}.jsonl")))
                .status()
                .unwrap()
                .success()
        );
    }

    fn open(&self) -> Result<velune_application::SnapshotResult, velune_application::Failure> {
        let Response::ReadConversation(result) = self.send(Command::ReadConversation {
            runtime_id: RUNTIME.into(),
            conversation_id: format!("{RUNTIME}:{NATIVE}"),
        })?
        else {
            panic!("expected conversation");
        };
        Ok(result)
    }

    fn refresh(&self) -> Result<velune_application::SnapshotResult, velune_application::Failure> {
        let Response::OpenConversation(result) = self.send(Command::OpenConversation {
            runtime_id: RUNTIME.into(),
            conversation_id: format!("{RUNTIME}:{NATIVE}"),
        })?
        else {
            panic!("expected refreshed conversation");
        };
        Ok(result)
    }

    fn assert_messages(&self, count: usize, latest: &str) {
        let snapshot = self.open().unwrap().snapshot.unwrap();
        assert_eq!(snapshot.messages.len(), count);
        assert!(snapshot.messages.last().unwrap().blocks.iter().any(
            |block| matches!(block, velune_application::DeliveredBlock::Text { text } if text == latest)
        ));
    }

    fn activity(&self) -> i64 {
        let Response::ReadConfiguration(page) = self.send(Command::ReadConfiguration).unwrap()
        else {
            panic!("expected list");
        };
        assert!(
            page.history_failures.is_empty(),
            "{:?}",
            page.history_failures
        );
        page.conversations
            .iter()
            .find(|row| row.conversation.id == format!("{RUNTIME}:{NATIVE}"))
            .expect("synthetic remote session in list")
            .conversation
            .updated_at_unix_ms
            .unwrap()
    }

    fn attempts(&self) -> usize {
        std::fs::read_to_string(self.root.join("history-attempts"))
            .map_or(0, |reads| reads.lines().count())
    }

    fn full_reads(&self) -> usize {
        let path = self.root.join("full-reads");
        std::fs::read_to_string(path).map_or(0, |reads| reads.lines().count())
    }
}

#[test]
fn external_remote_append_is_visible_on_reopen_and_list_refresh() {
    let fixture = Fixture::new();
    fixture.assert_messages(1, "original remote message");
    assert_eq!(fixture.full_reads(), 1);
    let original_activity = fixture.activity();
    let initial_reads = fixture.full_reads();

    fixture.append(2, "external remote message");
    fixture.assert_messages(2, "external remote message");
    let reopened_reads = fixture.full_reads();
    assert_eq!(reopened_reads, initial_reads + 1);
    fixture.append(3, "another external remote message");
    assert_eq!(fixture.activity(), original_activity + 2 * 86_400_000);
    let listed_reads = fixture.full_reads();
    fixture.assert_messages(3, "another external remote message");
    eprintln!(
        "full transcript reads: initial {initial_reads}, reopen {reopened_reads}, refresh list {listed_reads}, reopen {}",
        fixture.full_reads()
    );
}

#[test]
fn unchanged_remote_history_does_not_repeat_full_reads() {
    let fixture = Fixture::new();
    fixture.assert_messages(1, "original remote message");
    let activity = fixture.activity();
    let reads = fixture.full_reads();
    assert!(reads > 0, "fixture must observe a full read");
    fixture.assert_messages(1, "original remote message");
    assert_eq!(fixture.activity(), activity);
    eprintln!(
        "unchanged reopen and list full reads: {reads} -> {}",
        fixture.full_reads()
    );
    assert_eq!(fixture.full_reads(), reads);
}

#[test]
fn remote_read_failure_marks_the_visible_copy_until_the_source_recovers() {
    assert_retained_history_recovers(
        "history-offline",
        "process_exit",
        "synthetic history source offline",
    );
}

#[test]
fn explicit_refresh_retries_failed_history_immediately() {
    let fixture = Fixture::new();
    fixture.assert_messages(1, "original remote message");
    let offline = fixture.root.touch("history-offline");
    assert_eq!(fixture.open().unwrap_err().code, "process_exit");
    let failed_attempts = fixture.attempts();

    let failure = fixture
        .refresh()
        .expect_err("manual refresh must report the source failure");
    assert_eq!(failure.code, "process_exit");
    assert_eq!(fixture.attempts(), failed_attempts + 1);
    fixture.assert_messages(1, "original remote message");
    assert_eq!(fixture.attempts(), failed_attempts + 1);

    std::fs::remove_file(offline).unwrap();
    let unchanged = fixture.refresh().unwrap().snapshot.unwrap();
    assert_eq!(unchanged.messages.len(), 1);
    assert_eq!(fixture.attempts(), failed_attempts + 2);
    assert_eq!(fixture.full_reads(), 1);

    let offline = fixture.root.touch("history-offline");
    assert_eq!(
        fixture.open().unwrap_err().code,
        "process_exit",
        "successful unchanged validation must clear the failure marker"
    );
    std::fs::remove_file(offline).unwrap();
    fixture.append(2, "recovered remote message");
    let recovered = fixture.refresh().unwrap().snapshot.unwrap();
    assert_eq!(recovered.messages.len(), 2);
    assert_eq!(fixture.attempts(), failed_attempts + 4);

    let _offline = fixture.root.touch("history-offline");
    assert_eq!(
        fixture.open().unwrap_err().code,
        "process_exit",
        "successful changed validation must clear the failure marker"
    );
}

#[test]
fn remote_read_timeout_recovers_while_browsing_history() {
    assert_retained_history_recovers("history-timeout", "timeout", "运行时辅助进程超时");
}

fn assert_retained_history_recovers(failure_marker: &str, code: &str, detail: &str) {
    let fixture = Fixture::new();
    let snapshot = fixture.open().unwrap().snapshot.unwrap();
    let offline = fixture.root.touch(failure_marker);
    let failure = fixture.open().unwrap_err();
    assert_eq!(failure.phase, "history_source_validation");
    assert_eq!(failure.code, code);
    assert!(failure.message.contains("可能过期"), "{failure:?}");
    assert!(failure.message.contains(detail), "{failure:?}");
    let update = || Command::ReadSnapshotUpdate {
        runtime_id: RUNTIME.into(),
        conversation_id: format!("{RUNTIME}:{NATIVE}"),
        since: snapshot.cursor,
    };
    let failed_attempts = fixture.attempts();
    for _ in 0..3 {
        let response = fixture
            .send(update())
            .expect("retained history stays readable");
        match response {
            Response::ReadSnapshotUpdate(velune_application::SnapshotUpdate::Unchanged) => {}
            Response::ReadSnapshotUpdate(velune_application::SnapshotUpdate::Changed {
                snapshot: retained,
            }) => {
                assert_eq!(retained.message_ids, snapshot.message_ids);
            }
            _ => panic!("retained history disappeared"),
        }
    }
    assert_eq!(fixture.full_reads(), 1);
    fixture.assert_messages(1, "original remote message");
    assert_eq!(
        fixture.attempts(),
        failed_attempts,
        "reopening during a failure must not retry on the foreground path"
    );

    let watch = |cursor, observation_cursor| Command::AwaitChanges {
        list: None,
        composer: None,
        conversations: vec![ConversationWatch {
            observation_cursor,
            runtime_id: RUNTIME.into(),
            conversation_id: format!("{RUNTIME}:{NATIVE}"),
            since: cursor,
        }],
        topics: vec![],
        wait_ms: 100,
    };
    let Response::AwaitChanges(notice) = fixture.send(watch(snapshot.cursor, 0)).unwrap() else {
        panic!("expected change notice");
    };
    assert_eq!(
        notice.conversations.len(),
        1,
        "retained failure must be delivered"
    );
    let status = notice.conversations[0].observation.as_ref().unwrap();
    assert_eq!(status.failure.as_ref().unwrap().code, code);
    let mut acknowledged = status.cursor;
    let mut cursor = snapshot.cursor;
    if let velune_application::SnapshotUpdate::Changed { snapshot: retained } =
        &notice.conversations[0].update
    {
        assert_eq!(retained.message_ids, snapshot.message_ids);
        cursor = retained.cursor;
    }
    for _ in 0..4 {
        let Response::AwaitChanges(notice) = fixture.send(watch(cursor, acknowledged)).unwrap()
        else {
            panic!("expected notice");
        };
        assert!(
            notice.conversations.is_empty(),
            "acknowledged failure repeated: {:?}",
            notice.conversations
        );
    }
    assert_eq!(
        fixture.attempts(),
        failed_attempts,
        "idle waits must respect source backoff"
    );
    eprintln!(
        "four idle waits: history attempts {failed_attempts} -> {}",
        fixture.attempts()
    );
    std::fs::remove_file(offline).unwrap();
    fixture.append(2, "message after recovery");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut recovered_status = false;
    let mut recovered_content = false;
    while !recovered_status || !recovered_content {
        let Response::AwaitChanges(notice) = fixture.send(watch(cursor, acknowledged)).unwrap()
        else {
            panic!("expected notice");
        };
        for change in notice.conversations {
            if let Some(status) = change.observation {
                assert!(status.failure.is_none(), "source failed after recovery");
                assert!(!recovered_status, "recovery repeated");
                acknowledged = status.cursor;
                recovered_status = true;
            }
            match change.update {
                velune_application::SnapshotUpdate::Changed {
                    snapshot: recovered,
                } => {
                    assert!(recovered.message_ids.starts_with(&snapshot.message_ids));
                    assert!((1..=2).contains(&recovered.message_ids.len()));
                    cursor = recovered.cursor;
                    if recovered.message_ids.len() == 2 {
                        assert!(recovered.messages.iter().any(|message| message.blocks.iter().any(
                            |block| matches!(block, velune_application::DeliveredBlock::Text { text } if text == "message after recovery")
                        )));
                        recovered_content = true;
                    }
                }
                velune_application::SnapshotUpdate::Unchanged => {}
                _ => panic!("unexpected retained response"),
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "history did not recover (attempts: {} -> {}, completed full reads: {})",
            failed_attempts,
            fixture.attempts(),
            fixture.full_reads()
        );
    }
    for _ in 0..3 {
        let Response::AwaitChanges(notice) = fixture.send(watch(cursor, acknowledged)).unwrap()
        else {
            panic!("expected notice");
        };
        assert!(
            notice.conversations.is_empty(),
            "recovery must be acknowledged once"
        );
    }
    assert_eq!(fixture.full_reads(), 2);
    fixture.root.touch("history-offline");
    assert_eq!(
        fixture.open().unwrap_err().phase,
        "history_source_validation",
        "a recovered source can report a new failure"
    );
}
