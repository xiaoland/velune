#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    time::{Duration, Instant},
};
use velune_application::{
    ApplicationService, ClientViewId, Command, ComposedTurn, DeliveredBlock, DeliveredSnapshot,
    ModelSelection, Options, Response, RuntimeExecution, RuntimeHome, RuntimeTransport,
    ScheduledRunPhase, ScheduledTarget, ScheduledTask, ScheduledTaskStatus,
    ScheduledTasksOperation, ScheduledTasksState, SendQueueOperation, SnapshotUpdate,
    SubmissionReceipt,
    config::RuntimeInstance,
    conversation::{EditPlacement, MessageRole, RunState, RuntimeKind},
};
use velune_application_api::{
    AgentHarnessBindingSummary, ComposerInputOperation, ComposerSubmissionStatus,
    RuntimeEnvironmentSpec, composer_submission_id,
};
use velune_test_support::{TempRoot, wait_until};

#[path = "send_turn/scheduling.rs"]
mod scheduling;
#[path = "send_turn/ssh.rs"]
mod ssh;

const CONVERSATION: &str = "synthetic:abcd";
const NEW_TEXT: &str = "new question";
const PAGED_MESSAGES: usize = 2500;

const CODEX: &str = include_str!("../../test-support/fixtures/codex/send_turn.py");

const BLOCKING_FILE_SSH: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, sys, time

root = pathlib.Path(__file__).parent
gate = root / "blocked-file-operation"
if not gate.exists():
    os.execv("/bin/sh", ["/bin/sh", "-c", sys.argv[-1]])

def take(length):
    data = bytearray()
    while len(data) < length:
        chunk = os.read(0, length - len(data))
        if not chunk:
            raise EOFError("incomplete bootstrap frame")
        data.extend(chunk)
    return data

source = take((root / "bootstrap-source").stat().st_size)
length = bytearray()
while (byte := take(1)) != b"\n":
    length += byte
request = json.loads(take(int(length)))
if request["operation"] == gate.read_text() and (
    "agent-files" in request.get("path", "")
    or any("agent-files" in entry["path"] for entry in request.get("files", []))
):
    (root / "file-io-started").touch()
    deadline = time.monotonic() + 12
    while gate.exists():
        if time.monotonic() >= deadline:
            raise TimeoutError("file operation did not release")
        time.sleep(0.01)
context = {"__name__": "synthetic_guest"}
program, entry = source.rsplit(b"\ntry:\n    main()\n", 1)
exec(compile(program, "remote_bootstrap.py", "exec"), context)
context["receive"] = lambda: request
context["main"]()
"#;

struct Fixture {
    root: TempRoot,
    service: ApplicationService,
}

impl Fixture {
    fn new() -> Self {
        Self::with_history(None)
    }

    fn with_history(paged: Option<usize>) -> Self {
        Self::with_execution(paged, false)
    }

