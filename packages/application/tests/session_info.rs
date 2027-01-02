#![cfg(unix)]

//! The host answers session info and the native record location itself, from
//! its own conversation, usage and files.
use velune_application::{ApplicationService, ClientViewId, Command, Options, Response};
use velune_application_api::{SessionInfo, SessionInfoRow, SessionInfoValue};
use velune_test_support::TempRoot;

const NATIVE: &str = "00000000-0000-4000-8000-0000000000b1";
const RUNTIME: &str = "synthetic-claude";

struct Fixture {
    service: ApplicationService,
    record: std::path::PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = TempRoot::new("session-info");
        let resources = root.dir("resources");
        for name in include_str!("../../agent-runtime/resource-scripts.txt").lines() {
            root.write(resources.join(name), []);
        }
        let service = ApplicationService::open(Options {
            home_directory: root.dir("state"),
            resources_directory: resources,
        })
        .unwrap();
        let claude = root.executable(
            "bin/claude",
            "#!/bin/sh\nprintf '2.1.327 (Claude Code)\\n'\n",
        );
        let agent_dir = root.dir("home/.claude");
        let project = root.dir("home/.claude/projects/synthetic");
        let record = project.join(format!("{NATIVE}.jsonl"));
        let user = serde_json::json!({
            "uuid": "user-1", "parentUuid": null, "sessionId": NATIVE, "cwd": project,
            "type": "user", "timestamp": "2026-01-01T00:00:00Z",
            "message": {"role": "user", "content": "hello"},
        });
        let assistant = serde_json::json!({
            "uuid": "assistant-1", "parentUuid": "user-1", "sessionId": NATIVE, "cwd": project,
            "type": "assistant", "timestamp": "2026-01-01T00:00:05Z",
            "message": {
                "role": "assistant", "model": "claude-synthetic-1",
                "content": [{"type": "text", "text": "hi"}],
                "usage": {"input_tokens": 1234, "cache_read_input_tokens": 9000, "cache_creation_input_tokens": 3, "output_tokens": 567},
            },
        });
        root.write(&record, format!("{user}\n{assistant}\n"));
        let fixture = Self { service, record };
        fixture
            .send(Command::UpsertRuntime {
                runtime: serde_json::from_value(serde_json::json!({
                    "id": RUNTIME, "name": "合成 Claude", "enabled": true,
                    "typeId": "claude-code-2.1", "gatewayId": "default",
                    "settings": { "binary": claude, "agentDir": agent_dir },
                }))
                .unwrap(),
            })
            .unwrap();
        std::mem::forget(root);
        fixture
    }

    fn send(&self, command: Command) -> Result<Response, velune_application::Failure> {
        self.service.execute(ClientViewId("mac".into()), command)
    }

    fn id() -> String {
        format!("{RUNTIME}:{NATIVE}")
    }

    fn open(&self) {
        self.send(Command::ReadConversation {
            runtime_id: RUNTIME.into(),
            conversation_id: Self::id(),
        })
        .unwrap();
    }

    fn info_total(&self) -> Option<String> {
        row(&self.info(), "usage.tokens").copy_text.clone()
    }

    fn info(&self) -> SessionInfo {
        let Response::ReadSessionInfo(info) = self
            .send(Command::ReadSessionInfo {
                runtime_id: RUNTIME.into(),
                conversation_id: Self::id(),
            })
            .unwrap()
        else {
            panic!("expected session info");
        };
        info
    }
}

fn row<'a>(info: &'a SessionInfo, id: &str) -> &'a SessionInfoRow {
    info.sections
        .iter()
        .flat_map(|section| &section.rows)
        .find(|row| row.id == id)
        .unwrap_or_else(|| panic!("row {id}"))
}

#[test]
fn native_store_is_the_hosts_record_path_and_size() {
    let fixture = Fixture::new();
    fixture.open();
    let Response::ReadNativeStore(store) = fixture
        .send(Command::ReadNativeStore {
            runtime_id: RUNTIME.into(),
            conversation_id: Fixture::id(),
        })
        .unwrap()
    else {
        panic!("expected native store");
    };
    let store = store.expect("a Claude conversation has a record file");
    assert_eq!(
        std::fs::canonicalize(&store.path).unwrap(),
        std::fs::canonicalize(&fixture.record).unwrap()
    );
    assert_eq!(
        store.bytes,
        Some(std::fs::metadata(&fixture.record).unwrap().len())
    );
}

