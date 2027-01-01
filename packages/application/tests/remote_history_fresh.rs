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
    let fixture = Fixture::new();
    let snapshot = fixture.open().unwrap().snapshot.unwrap();
    let offline = fixture.root.touch("history-offline");
    let failure = fixture.open().unwrap_err();
    assert_eq!(failure.phase, "history_source_validation");
    assert!(failure.message.contains("可能过期"), "{failure:?}");
    assert!(
        failure.message.contains("synthetic history source offline"),
        "{failure:?}"
    );
    let update = || Command::ReadSnapshotUpdate {
        runtime_id: RUNTIME.into(),
        conversation_id: format!("{RUNTIME}:{NATIVE}"),
        since: snapshot.cursor,
    };
    let update_failure = fixture.send(update()).err().expect("snapshot may be stale");
    assert_eq!(update_failure.phase, failure.phase);
    assert_eq!(fixture.full_reads(), 1);

    std::fs::remove_file(offline).unwrap();
    fixture.assert_messages(1, "original remote message");
    assert!(fixture.send(update()).is_ok());
    assert_eq!(fixture.full_reads(), 1);

    fixture.root.touch("history-offline");
    assert_eq!(fixture.open().unwrap_err().phase, failure.phase);
    let watched = fixture.send(Command::AwaitChanges {
        list: None,
        composer: None,
        conversations: vec![ConversationWatch {
            runtime_id: RUNTIME.into(),
            conversation_id: format!("{RUNTIME}:{NATIVE}"),
            since: snapshot.cursor,
        }],
        topics: vec![],
        wait_ms: 3_000,
    });
    assert_eq!(
        watched.err().expect("watch may be stale").phase,
        failure.phase
    );
    assert_eq!(fixture.full_reads(), 1);
}
