use super::*;
use crate::config::{ConversationCutoff, ConversationLink, ConversationSegmentReference};
use sha2::{Digest, Sha256};
use velune_application_api::{ChangeNotice, TranscriptCursor};
use velune_conversation::{MessageBlock, MessageRole, RuntimeKind};

const TAIL: &str = "00000000-0000-4000-8000-0000000000a2";

struct LinkedFixture {
    _root: TempRoot,
    transcript: PathBuf,
    app: ApplicationService,
    logical: String,
    tail: String,
}

fn record(native: &str, uuid: &str, parent: Option<&str>, role: &str, text: &str) -> String {
    format!(
        "{}\n",
        json!({
            "uuid": uuid, "parentUuid": parent, "sessionId": native,
            "cwd": "/synthetic/project", "type": role, "entrypoint": "cli",
            "timestamp": "2026-01-01T00:00:00Z",
            "message": {"role": role, "content": if role == "assistant" {
                json!([{"type":"text", "text":text}])
            } else { json!(text) }},
        })
    )
}

impl LinkedFixture {
    fn new() -> Self {
        let root = TempRoot::new("linked-change-feed");
        let options = Options {
            home_directory: root.to_path_buf(),
            resources_directory: root.to_path_buf(),
        };
        let app = ApplicationService::open(options.clone()).unwrap();
        let view = ClientViewId("configure".into());
        upsert(&app, &view, &root, "claude");
        app.close(false).unwrap();
        root.write(
            format!("claude/projects/-synthetic-project/{NATIVE}.jsonl"),
            record(NATIVE, "origin", None, "user", "origin request"),
        );
        let transcript = root.write(
            format!("claude/projects/-synthetic-project/{TAIL}.jsonl"),
            record(TAIL, "tail-0", None, "user", "first tail request"),
        );
        let logical = format!("claude:{NATIVE}");
        let tail = format!("claude:{TAIL}");
        let digest = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&vec![(
                    MessageRole::User,
                    vec![MessageBlock::Text {
                        text: "origin request".into()
                    }]
                )])
                .unwrap()
            )
        );
        let segment = |id: &str, cutoff| ConversationSegmentReference {
            runtime_instance_id: "claude".into(),
            runtime_type_id: RuntimeKind::ClaudeCode,
            native_conversation_id: id.into(),
            cwd: Some("/synthetic/project".into()),
            cutoff,
            handoff: None,
            imported: None,
            excluded_message_ids: Vec::new(),
            message_origins: Default::default(),
            deleted: false,
        };
        let (repository, _) = crate::repository::Repository::open(&root).unwrap();
        repository
            .store_conversation_links(&[ConversationLink {
                id: logical.clone(),
                segments: vec![
                    segment(
                        &logical,
                        Some(ConversationCutoff {
                            message_count: 1,
                            prefix_digest: digest,
                        }),
                    ),
                    segment(&tail, None),
                ],
            }])
            .unwrap();
        drop(repository);
        let app = ApplicationService::open(options).unwrap();
        Self {
            _root: root,
            transcript,
            app,
            logical,
            tail,
        }
    }

    fn execute(&self, view: &str, command: Command) -> Response {
        self.app
            .execute_checked(
                ClientViewId(view.into()),
                ExecutionContext::default(),
                command,
            )
            .unwrap()
            .response
    }

    fn read(&self, view: &str, id: &str) -> crate::DeliveredSnapshot {
        let Response::ReadConversation(result) = self.execute(
            view,
            Command::ReadConversation {
                runtime_id: "claude".into(),
                conversation_id: id.into(),
            },
        ) else {
            panic!("history reply")
        };
        result.snapshot.unwrap()
    }

    fn wait(&self, view: &str, id: &str, since: TranscriptCursor, wait_ms: u32) -> ChangeNotice {
        let Response::AwaitChanges(notice) = self.execute(
            view,
            Command::AwaitChanges {
                list: None,
                composer: None,
                conversations: vec![ConversationWatch {
                    observation_cursor: 0,
                    runtime_id: "claude".into(),
                    conversation_id: id.into(),
                    since,
                }],
                topics: Vec::new(),
                wait_ms,
            },
        ) else {
            panic!("notification reply")
        };
        notice
    }
}