#[test]
fn host_assembles_total_and_native_record_from_a_claude_transcript() {
    let fixture = Fixture::new();
    fixture.open();
    let info = fixture.info();
    let store = row(&info, "identity.path");
    assert_eq!(store.copy_text.as_deref(), fixture.record.to_str());
    assert!(matches!(&store.value, SessionInfoValue::Text { text }
        if text.starts_with(&format!("{} (", fixture.record.display()))));

    let tokens = row(&info, "usage.tokens");
    assert_eq!(tokens.copy_text.as_deref(), Some("1804"));
    assert!(matches!(&tokens.value, SessionInfoValue::Localized { text }
        if text.args == ["1.8k", "9k"]));
}

#[test]
fn reopened_claude_history_uses_the_catalog_for_a_dated_model() {
    let fixture = Fixture::new();
    let history = std::fs::read_to_string(&fixture.record)
        .unwrap()
        .replace("claude-synthetic-1", "claude-sonnet-4-5-20250929");
    std::fs::write(&fixture.record, history).unwrap();
    fixture.open();
    let info = fixture.info();
    assert!(
        matches!(&row(&info, "usage.context").value, SessionInfoValue::Text { text }
        if text.contains("200k") && text.contains("5%"))
    );
}

#[test]
fn unknown_conversation_is_an_error_not_an_empty_panel() {
    let fixture = Fixture::new();
    let failure = fixture.send(Command::ReadSessionInfo {
        runtime_id: RUNTIME.into(),
        conversation_id: format!("{RUNTIME}:00000000-0000-4000-8000-0000000000ff"),
    });
    assert!(failure.is_err());
}

/// Fails when a change in a conversation's usage reaches no subscriber, so a panel that
/// shows session info keeps the old numbers until it is closed and reopened.
#[test]
fn a_usage_change_is_announced_to_session_info_subscribers() {
    use velune_application_api::{ConversationWatch, DataCursor, DataTopic};
    let fixture = Fixture::new();
    let Response::ReadConversation(opened) = fixture
        .send(Command::ReadConversation {
            runtime_id: RUNTIME.into(),
            conversation_id: Fixture::id(),
        })
        .unwrap()
    else {
        panic!("expected conversation");
    };
    let since = opened.snapshot.expect("snapshot").cursor;
    let wait = |cursor: u64, watching: bool| {
        let Response::AwaitChanges(notice) = fixture
            .send(Command::AwaitChanges {
                list: None,
                composer: None,
                conversations: watching
                    .then(|| ConversationWatch {
                        observation_cursor: 0,
                        runtime_id: RUNTIME.into(),
                        conversation_id: Fixture::id(),
                        since,
                    })
                    .into_iter()
                    .collect(),
                topics: vec![DataCursor {
                    topic: DataTopic::SessionInfo,
                    cursor,
                }],
                wait_ms: 5_000,
            })
            .unwrap()
        else {
            panic!("expected a change notice");
        };
        notice
            .topics
            .into_iter()
            .find(|topic| topic.topic == DataTopic::SessionInfo)
            .map(|topic| topic.cursor)
    };
    let baseline = wait(0, false).expect("the host reports where it stands");
    assert_eq!(
        fixture.info_total(),
        Some("1804".to_string()),
        "fixture usage"
    );

    let more = serde_json::json!({
        "uuid": "assistant-2", "parentUuid": "assistant-1", "sessionId": NATIVE,
        "type": "assistant", "timestamp": "2026-01-01T00:00:09Z",
        "message": {
            "role": "assistant", "model": "claude-synthetic-1",
            "content": [{"type": "text", "text": "more"}],
            "usage": {"input_tokens": 10, "cache_read_input_tokens": 700, "cache_creation_input_tokens": 2, "output_tokens": 433},
        },
    });
    let mut record = std::fs::read_to_string(&fixture.record).unwrap();
    record.push_str(&format!("{more}\n"));
    std::fs::write(&fixture.record, record).unwrap();

    let announced = wait(baseline, true).expect("the usage change was not announced");
    assert_ne!(announced, baseline);
    assert_eq!(fixture.info_total(), Some("2249".to_string()));
}