    fn with_execution(paged: Option<usize>, ssh: bool) -> Self {
        let root = TempRoot::new("send-turn");
        let home = root.join("home");
        fs::create_dir(&home).unwrap();
        let binary = root.join("codex");
        fs::write(&binary, CODEX).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        if let Some(count) = paged {
            fs::write(root.join("paged"), count.to_string()).unwrap();
        }
        let resources_directory = if ssh {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../agent-runtime/resources")
                .canonicalize()
                .unwrap()
        } else {
            root.to_path_buf()
        };
        let service = ApplicationService::open(Options {
            home_directory: root.join("app"),
            resources_directory,
        })
        .unwrap();
        let fixture = Self { root, service };
        let transport = if ssh {
            RuntimeTransport::Ssh {
                binary: fixture
                    .root
                    .executable("ssh", velune_test_support::BOOTSTRAP_SSH)
                    .display()
                    .to_string(),
                destination: "synthetic-guest".into(),
                port: None,
            }
        } else {
            RuntimeTransport::Local
        };
        let remote_resources_directory =
            ssh.then(|| fixture.root.join("guest-resources").display().to_string());
        fixture.execute(Command::UpsertRuntimeWithExecution {
            runtime: RuntimeInstance {
                enabled: true,
                id: "synthetic".into(),
                name: "Synthetic Codex".into(),
                type_id: RuntimeKind::Codex166,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    ("binary".into(), binary.display().to_string()),
                    ("nodeBinary".into(), "/synthetic/unused-node".into()),
                    ("agentDir".into(), home.join(".codex").display().to_string()),
                ]),
            },
            execution: RuntimeExecution {
                transport,
                remote_resources_directory,
                home: RuntimeHome::Existing {
                    path: home.display().to_string(),
                },
            },
        });
        fixture
    }

    fn execute(&self, command: Command) -> Response {
        self.service
            .execute(ClientViewId("sender".into()), command)
            .unwrap()
    }

    fn snapshot_when(&self, ready: impl Fn(&DeliveredSnapshot) -> bool) -> DeliveredSnapshot {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let Response::ReadSnapshot(result) = self.execute(Command::ReadSnapshot {
                runtime_id: "synthetic".into(),
                conversation_id: CONVERSATION.into(),
            }) else {
                panic!("expected a snapshot response")
            };
            let snapshot = result.snapshot.unwrap();
            if ready(&snapshot) {
                return snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "unexpected final snapshot: {snapshot:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn git_changes_and_completion_use_the_ssh_workspace() {
    let fixture = Fixture::with_execution(None, true);
    let workspace = fixture.root.dir("workspace");
    fixture.root.write("saved-cwd", workspace.to_str().unwrap());
    let git_dir = fixture.root.join("guest-index");
    let result = velune_process::command("git")
        .arg("init")
        .arg("--separate-git-dir")
        .arg(&git_dir)
        .arg(&workspace)
        .output()
        .unwrap();
    assert!(result.status.success());
    std::fs::remove_file(workspace.join(".git")).unwrap();
    fixture
        .root
        .write("workspace/guest-only.txt", b"guest content");
    fixture
        .root
        .write("workspace/.gitignore", b"*\n!guest-only.txt\n");
    fixture
        .root
        .write("workspace/unrelated-host.txt", b"host content");
    let ssh = format!(
        "#!/bin/sh\nGIT_DIR=\"$(dirname \"$0\")/guest-index\"\nGIT_WORK_TREE=\"$(dirname \"$0\")/workspace\"\nexport GIT_DIR GIT_WORK_TREE\n{}",
        velune_test_support::BOOTSTRAP_SSH
    );
    fixture.root.executable("ssh", ssh);
    fixture.snapshot_when(|snapshot| snapshot.conversation.cwd.as_deref() == workspace.to_str());

    let Response::ReadWorkingChanges(changes) = fixture.execute(Command::ReadWorkingChanges {
        runtime_id: "synthetic".into(),
        conversation_id: CONVERSATION.into(),
    }) else {
        panic!("Git change response")
    };
    assert_eq!(changes.repository.as_deref(), workspace.to_str());
    assert!(!changes.unavailable);
    assert_eq!(
        changes
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        ["guest-only.txt"]
    );
    let Response::CompleteAgentFiles(files) = fixture.execute(Command::CompleteAgentFiles {
        runtime_id: "synthetic".into(),
        conversation_id: Some(CONVERSATION.into()),
        directory: None,
    }) else {
        panic!("agent file completion response")
    };
    assert_eq!(files, ["guest-only.txt"]);
}

#[test]
fn send_turn_keeps_long_paginated_history_and_dispatches_once() {
    let fixture = Fixture::with_history(Some(PAGED_MESSAGES));
    let before = fixture.snapshot_when(|snapshot| snapshot.actions.can_send);
    assert_eq!(before.messages.len(), PAGED_MESSAGES);
    let Response::SendTurn(result) = fixture.execute(Command::SendTurn {
        submission_id: None,
        source_runtime_id: "synthetic".into(),
        target_runtime_id: "synthetic".into(),
        conversation_id: CONVERSATION.into(),
        selection: None,
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: NEW_TEXT.into(),
            effort: None,
            permission_mode: None,
            attachments: vec![],
        },
    }) else {
        panic!("expected a send response")
    };
    let settled = |snapshot: &DeliveredSnapshot| {
        snapshot.run_state == RunState::Idle && snapshot.messages.len() == PAGED_MESSAGES + 1
    };
    let after = result
        .snapshot
        .filter(settled)
        .unwrap_or_else(|| fixture.snapshot_when(settled));
    assert_eq!(after.messages[..PAGED_MESSAGES], before.messages);
    assert_eq!(after.messages.last().unwrap().id, "new-user");
    let wire = fs::read_to_string(fixture.root.join("turns.jsonl")).unwrap();
    assert_eq!(wire.lines().count(), 1);
    // An existing conversation continues with its own settings: the paged history carries no
    // recorded effort, so the host is not given the catalog default as an override.
    assert!(serde_json::from_str::<Value>(&wire).unwrap()["params"]["effort"].is_null());
}