#[test]
fn linked_segment_file_updates_reach_remote_watch_after_reconnect() {
    let fixture = LinkedFixture::new();
    let logical = &fixture.logical;
    let initial = fixture.read("remote", logical);
    assert_eq!(initial.conversation.id, *logical);
    assert_eq!(
        initial
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .count(),
        2
    );
    let mut cursor = initial.cursor;
    // Establish the observation and native-file notification before appending.
    assert!(
        fixture
            .wait("remote", logical, cursor, 400)
            .conversations
            .is_empty()
    );
    for turn in 1..=3 {
        let view = if turn == 3 { "reconnected" } else { "remote" };
        let watch_id = if turn == 3 { &fixture.tail } else { logical };
        if turn == 3 {
            fixture.execute("remote", Command::ReleaseView);
        }
        let text = format!("tail reply {turn}");
        let parent = format!("tail-{}", turn - 1);
        let id = format!("tail-{turn}");
        writeln!(
            fs::OpenOptions::new()
                .append(true)
                .open(&fixture.transcript)
                .unwrap(),
            "{}",
            record(TAIL, &id, Some(&parent), "assistant", &text).trim_end()
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let notice = fixture.wait(view, watch_id, cursor, 1000);
            assert!(
                notice
                    .conversations
                    .iter()
                    .all(|change| change.conversation_id == *watch_id)
            );
            let update = notice
                .conversations
                .into_iter()
                .find_map(|c| match c.update {
                    SnapshotUpdate::Changed { snapshot } => Some(snapshot),
                    _ => None,
                });
            if let Some(snapshot) = update {
                cursor = snapshot.cursor;
                assert_eq!(snapshot.conversation.id, *logical);
                if snapshot
                    .messages
                    .iter()
                    .flat_map(|m| &m.blocks)
                    .any(|b| matches!(b, DeliveredBlock::Text { text: value } if value == &text))
                {
                    assert_eq!(
                        snapshot
                            .message_ids
                            .iter()
                            .collect::<std::collections::BTreeSet<_>>()
                            .len(),
                        snapshot.message_ids.len()
                    );
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "remote watch never delivered {text}"
            );
        }
    }
    // A deleted native source is visible as a gap in the existing logical history.
    fs::remove_file(&fixture.transcript).unwrap();
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let notice = fixture.wait("reconnected", &fixture.tail, cursor, 1000);
        if let Some(snapshot) =
            notice
                .conversations
                .into_iter()
                .find_map(|change| match change.update {
                    SnapshotUpdate::Changed { snapshot } => Some(snapshot),
                    _ => None,
                })
        {
            cursor = snapshot.cursor;
            if snapshot
                .message_ids
                .iter()
                .any(|id| id == "logical-history-gap:1")
            {
                assert!(!snapshot.actions.can_send);
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "missing tail did not become a visible gap"
        );
    }
    fixture.app.close(false).unwrap();
}

#[test]
fn linked_segment_id_opens_the_same_remote_transcript() {
    let fixture = LinkedFixture::new();
    let original = fixture.read("original", &fixture.logical);
    let alias = fixture.read("alias", &fixture.tail);
    assert_eq!(alias.conversation.id, original.conversation.id);
    assert_eq!(alias.message_ids, original.message_ids);
    let Response::FindConversation(Some(found)) = fixture.execute(
        "alias",
        Command::FindConversation {
            conversation_id: fixture.tail.clone(),
        },
    ) else {
        panic!("tail lookup")
    };
    assert_eq!(found.conversation.id, fixture.logical);
    fixture.app.close(false).unwrap();
}

#[cfg(unix)]
#[test]
fn linked_segment_send_keeps_remote_watch_across_three_turns() {
    use velune_conversation::RunState;
    let root = TempRoot::new("continuation-watch");
    let workspace = root.dir("workspace");
    let binary = root.executable("claude", include_str!("segment_claude.py"));
    let app = ApplicationService::open(Options {
        home_directory: root.dir("app"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let writer = ClientViewId("writer".into());
    for runtime in ["source", "tail"] {
        app.execute(writer.clone(), Command::UpsertRuntimeWithExecution {
            runtime: serde_json::from_value(json!({"id":runtime,"name":runtime,"enabled":true,"typeId":"claude-code-2.1","gatewayId":"default","settings":{"binary":binary,"agentDir":root.dir(runtime)}})).unwrap(),
            execution: crate::RuntimeExecution { home: crate::RuntimeHome::Existing { path: root.to_string_lossy().into_owned() }, ..Default::default() },
        }).unwrap();
    }
    let Response::CreateConversation(created) = app
        .execute(
            writer.clone(),
            Command::CreateConversation {
                runtime_id: "source".into(),
                cwd: Some(workspace.to_string_lossy().into_owned()),
                temporary: false,
                project: None,
                selection: None,
            },
        )
        .unwrap()
    else {
        panic!("create reply")
    };
    let logical = created.snapshot.unwrap().conversation.id;
    let send = |source: &str, target: &str, text: &str| {
        let Response::SendTurn(result) = app
            .execute(
                writer.clone(),
                Command::SendTurn {
                    submission_id: Some(format!("submit-{text}")),
                    source_runtime_id: source.into(),
                    conversation_id: logical.clone(),
                    target_runtime_id: target.into(),
                    selection: None,
                    turn: crate::ComposedTurn {
                        text: text.into(),
                        attachments: vec![],
                        effort: None,
                        permission_mode: None,
                        ignore_daily_limit: false,
                    },
                },
            )
            .unwrap()
        else {
            panic!("send reply")
        };
        result
    };
    root.write("release-origin", "");
    send("source", "source", "origin");
    let remote = |view: &str, command| {
        app.execute_checked(
            ClientViewId(view.into()),
            ExecutionContext::default(),
            command,
        )
        .unwrap()
        .response
    };
    let read = |view: &str, runtime: &str, id: &str| {
        let Response::ReadConversation(result) = remote(
            view,
            Command::ReadConversation {
                runtime_id: runtime.into(),
                conversation_id: id.into(),
            },
        ) else {
            panic!("history reply")
        };
        result.snapshot.unwrap()
    };
    let mut initial = read("phone", "source", &logical);
    let deadline = Instant::now() + Duration::from_secs(5);
    while initial.run_state != RunState::Idle {
        assert!(Instant::now() < deadline);
        initial = read("phone", "source", &logical);
    }
    let mut cursor = initial.cursor;
    let mut runtime = initial.context_runtime_id;
    let mut messages: BTreeMap<_, _> = initial
        .messages
        .into_iter()
        .map(|m| (m.id.clone(), m))
        .collect();
    let mut view = "phone";
    let await_snapshot = |view: &str, runtime: &str, cursor: TranscriptCursor| {
        let Response::AwaitChanges(notice) = remote(
            view,
            Command::AwaitChanges {
                list: None,
                composer: None,
                conversations: vec![ConversationWatch {
                    observation_cursor: 0,
                    runtime_id: runtime.into(),
                    conversation_id: logical.clone(),
                    since: cursor,
                }],
                topics: Vec::new(),
                wait_ms: 1000,
            },
        ) else {
            panic!("notification reply")
        };
        notice
            .conversations
            .into_iter()
            .find_map(|c| match c.update {
                SnapshotUpdate::Changed { snapshot } => Some(snapshot),
                _ => None,
            })
    };
    assert!(await_snapshot(view, &runtime, cursor).is_none());
    for turn in 1..=3 {
        let prompt = format!("turn-{turn}");
        let result = send("source", "tail", &prompt);
        if turn == 1 {
            assert!(result.continuation.is_some(), "send must create a segment");
        }
        if turn == 2 {
            // Reconnect without reading history; keep the last installed cursor.
            remote(view, Command::ReleaseView);
            view = "phone-reconnected";
        }
        for running in [true, false] {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(snapshot) = await_snapshot(view, &runtime, cursor) {
                    assert_eq!(snapshot.conversation.id, logical);
                    assert_eq!(snapshot.context_runtime_id, "tail");
                    if snapshot.base.is_none() {
                        messages.clear();
                    }
                    messages.extend(snapshot.messages.into_iter().map(|m| (m.id.clone(), m)));
                    messages.retain(|id, _| snapshot.message_ids.contains(id));
                    assert_eq!(messages.len(), snapshot.message_ids.len());
                    cursor = snapshot.cursor;
                    runtime = snapshot.context_runtime_id;
                    let text = if running {
                        prompt.clone()
                    } else {
                        format!("reply to {prompt}")
                    };
                    let count = messages.values().filter(|m| m.blocks.iter().any(|b| matches!(b, DeliveredBlock::Text { text: value } if value == &text))).count();
                    if count == 1 && (snapshot.run_state == RunState::Running) == running {
                        if running {
                            root.write(format!("release-{prompt}"), "");
                        }
                        break;
                    }
                }
                assert!(
                    Instant::now() < deadline,
                    "watch missed turn {turn}, running={running}"
                );
            }
        }
        if let Some(submitted) = result.submitted_message_id {
            assert!(
                messages.contains_key(&submitted),
                "accepted input identity must match delivered history"
            );
        }
    }
    let links: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("app/conversation-links.json")).unwrap())
            .unwrap();
    let tail = links["links"][0]["segments"][1]["nativeConversationId"]
        .as_str()
        .unwrap();
    let alias = read("alias", "tail", tail);
    assert_eq!(alias.conversation.id, logical);
    assert_eq!(
        alias
            .message_ids
            .iter()
            .collect::<std::collections::BTreeSet<_>>(),
        messages.keys().collect()
    );
    for prompt in ["origin", "turn-1", "turn-2", "turn-3"] {
        for expected in [prompt.to_owned(), format!("reply to {prompt}")] {
            assert_eq!(
                messages
                    .values()
                    .filter(|message| message.blocks.iter().any(
                        |block| matches!(block, DeliveredBlock::Text { text } if text == &expected)
                    ))
                    .count(),
                1,
                "expected exactly one {expected} in the final transcript"
            );
        }
    }
    app.close(false).unwrap();
}
