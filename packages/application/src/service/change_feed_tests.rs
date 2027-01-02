use super::*;
use crate::{DeliveredBlock, IndexedDirectory, SnapshotUpdate};
use serde_json::json;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use velune_application_api::{ConversationWatch, HarnessExecutableHealth};
use velune_test_support::TempRoot;

const NATIVE: &str = "00000000-0000-4000-8000-0000000000a1";
const APPENDED_TEXT: &str = "外部历史追加";

fn upsert(app: &ApplicationService, view: &ClientViewId, home: &Path, id: &str) {
    let agent_dir = home.join("claude");
    app.execute(
        view.clone(),
        Command::UpsertRuntimeWithExecution {
            runtime: serde_json::from_value(json!({
                "id": id, "name": id, "enabled": true,
                "typeId": "claude-code-2.1", "gatewayId": "default",
                "settings": { "binary": home.join("unused-claude"), "agentDir": agent_dir },
            }))
            .unwrap(),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: home.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        },
    )
    .unwrap();
}

#[cfg(unix)]
fn path_alias(root: &Path) -> PathBuf {
    let alias = root.join("alias");
    std::os::unix::fs::symlink(root, &alias).unwrap();
    alias
}

#[cfg(windows)]
fn path_alias(root: &Path) -> PathBuf {
    // Cargo's temporary fixture uses a verbatim path. Configure the native
    // runtime with the ordinary drive path a Windows user would enter.
    let absolute = root.to_str().unwrap();
    PathBuf::from(absolute.strip_prefix(r"\\?\").unwrap())
}

#[test]
#[ignore = "child process of the native history notification test"]
fn append_native_history_record() {
    let path = std::env::var_os("VELUNE_TEST_HISTORY_PATH").unwrap();
    let record = std::env::var("VELUNE_TEST_HISTORY_RECORD").unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(path)
        .unwrap()
        .write_all(record.as_bytes())
        .unwrap();
}

#[test]
fn mark_read_without_displayed_activity_cannot_clear_unseen_claude_message() {
    const T0: i64 = 1_767_225_600_000;
    const T1: i64 = 1_767_312_000_000;
    let root = TempRoot::new("mark-read-evidence");
    let (repository, _) = crate::repository::Repository::open(&root).unwrap();
    repository
        .store_conversation_organization(&crate::config::ConversationOrganization::default())
        .unwrap();
    drop(repository);

    let app = ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let reader = ClientViewId("displayed-transcript".into());
    let browser = ClientViewId("independent-directory".into());
    crate::service::test_list_every_origin(&app, &browser);
    upsert(&app, &browser, &root, "claude");
    let id = format!("claude:{NATIVE}");
    let record = |uuid: &str, parent: Option<&str>, time: &str, text: &str| {
        json!({
            "uuid": uuid, "parentUuid": parent, "sessionId": NATIVE, "cwd": "/synthetic/project",
            "type": "user", "entrypoint": "cli", "timestamp": time,
            "message": {"role": "user", "content": text},
        })
    };
    let transcript = root.write(
        format!("claude/projects/-synthetic-project/{NATIVE}.jsonl"),
        format!(
            "{}\n",
            record("user-1", None, "2026-01-01T00:00:00Z", "visible T0")
        ),
    );
    let directory_in = |view: &ClientViewId| {
        let Response::ReadConfiguration(page) = app
            .execute(view.clone(), Command::ReadConfiguration)
            .unwrap()
        else {
            panic!("expected a refreshed directory");
        };
        page.conversations
            .into_iter()
            .find(|row| row.conversation.id == id)
            .unwrap()
    };
    let directory = || directory_in(&browser);
    assert_eq!(directory().conversation.updated_at_unix_ms, Some(T0));
    assert_eq!(
        directory_in(&reader).conversation.updated_at_unix_ms,
        Some(T0)
    );

    let Response::ReadConversation(crate::SnapshotResult {
        snapshot: Some(shown),
        ..
    }) = app
        .execute(
            reader.clone(),
            Command::ReadConversation {
                runtime_id: "claude".into(),
                conversation_id: id.clone(),
            },
        )
        .unwrap()
    else {
        panic!("expected the initial transcript");
    };
    assert_eq!(shown.conversation.updated_at_unix_ms, Some(T0));
    assert!(shown.conversation.native_read_state.is_none());
    assert_eq!(shown.message_ids.len(), 1);
    assert!(
        shown
            .messages
            .iter()
            .flat_map(|message| &message.blocks)
            .any(|block| matches!(block, DeliveredBlock::Text { text } if text == "visible T0"))
    );

    // Refresh only the directory. The reader keeps its original transcript, with no watch.
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap(),
        "{}",
        record(
            "user-2",
            Some("user-1"),
            "2026-01-02T00:00:00Z",
            APPENDED_TEXT
        )
    )
    .unwrap();
    let indexed = directory();
    assert_eq!(indexed.conversation.updated_at_unix_ms, Some(T1));
    assert!(indexed.unread && indexed.conversation.native_read_state.is_none());
    let persisted_seen = || {
        let document: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("conversation-organization.json")).unwrap())
                .unwrap();
        let organization: crate::config::ConversationOrganization =
            serde_json::from_value(document["organization"].clone()).unwrap();
        organization
            .conversations
            .into_iter()
            .find(|marks| marks.conversation_id == id)
            .and_then(|marks| marks.seen_activity_unix_ms)
    };
    let mark_read = |displayed_content_version| {
        app.execute(
            reader.clone(),
            Command::OrganizeConversations {
                conversations: vec![crate::ConversationReference {
                    runtime_id: shown.conversation.runtime_id.clone(),
                    conversation_id: shown.conversation.id.clone(),
                    native_read_state: shown.conversation.native_read_state.clone(),
                    displayed_activity_unix_ms: None,
                    displayed_content_version,
                }],
                change: crate::ConversationOrganizationChange::MarkRead,
            },
        )
        .err()
        .map(|failure| failure.class())
    };

    let stale = mark_read(shown.conversation.content_version.clone());
    assert_eq!(stale, None);
    assert!(directory().unread);
    assert_eq!(persisted_seen(), Some(T0));

    let other_native = "00000000-0000-4000-8000-0000000000a2";
    let other_id = format!("claude:{other_native}");
    let mut other = record(
        "other-user",
        None,
        "2026-01-01T00:00:00Z",
        "other conversation",
    );
    other["sessionId"] = json!(other_native);
    root.write(
        format!("claude/projects/-synthetic-project/{other_native}.jsonl"),
        format!("{other}\n"),
    );
    directory();
    let batch = app.execute(
        browser.clone(),
        Command::OrganizeConversations {
            conversations: vec![
                crate::ConversationReference {
                    runtime_id: "claude".into(),
                    conversation_id: other_id.clone(),
                    native_read_state: None,
                    displayed_activity_unix_ms: Some(T0),
                    displayed_content_version: None,
                },
                crate::ConversationReference {
                    runtime_id: "claude".into(),
                    conversation_id: id.clone(),
                    native_read_state: None,
                    displayed_activity_unix_ms: Some(T0),
                    displayed_content_version: None,
                },
            ],
            change: crate::ConversationOrganizationChange::MarkRead,
        },
    );
    assert_eq!(batch.err().map(|failure| failure.class()), None);
    let Response::ReadConfiguration(after_batch) = app
        .execute(browser.clone(), Command::ReadConfiguration)
        .unwrap()
    else {
        panic!("expected a directory after the batch");
    };
    assert!(
        after_batch
            .conversations
            .iter()
            .any(|row| row.conversation.id == other_id && !row.unread)
    );
    assert!(
        after_batch
            .conversations
            .iter()
            .any(|row| row.conversation.id == id && row.unread)
    );

    // The baseline Mac sends both evidence fields absent for this local read state.
    let missing = mark_read(None);
    let unread = directory().unread;
    let seen = persisted_seen();

    let Response::OpenConversation(crate::SnapshotResult {
        snapshot: Some(current),
        ..
    }) = app
        .execute(
            reader.clone(),
            Command::OpenConversation {
                runtime_id: "claude".into(),
                conversation_id: id.clone(),
            },
        )
        .unwrap()
    else {
        panic!("expected the refreshed transcript");
    };
    assert_eq!(current.conversation.updated_at_unix_ms, Some(T1));
    assert_eq!(current.message_ids.len(), 2);
    assert_eq!(
        mark_read(current.conversation.content_version.clone()),
        None
    );
    assert!(!directory().unread);
    assert_eq!(persisted_seen(), Some(T1));
    for internal in [
        json!({"type":"api-request","timestamp":"2026-01-03T00:00:00Z"}),
        json!({"type":"host-row","timestamp":"2026-01-04T00:00:00Z"}),
        json!({"type":"system","subtype":"away_summary","timestamp":"2026-01-05T00:00:00Z"}),
    ] {
        writeln!(
            fs::OpenOptions::new()
                .append(true)
                .open(&transcript)
                .unwrap(),
            "{internal}"
        )
        .unwrap();
    }
    let after_internal = directory();
    assert_eq!(
        after_internal.conversation.content_version,
        current.conversation.content_version
    );
    assert!(!after_internal.unread);

    app.close(false).unwrap();
    assert_eq!(
        (missing, unread, seen),
        (Some(crate::FailureClass::Stale), true, Some(T0)),
        "displayed T0={T0}, indexed T1={T1}; explicit T0 returned {stale:?}; \
         without evidence expected (failure kind, directory unread, persisted seen)"
    );
}