#[test]
fn legacy_caller_leaves_unknown_effort_to_the_selected_native_model() {
    let fixture = Fixture::new();
    fixture.snapshot_when(|snapshot| snapshot.actions.can_send);
    fixture.execute(Command::SendTurn {
        submission_id: None,
        source_runtime_id: "synthetic".into(),
        conversation_id: CONVERSATION.into(),
        target_runtime_id: "synthetic".into(),
        selection: Some(ModelSelection::Native {
            provider_id: None,
            model_id: "synthetic-median".into(),
        }),
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: NEW_TEXT.into(),
            effort: None,
            permission_mode: None,
            attachments: vec![],
        },
    });
    let snapshot = fixture.snapshot_when(|snapshot| {
        snapshot.run_state == RunState::Idle && snapshot.transcript_turns.len() == 2
    });
    let effort = snapshot.transcript_turns[1]
        .settings
        .as_ref()
        .unwrap()
        .effort
        .as_deref();
    let wire: Value = serde_json::from_str(&fixture.root.read("turns.jsonl")).unwrap();
    assert_eq!(effort, None);
    assert_eq!(wire["params"]["model"], "synthetic-median");
    assert!(wire["params"]["effort"].is_null());
}

#[test]
fn queued_native_explicit_effort_survives_a_later_echo_with_a_different_level() {
    check_queued_native_effort(Some("medium"), "medium");
}

#[test]
fn queued_native_implicit_effort_is_resolved_after_the_active_turn() {
    check_queued_native_effort(None, "high");
}

fn check_queued_native_effort(chosen_effort: Option<&str>, dispatched_effort: &str) {
    let fixture = Fixture::new();
    let turn = |text: &str, effort: Option<&str>| ComposedTurn {
        ignore_daily_limit: false,
        text: text.into(),
        effort: effort.map(str::to_owned),
        permission_mode: None,
        attachments: vec![],
    };
    fixture.snapshot_when(|snapshot| snapshot.actions.can_send);
    let Response::ReadRuntimeModels(catalog) = fixture.execute(Command::ReadRuntimeModels {
        runtime_id: "synthetic".into(),
        conversation_id: Some(CONVERSATION.into()),
        project: None,
        model_id: None,
        mode: Default::default(),
    }) else {
        panic!("expected model catalog");
    };
    assert!(
        catalog
            .retained_models()
            .unwrap_or_default()
            .iter()
            .any(|model| model.is_default)
    );
    fixture.execute(Command::SendTurn {
        submission_id: None,
        source_runtime_id: "synthetic".into(),
        conversation_id: CONVERSATION.into(),
        target_runtime_id: "synthetic".into(),
        selection: None,
        turn: turn("hold echo for queue", Some("high")),
    });
    fixture.snapshot_when(|snapshot| snapshot.run_state == RunState::Running);
    let edit = |operation| {
        fixture.execute(Command::EditSendQueue {
            submission_id: None,
            runtime_id: "synthetic".into(),
            conversation_id: CONVERSATION.into(),
            operation,
        })
    };
    let Response::EditSendQueue(result) = edit(SendQueueOperation::Add {
        source_runtime_id: "synthetic".into(),
        target_runtime_id: "synthetic".into(),
        selection: None,
        turn: turn("queued before echo", chosen_effort),
    }) else {
        panic!("expected queue response");
    };
    let accepted = result.snapshot.unwrap().follow_up.queue.remove(0);
    assert_eq!(
        accepted.edit_context.unwrap().effort.as_deref(),
        chosen_effort
    );
    edit(SendQueueOperation::Edit {
        id: accepted.id,
        text: "queued and edited before echo".into(),
    });
    fixture.root.write("release-first-turn", "");
    fixture.snapshot_when(|snapshot| {
        snapshot.run_state == RunState::Idle && snapshot.transcript_turns.len() == 3
    });
    let wire = fixture.root.read("turns.jsonl");
    let starts: Vec<Value> = wire
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(starts.len(), 2);
    assert_eq!(starts[0]["params"]["effort"], "high");
    assert_eq!(starts[1]["params"]["effort"], dispatched_effort);
    assert_eq!(
        starts[1]["params"]["input"][0]["text"],
        "queued and edited before echo"
    );
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.service.close(true);
    }
}