#[cfg(unix)]
fn index_single_claude_row(
    root: &TempRoot,
    app: &ApplicationService,
    view: &ClientViewId,
) -> PathBuf {
    root.executable(
        "unused-claude",
        "#!/bin/sh\nprintf '2.1.286 (Claude Code)\\n'\n",
    );
    let transcript = root.write(
        format!("claude/projects/-synthetic-project/{NATIVE}.jsonl"),
        format!(
            "{}\n",
            json!({
                "uuid": "user-1", "sessionId": NATIVE, "cwd": "/synthetic/project",
                "type": "user", "entrypoint": "cli", "timestamp": "2026-01-01T00:00:00Z",
                "message": { "role": "user", "content": "synthetic first" },
            })
        ),
    );
    crate::service::test_list_every_origin(app, view);
    upsert(app, view, root, "claude");
    transcript
}

#[test]
#[cfg(unix)]
fn observation_directory_publishes_complete_empty_after_last_native_row_is_removed() {
    let root = TempRoot::new("directory-complete-empty");
    let app = ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("directory-observer".into());
    let transcript = index_single_claude_row(&root, &app, &view);
    let execute = |command| {
        app.execute_checked(view.clone(), ExecutionContext::default(), command)
            .unwrap()
            .response
    };
    let read = || {
        let Response::ReadIndexedConversationDirectory(snapshot) =
            execute(Command::ReadIndexedConversationDirectory)
        else {
            panic!("expected an indexed directory response");
        };
        snapshot
    };
    let wait = |list, wait_ms| {
        let Response::AwaitChanges(notice) = execute(Command::AwaitChanges {
            list: Some(list),
            composer: None,
            conversations: Vec::new(),
            topics: Vec::new(),
            wait_ms,
        }) else {
            panic!("expected a list notice");
        };
        notice.list
    };

    let Response::ReadConfiguration(initial) = execute(Command::ReadConfiguration) else {
        panic!("expected a refreshed directory");
    };
    assert_eq!(initial.conversations.len(), 1);
    assert!(initial.history_failures.is_empty());
    assert!(
        matches!(read(), IndexedDirectory::Complete { snapshot } if snapshot.conversations.len() == 1)
    );
    let previous = wait(0, 1);
    fs::remove_file(transcript).unwrap();

    let mut token = previous;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut cleared = false;
    while Instant::now() < deadline {
        let next = wait(token, 500);
        if next == token {
            continue;
        }
        token = next;
        if let IndexedDirectory::Complete { snapshot: page } = read()
            && page.conversations.is_empty()
        {
            assert!(page.history_failures.is_empty());
            assert!(
                !page
                    .harness_executable_health
                    .as_ref()
                    .is_some_and(|health| {
                        health.values().any(|item| {
                            matches!(
                                item,
                                velune_application_api::HarnessExecutableHealth::Unavailable { .. }
                            )
                        })
                    })
            );
            cleared = true;
            break;
        }
    }
    app.close(false).unwrap();
    assert_ne!(
        token, previous,
        "the filesystem deletion publishes a list change"
    );
    assert!(
        cleared,
        "the wire must publish a complete empty directory on the list change"
    );
}

#[test]
#[cfg(unix)]
fn observation_directory_h03_gate_for_project_only_updates() {
    let root = TempRoot::new("directory-h03");
    let app = ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let writer = ClientViewId("project-writer".into());
    let reader = ClientViewId("project-observer".into());
    index_single_claude_row(&root, &app, &writer);

    let execute = |command| {
        app.execute_checked(reader.clone(), ExecutionContext::default(), command)
            .unwrap()
            .response
    };
    let read = || {
        let Response::ReadIndexedConversationDirectory(IndexedDirectory::Complete {
            snapshot: page,
        }) = execute(Command::ReadIndexedConversationDirectory)
        else {
            panic!("expected a published directory");
        };
        page
    };
    let wait = |token| {
        let Response::AwaitChanges(notice) = execute(Command::AwaitChanges {
            list: Some(token),
            composer: None,
            conversations: Vec::new(),
            topics: Vec::new(),
            wait_ms: 2_000,
        }) else {
            panic!("expected a list notice");
        };
        notice.list
    };
    let Response::ReadConfiguration(initial) = execute(Command::ReadConfiguration) else {
        panic!("expected a refreshed directory");
    };
    assert_eq!(initial.conversations.len(), 1);
    // Directory refresh can finish before the background executable probe.
    assert!(
        velune_test_support::wait_until(Duration::from_secs(5), || {
            let Response::ReadHarnessExecutableHealth(health) =
                execute(Command::ReadHarnessExecutableHealth)
            else {
                panic!("expected executable health");
            };
            matches!(
                health.get("claude"),
                Some(HarnessExecutableHealth::Available { .. })
            )
        }),
        "expected the synthetic Claude executable to be healthy before changing projects"
    );
    let previous = wait(0);
    let before = read();
    app.execute(
        writer.clone(),
        Command::ManageProjectLibrary {
            operation: velune_application_api::ProjectLibraryOperation::Edit {
                revision: 0,
                edit: velune_application_api::ProjectLibraryEdit::Create {
                    name: "H03 probe".into(),
                    location: None,
                    match_clues: false,
                },
            },
        },
    )
    .unwrap();
    let token = wait(previous);
    let after = read();
    assert_ne!(token, previous);
    assert_ne!(
        json!(before.conversation_projects),
        json!(after.conversation_projects)
    );
    assert_eq!(json!(before.conversations), json!(after.conversations));
    assert_eq!(
        json!(before.conversation_groups),
        json!(after.conversation_groups)
    );
    assert_eq!(
        json!(before.harness_executable_health),
        json!(after.harness_executable_health)
    );
    assert_eq!(
        json!(before.history_failures),
        json!(after.history_failures)
    );

    let preferences = crate::config::ConversationBrowserPreferences {
        attention_first: !after.conversation_browser_preferences.attention_first,
        ..after.conversation_browser_preferences.clone()
    };
    app.submit(
        ClientView::Isolated(writer),
        Command::SetConversationBrowserPreferences { preferences },
        None,
    )
    .unwrap();
    assert_eq!(
        read().conversation_browser_preferences,
        after.conversation_browser_preferences
    );
    app.close(false).unwrap();
}