#[test]
fn send_turn_resumes_after_its_worktree_is_removed_and_binds_settings_to_the_new_echo() {
    let fixture = Fixture::new();
    let cwd = fixture.root.dir("worktree");
    fixture.root.write("saved-cwd", cwd.to_str().unwrap());
    let before = fixture.snapshot_when(|s| s.actions.can_send);
    assert_eq!(before.conversation.cwd.as_deref(), cwd.to_str());
    fs::remove_dir(&cwd).unwrap();
    let [prior] = before.transcript_turns.as_slice() else {
        panic!("expected a historical turn")
    };
    let selection = Some(ModelSelection::Native {
        provider_id: Some("openai".into()),
        model_id: "synthetic-model".into(),
    });
    let Response::SendTurn(result) = fixture.execute(Command::SendTurn {
        submission_id: None,
        source_runtime_id: "synthetic".into(),
        target_runtime_id: "synthetic".into(),
        conversation_id: CONVERSATION.into(),
        selection: selection.clone(),
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: NEW_TEXT.into(),
            effort: Some("high".into()),
            permission_mode: Some("read-only".into()),
            attachments: vec![],
        },
    }) else {
        panic!("expected a send response")
    };
    assert_eq!(result.submission_receipt, Some(SubmissionReceipt::Sending));

    let settled =
        |s: &DeliveredSnapshot| s.run_state == RunState::Idle && s.transcript_turns.len() >= 2;
    let after = result
        .snapshot
        .filter(settled)
        .unwrap_or_else(|| fixture.snapshot_when(settled));
    assert_eq!(after.conversation.id, CONVERSATION);
    assert_eq!(after.conversation.cwd.as_deref(), cwd.to_str());
    let users: Vec<_> = after
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .collect();
    let [old, new] = users.as_slice() else {
        panic!("expected exactly two user messages: {users:?}")
    };
    assert_eq!(old.id, prior.user_message_id);
    assert_eq!(new.id, "new-user", "expected the native user echo");
    assert_eq!(
        old.blocks,
        [DeliveredBlock::Text {
            text: "old question".into()
        }]
    );
    assert_eq!(
        new.blocks,
        [DeliveredBlock::Text {
            text: NEW_TEXT.into()
        }]
    );
    let [first, second] = after.transcript_turns.as_slice() else {
        panic!("expected two transcript turns")
    };
    assert_eq!(first.user_message_id, old.id);
    assert_eq!(first.settings, prior.settings);
    assert_eq!(second.user_message_id, new.id);
    let settings = second.settings.as_ref().expect("new turn request settings");
    assert_eq!(settings.model_selection, selection);
    assert_eq!(settings.effort.as_deref(), Some("high"));
    assert_eq!(settings.permission_mode.as_deref(), Some("read-only"));

    let wire = fs::read_to_string(fixture.root.join("turns.jsonl")).unwrap();
    let turns: Vec<Value> = wire
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let [record] = turns.as_slice() else {
        panic!("expected one turn/start: {wire}")
    };
    let params = &record["params"];
    assert_eq!(params["threadId"], "abcd");
    assert_eq!(params["input"], json!([{"type": "text", "text": NEW_TEXT}]));
    assert_eq!(params["model"], "synthetic-model");
    assert_eq!(params["effort"], "high");
    assert_eq!(params["sandboxPolicy"]["type"], "readOnly");
}