#[test]
fn await_changes_answers_list_and_watched_conversation_changes() {
    let root = TempRoot::new("change-feed");
    let app = ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("feed-tab".into());
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let project = workspace
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let projects = root.join("claude").join("projects").join(&project);
    fs::create_dir_all(&projects).unwrap();
    let transcript = projects.join(format!("{NATIVE}.jsonl"));
    let record = |uuid: &str, parent: Option<&str>, text: &str| {
        format!(
            "{}\n",
            json!({
                "uuid": uuid, "parentUuid": parent, "sessionId": NATIVE, "cwd": workspace,
                "type": "user", "entrypoint": "cli", "timestamp": if parent.is_some() { "2026-01-02T00:00:00Z" } else { "2026-01-01T00:00:00Z" },
                "message": { "role": "user", "content": text },
            })
        )
    };
    fs::write(&transcript, record("user-1", None, "synthetic first")).unwrap();
    let alias = path_alias(&root);
    upsert(&app, &view, &alias, "claude");

    // The first executable probe can publish a list change independently of history.
    assert!(velune_test_support::wait_until(
        Duration::from_secs(5),
        || {
            let Response::ReadHarnessExecutableHealth(health) = app
                .execute(view.clone(), Command::ReadHarnessExecutableHealth)
                .unwrap()
            else {
                panic!("expected executable health");
            };
            matches!(
                health.get("claude"),
                Some(HarnessExecutableHealth::Unavailable {
                    reason: velune_application_api::ExecutableFailure::PinnedPathMissing { .. },
                    ..
                })
            )
        }
    ));

    let queue_wait = |list, composer, conversations, wait_ms| {
        let (reply, receive) = mpsc::channel();
        app.sender
            .send(Job::Execute(CommandRequest {
                view: ClientView::Primary(view.clone()),
                context: None,
                command: Box::new(Command::AwaitChanges {
                    list,
                    composer,
                    conversations,
                    topics: Vec::new(),
                    wait_ms,
                }),
                cancellation: None,
                queued_at: Instant::now(),
                history_completion: app.sender.clone(),
                dispatch: tracing::dispatcher::get_default(Clone::clone),
                span: tracing::Span::current(),
                reply: reply.into(),
            }))
            .unwrap();
        receive
    };
    let notice = |receive: mpsc::Receiver<Result<ApplicationReply, Failure>>| {
        let Response::AwaitChanges(notice) = receive
            .recv_timeout(Duration::from_secs(30))
            .unwrap()
            .unwrap()
            .response
        else {
            panic!("AwaitChanges answers with a notice");
        };
        notice
    };

    let current = notice(queue_wait(Some(0), None, Vec::new(), 0));
    let token = current.list;
    let idle = notice(queue_wait(Some(token), None, Vec::new(), 0));
    assert_eq!(idle.list, token);
    assert!(idle.conversations.is_empty());

    let stale = notice(queue_wait(
        None,
        Some(idle.composer.wrapping_add(1)),
        Vec::new(),
        0,
    ));
    assert_eq!(stale.composer, idle.composer);
    let unchanged = notice(queue_wait(None, Some(idle.composer), Vec::new(), 0));
    assert_eq!(unchanged.composer, idle.composer);

    let waiting = queue_wait(Some(token), None, Vec::new(), 10_000);
    app.shutdown_impact().unwrap();
    assert!(matches!(waiting.try_recv(), Err(mpsc::TryRecvError::Empty)));
    upsert(&app, &view, &root, "claude-second");
    assert_ne!(notice(waiting).list, token);
    app.execute(
        view.clone(),
        Command::DeleteRuntime {
            id: "claude-second".into(),
        },
    )
    .unwrap();

    let id = format!("claude:{NATIVE}");
    let Response::ReadConversation(crate::SnapshotResult {
        snapshot: Some(opened),
        ..
    }) = app
        .execute(
            view.clone(),
            Command::ReadConversation {
                runtime_id: "claude".into(),
                conversation_id: id.clone(),
            },
        )
        .unwrap()
    else {
        panic!("the synthetic conversation opens");
    };
    let watch = ConversationWatch {
        observation_cursor: 0,
        runtime_id: "claude".into(),
        conversation_id: id.clone(),
        since: opened.cursor,
    };
    let Response::ReadConfiguration(before) = app
        .execute(view.clone(), Command::ReadConfiguration)
        .unwrap()
    else {
        panic!("initial list");
    };
    assert!(before.history_failures.is_empty());
    assert!(matches!(
        before
            .harness_executable_health
            .as_ref()
            .and_then(|health| health.get("claude")),
        Some(
            velune_application_api::HarnessExecutableHealth::Unavailable {
                reason: velune_application_api::ExecutableFailure::PinnedPathMissing { .. },
                ..
            }
        )
    ));
    let row_timestamp = |snapshot: crate::ConfigurationSnapshot| {
        snapshot
            .conversations
            .into_iter()
            .find(|row| row.conversation.id == id)
            .map(|row| row.conversation.updated_at_unix_ms)
    };
    let before = row_timestamp(before).expect("watched conversation is initially listed");
    let current = notice(queue_wait(Some(0), None, Vec::new(), 0));
    let quiet = notice(queue_wait(None, None, vec![watch.clone()], 0));
    assert!(quiet.conversations.is_empty());

    let change = {
        let waiting = queue_wait(None, None, vec![watch.clone()], 10_000);
        app.shutdown_impact().unwrap();
        assert!(matches!(waiting.try_recv(), Err(mpsc::TryRecvError::Empty)));
        let status = velune_process::command(std::env::current_exe().unwrap())
            .args([
                "--exact",
                concat!(module_path!(), "::append_native_history_record")
                    .split_once("::")
                    .unwrap()
                    .1,
                "--ignored",
            ])
            .env("VELUNE_TEST_HISTORY_PATH", &transcript)
            .env(
                "VELUNE_TEST_HISTORY_RECORD",
                record("user-2", Some("user-1"), APPENDED_TEXT),
            )
            .status()
            .unwrap();
        assert!(status.success());
        notice(waiting)
            .conversations
            .into_iter()
            .next()
            .expect("file event must wake the parked watch")
    };
    assert_eq!(change.conversation_id, id);
    let SnapshotUpdate::Changed { snapshot } = change.update else {
        panic!("the change carries the update");
    };
    assert_eq!(snapshot.base, Some(opened.cursor));
    assert_eq!(snapshot.message_ids.len(), opened.message_ids.len() + 1);
    assert!(
        snapshot
            .messages
            .iter()
            .flat_map(|message| &message.blocks)
            .any(|block| matches!(block, DeliveredBlock::Text { text } if text == APPENDED_TEXT))
    );
    let mut token = current.list;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let notice = notice(queue_wait(Some(token), None, Vec::new(), 1500));
        if notice.list != token {
            token = notice.list;
            if let Response::ReadIndexedConversationDirectory(IndexedDirectory::Complete {
                snapshot: ready,
            }) = app
                .execute(view.clone(), Command::ReadIndexedConversationDirectory)
                .unwrap()
                && row_timestamp(ready).is_some_and(|updated| updated != before)
            {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "file event must also publish a refreshed list row"
        );
    }

    let many = vec![watch; velune_application_api::MAX_WATCHED_CONVERSATIONS + 1];
    assert!(
        app.execute(
            view.clone(),
            Command::AwaitChanges {
                list: None,
                composer: None,
                conversations: many,
                topics: Vec::new(),
                wait_ms: 100,
            },
        )
        .is_err()
    );
    app.close(false).unwrap();
}

#[path = "change_feed_tests/segments.rs"]
mod segments;