#[test]
fn side_chat_with_removed_worktree_delivers_reply_through_snapshot_polling() {
    let fixture = Fixture::new();
    fs::write(
        fixture.root.join("cohub_history.mjs"),
        include_str!("../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    fixture.execute(Command::UpsertRuntime {
        runtime: RuntimeInstance {
            id: "cohub-1".into(),
            name: "Side chat matrix account".into(),
            enabled: true,
            type_id: RuntimeKind::Cohub,
            gateway_id: "default".into(),
            settings: BTreeMap::from([
                ("binary".into(), "/usr/bin/false".into()),
                (
                    "nodeBinary".into(),
                    fixture
                        .root
                        .executable("cohub-python-node", velune_test_support::COHUB_PYTHON_NODE)
                        .to_string_lossy()
                        .into_owned(),
                ),
                (
                    "agentDir".into(),
                    fixture.root.to_string_lossy().into_owned(),
                ),
            ]),
        },
    });
    fixture.execute(Command::ReadConfiguration);
    let Response::DiscoverAgentHarnesses(mut candidates) =
        fixture.execute(Command::DiscoverAgentHarnesses {
            runtime_id: "cohub-1@rt-9".into(),
        })
    else {
        panic!("expected a synthetic Harness");
    };
    let harness = candidates.remove(0).harness;
    assert_eq!(harness.id, "cohub-1#claude@rt-9");
    fixture.execute(Command::UpsertAgentHarness { harness });
    let cwd = fixture.root.join("removed-worktree");
    fixture.root.write("saved-cwd", cwd.to_str().unwrap());
    let parent = fixture.snapshot_when(|snapshot| snapshot.actions.can_send);
    assert_eq!(parent.conversation.cwd.as_deref(), cwd.to_str());
    let Response::OpenSideChat(result) = fixture.execute(Command::OpenSideChat {
        runtime_id: "synthetic".into(),
        conversation_id: CONVERSATION.into(),
        selection: None,
        effort: None,
        permission_mode: None,
    }) else {
        panic!("expected a side chat response")
    };
    let opened = result.snapshot.unwrap();
    let side_id = opened.conversation.id;
    assert_ne!(side_id, CONVERSATION);
    assert!(opened.messages.is_empty());
    let listed = || {
        let Response::ReadConversationActivity(activity) =
            fixture.execute(Command::ReadConversationActivity { since: 0 })
        else {
            unreachable!()
        };
        assert!(
            activity
                .sessions
                .iter()
                .all(|item| item.conversation_id != side_id)
        );
        activity.side_chats
    };
    assert!(listed().is_empty());
    for address in [
        "cohub-1#claude@rt-9",
        "unknown-side-chat-agent",
        "cohub-1#claude@rt-old",
    ] {
        let Err(error) = fixture.service.execute(
            ClientViewId("sender".into()),
            Command::SendSideChat {
                submission_id: None,
                side_chat_id: side_id.clone(),
                target_runtime_id: address.into(),
                selection: None,
                turn: ComposedTurn {
                    ignore_daily_limit: false,
                    text: "side question".into(),
                    effort: None,
                    permission_mode: None,
                    attachments: vec![],
                },
            },
        ) else {
            panic!("side chat accepted an unsupported target: {address}");
        };
        match address {
            "cohub-1#claude@rt-9" => assert!(
                error.message.contains("Claude Code（Cohub Test Space）")
                    && error.message.contains("需要 Velune 配置的运行时"),
                "{error}"
            ),
            "unknown-side-chat-agent" => assert!(
                error
                    .message
                    .ends_with("（代理地址：unknown-side-chat-agent）"),
                "{error}"
            ),
            _ => assert_eq!(error.code, "cohub_registration_mismatch"),
        }
    }

    let ask = |submission_id: &str| Command::SendSideChat {
        submission_id: Some(submission_id.into()),
        side_chat_id: side_id.clone(),
        target_runtime_id: "synthetic".into(),
        selection: None,
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: "side question".into(),
            effort: None,
            permission_mode: None,
            attachments: vec![],
        },
    };
    let conclusion = |submission_id: &str| {
        let Response::ManageComposerInputs(update) =
            fixture.execute(Command::ManageComposerInputs {
                operation: ComposerInputOperation::QuerySubmission {
                    submission_id: submission_id.into(),
                    original: None,
                },
            })
        else {
            panic!("expected a submission receipt")
        };
        update.submission.unwrap().status
    };
    // A client that gave up waiting asks first; the question arriving late must not run.
    let late = composer_submission_id("00000000-0000-4000-8000-0000000000a1".into());
    assert_eq!(conclusion(&late), ComposerSubmissionStatus::NotSent);
    let Err(error) = fixture
        .service
        .execute(ClientViewId("test".into()), ask(&late))
    else {
        panic!("a sealed side chat question was sent")
    };
    assert_eq!(error.code, "submission_not_dispatched");

    let submission = composer_submission_id("00000000-0000-4000-8000-0000000000a2".into());
    let Response::SendSideChat(result) = fixture.execute(ask(&submission)) else {
        panic!("expected a side chat send response")
    };
    assert_eq!(conclusion(&submission), ComposerSubmissionStatus::Accepted);
    let Err(error) = fixture
        .service
        .execute(ClientViewId("test".into()), ask(&submission))
    else {
        panic!("the same side chat question was sent twice")
    };
    assert_eq!(error.code, "message_delivery_accepted");
    let sent = result.snapshot.unwrap();
    assert!(!sent.actions.can_send);

    let runtime_id = sent.conversation.runtime_id;
    let poll = |since| {
        let Response::ReadSnapshotUpdate(update) = fixture.execute(Command::ReadSnapshotUpdate {
            runtime_id: runtime_id.clone(),
            conversation_id: side_id.clone(),
            since,
        }) else {
            panic!("expected a side chat update")
        };
        update
    };
    assert!(!matches!(poll(sent.cursor), SnapshotUpdate::Absent));
    let other = |command| {
        fixture
            .service
            .execute(ClientViewId("tablet".into()), command)
            .unwrap()
    };
    let reopen = || {
        let Response::OpenSideChat(result) = other(Command::OpenSideChat {
            runtime_id: "synthetic".into(),
            conversation_id: CONVERSATION.into(),
            selection: None,
            effort: None,
            permission_mode: None,
        }) else {
            unreachable!()
        };
        result.snapshot.unwrap()
    };
    let joined = reopen();
    assert_eq!(joined.conversation.id, side_id);
    assert!(!joined.actions.can_send);
    assert_eq!(listed().len(), 1);
    assert_eq!(listed()[0].parent_conversation_id, CONVERSATION);
    assert!(!listed()[0].unread);
    other(Command::ReleaseView);
    fs::write(fixture.root.join("release-side-reply"), "").unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let settled = loop {
        if let SnapshotUpdate::Changed { snapshot } = poll(sent.cursor)
            && snapshot.run_state == RunState::Idle
        {
            break snapshot;
        }
        assert!(Instant::now() < deadline, "side chat did not settle");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(settled.conversation.id, side_id);
    assert!(settled.actions.can_send);
    assert!(settled.messages.iter().any(|message| {
        message.role == MessageRole::Assistant
            && message.blocks
                == [DeliveredBlock::Text {
                    text: "side answer".into(),
                }]
    }));
    assert!(matches!(poll(settled.cursor), SnapshotUpdate::Unchanged));
    assert!(listed()[0].unread);
    assert_eq!(listed()[0].first_question, "side question");
    assert_eq!(reopen().message_ids, settled.message_ids);
    other(Command::SetObservedConversations {
        conversations: vec![velune_application_api::ObservedConversation {
            runtime_id: runtime_id.clone(),
            conversation_id: side_id.clone(),
        }],
    });
    assert!(!listed()[0].unread);
    other(Command::ReleaseView);
    assert_eq!(listed().len(), 1);
    let Response::ReadSnapshot(result) = fixture.execute(Command::ReadSnapshot {
        runtime_id,
        conversation_id: side_id.clone(),
    }) else {
        panic!("expected a full side chat snapshot")
    };
    assert_eq!(result.snapshot.unwrap().message_ids, settled.message_ids);
    other(Command::CloseSideChat {
        side_chat_id: side_id.clone(),
    });
    assert!(listed().is_empty());
    assert_ne!(reopen().conversation.id, side_id);
    assert_eq!(
        fixture
            .snapshot_when(|snapshot| snapshot.actions.can_send)
            .messages,
        parent.messages
    );
}
