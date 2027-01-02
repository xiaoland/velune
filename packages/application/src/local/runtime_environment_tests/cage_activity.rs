use super::*;
use crate::{
    config::{ConversationBrowserGrouping, ConversationGroupKey, ConversationStatusGroup},
    conversation::RunState,
};
use std::time::{Duration, Instant};

fn fixture_cage(root: &TempRoot) -> String {
    fs::create_dir(root.path().join("guest-bin")).unwrap();
    fs::create_dir(root.path().join("guest-home")).unwrap();
    mock_program(
        root,
        "guest-bin/python3",
        r#"set -eu
if [ "$#" -ge 3 ] && [ "$1" = -c ]; then
    if [ "$#" -eq 5 ] && [ -f "$VELUNE_FIXTURE_PROC/offline" ]; then
        exit 71
    fi
    exec "$VELUNE_FIXTURE_PYTHON" -c 'import json, sys
from pathlib import Path
module = {"__name__": "fixture"}
exec(sys.argv[1], module)
print(json.dumps(module["running_sessions"](Path(sys.argv[2]), Path(sys.argv[3]))))' "$2" "$3" "$VELUNE_FIXTURE_PROC"
fi
exec "$VELUNE_FIXTURE_PYTHON" "$@"
"#,
    );
    mock_program(
        root,
        "cage",
        r#"set -eu
here=${0%/*}
case "$*" in
    start*|stop*|restart*|*--repair*|'agent call environment.'*|'agent call service.start'*)
        printf '%s\n' "$*" >> "$here/unexpected-cage-operation"
        exit 65
        ;;
    'agent capabilities')
        printf '%s\n' '{"protocol":1,"status":"completed","data":{"operations":[{"name":"status","mutates":false}]}}'
        ;;
    'agent call status')
        printf '%s\n' '{"protocol":1,"status":"completed","data":{"ready":true,"vm_running":true,"network_open":true}}'
        ;;
    'run --workdir / python3 -c '*)
        shift 3
        here=${0%/*}
        if [ -f "$here/share-unmounted" ]; then
            printf '.\n' >> "$here/unmounted-calls"
            printf '%s\n' 'Cage guest is running (code share.unmounted)' >&2
            exit 1
        fi
        if [ -f "$here/unavailable" ]; then
            exit 71
        fi
        VELUNE_FIXTURE_PYTHON=$(command -v python3)
        VELUNE_FIXTURE_PROC="$here/proc"
        HOME="$here/guest-home"
        export VELUNE_FIXTURE_PYTHON VELUNE_FIXTURE_PROC HOME
        PATH="$here/guest-bin:$PATH"
        export PATH
        exec "$@"
        ;;
    *) exit 64 ;;
esac
"#,
    )
}

fn process_record(root: &TempRoot, account: &Path, pid: u32) -> PathBuf {
    let process = root.path().join("proc").join(pid.to_string());
    fs::create_dir_all(&process).unwrap();
    fs::write(process.join("comm"), "claude\n").unwrap();
    let mut environment = format!("CLAUDE_CONFIG_DIR={}", account.display()).into_bytes();
    environment.push(0);
    fs::write(process.join("environ"), environment).unwrap();
    fs::write(
        process.join("stat"),
        format!("{pid} (claude) S{} 100", " 0".repeat(18)),
    )
    .unwrap();
    let sessions = account.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    sessions.join(format!("{pid}.json"))
}

fn status(record: &Path, pid: u32, session_id: &str, state: &str, start: &str) {
    fs::write(
        record,
        json!({"pid": pid, "sessionId": session_id, "status": state, "procStart": start})
            .to_string(),
    )
    .unwrap();
}

fn wait_for_scan(core: &mut CoreRuntime) {
    let timeout = Instant::now() + Duration::from_secs(12);
    loop {
        core.collect_external_turns();
        if core.cage_activity_scan_finished() {
            return;
        }
        assert!(
            Instant::now() < timeout,
            "Cage activity scan did not finish"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn configure_cage(root: &TempRoot, core: &mut CoreRuntime) -> AgentHarness {
    let mut cage = ssh_environment(root, "fixture-cage");
    cage.spec = RuntimeEnvironmentSpec::ClaudeCageLocal {
        cage_binary: fixture_cage(root),
        managed_home_root: Some(root.join("guest-homes").to_str().unwrap().into()),
        remote_resources_directory: Some(root.path().to_str().unwrap().into()),
    };
    core.upsert_agent_runtime(cage.clone()).unwrap();
    let harness = harness(
        "guest-claude",
        &cage.id,
        HarnessHomePolicy::Managed,
        root.join("claude").to_str().unwrap().into(),
    );
    core.upsert_agent_harness(harness.clone()).unwrap();
    harness
}

#[test]
fn a_recovered_idle_guest_repopulates_the_observed_directory_without_manual_refresh() {
    use crate::{
        ApplicationService, ClientViewId, Command, ExecutionContext, IndexedDirectory, Response,
    };
    let root = TempRoot::new("cage-list-recovery");
    let (runtime, id) = {
        let mut app = open(&root);
        let core = &mut app.runtime;
        core.apply_conversation_browser_preferences(
            crate::config::ConversationBrowserPreferences {
                ..Default::default()
            },
        )
        .unwrap();
        let harness = configure_cage(&root, core);
        let runtime = core.resolve_runtime_address(&harness.id);
        let home = core
            .history_source_context(runtime.configured_instance().unwrap())
            .unwrap()
            .agent_dir;
        let session_id = seed_claude_history(&home, root.path());
        let id = format!("{}:{session_id}", harness.id);
        (harness.id, id)
    };
    fs::create_dir_all(root.join("proc")).unwrap();
    let offline = root.join("share-unmounted");
    fs::write(&offline, "").unwrap();
    let app = ApplicationService::open(RuntimeOptions {
        home_directory: root.path().join("app"),
        resources_directory: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../agent-runtime/resources"),
    })
    .unwrap();
    // The first subscriber only wants the empty archive. A refresh based on
    // its window alone never reaches the active conversations on the phone.
    let desktop = ClientViewId("desktop-archive".into());
    app.execute(
        desktop.clone(),
        Command::ShowArchivedConversations { archived: true },
    )
    .unwrap();
    app.execute(
        desktop.clone(),
        Command::AwaitChanges {
            list: Some(0),
            composer: None,
            conversations: Vec::new(),
            topics: Vec::new(),
            wait_ms: 1,
        },
    )
    .unwrap();
    let view = ClientViewId("phone-active".into());
    let execute = |command| {
        app.execute_checked(view.clone(), ExecutionContext::default(), command)
            .unwrap()
            .response
    };
    let wait = |token, wait_ms| {
        let Response::AwaitChanges(notice) = execute(Command::AwaitChanges {
            list: Some(token),
            composer: None,
            conversations: Vec::new(),
            topics: Vec::new(),
            wait_ms,
        }) else {
            panic!("expected a list notice")
        };
        notice.list
    };
    let Response::ReadConfiguration(failed) = execute(Command::ReadConfiguration) else {
        panic!("expected a refreshed directory")
    };
    let failures: Vec<_> = failed
        .history_failures
        .iter()
        .filter(|failure| failure.runtime_id == runtime)
        .collect();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].failure.code, "share.unmounted", "{failures:?}");
    let search = || {
        let Response::SearchConversations(result) = execute(Command::SearchConversations {
            text: "synthetic".into(),
        }) else {
            panic!("expected search results")
        };
        result
    };
    let crate::SearchCoverage::Partial {
        failures, pending, ..
    } = search().coverage
    else {
        panic!("a disconnected share cannot certify an empty directory")
    };
    assert!(pending.is_empty(), "{pending:?}");
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].failure.code, "share.unmounted");
    let mut token = wait(0, 1);
    fs::remove_file(offline).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        let next = wait(token, 1000);
        if next == token {
            continue;
        }
        token = next;
        if let Response::ReadIndexedConversationDirectory(IndexedDirectory::Complete { snapshot }) =
            execute(Command::ReadIndexedConversationDirectory)
            && snapshot
                .conversations
                .iter()
                .any(|row| row.conversation.id == id)
        {
            assert!(snapshot.history_failures.is_empty());
            let recovered = search();
            assert!(matches!(
                recovered.coverage,
                crate::SearchCoverage::Complete { .. }
            ));
            assert!(
                recovered
                    .conversations
                    .iter()
                    .any(|row| row.conversation.id == id)
            );
            assert!(!root.join("unexpected-cage-operation").exists());
            let Response::ReadConfiguration(archived) = app
                .execute(desktop.clone(), Command::ReadConfiguration)
                .unwrap()
            else {
                panic!("the archive should still be available")
            };
            assert!(archived.shows_archived);
            assert!(archived.conversations.is_empty());
            return;
        }
    }
    panic!(
        "an idle guest recovered but no refreshed page was published, prior failure: {:?}",
        failed.history_failures
    );
}

#[test]
fn cage_share_outage_keeps_cached_sessions_and_reports_once_for_the_environment() {
    let root = TempRoot::new("cage-share-cached-history");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let first = configure_cage(&root, core);
    let second = harness(
        "other-guest-claude",
        "fixture-cage",
        HarnessHomePolicy::Managed,
        root.join("claude").to_str().unwrap().into(),
    );
    core.upsert_agent_harness(second.clone()).unwrap();
    let mut cached = Vec::new();
    for harness in [&first, &second] {
        let runtime = core.resolve_runtime_address(&harness.id);
        let home = core
            .history_source_context(runtime.configured_instance().unwrap())
            .unwrap()
            .agent_dir;
        for _ in 0..3 {
            cached.push((
                harness.id.clone(),
                format!("{}:{}", harness.id, seed_claude_history(&home, root.path())),
            ));
        }
    }
    let warm = core.list().unwrap();
    assert!(cached.iter().all(|(_, id)| {
        warm.conversations
            .iter()
            .any(|row| &row.conversation.id == id)
    }));
    let (runtime, id) = &cached[0];
    core.open_conversation(runtime, id).unwrap();
    let messages = core.delivery_snapshot().unwrap().messages.len();
    assert!(messages > 0);
    // Opening a transcript starts one activity probe per account. Finish both
    // before taking the share down so the counter measures post-outage reads.
    wait_for_scan(core);
    root.touch("share-unmounted");
    let failed = core.list().unwrap();
    let calls = root.read("unmounted-calls");
    assert!(calls.lines().count() < cached.len());
    for failed in [failed, core.list().unwrap()] {
        assert!(cached.iter().all(|(_, id)| {
            failed
                .conversations
                .iter()
                .any(|row| &row.conversation.id == id)
        }));
        assert_eq!(
            failed.history_failures.len(),
            1,
            "{:?}",
            failed.history_failures
        );
        assert_eq!(failed.history_failures[0].failure.code, "share.unmounted");
        assert!(failed.history_failures[0].conversation_id.is_none());
        let copy = failed.history_failures[0].user_facing.as_ref().unwrap();
        assert_eq!(
            copy.recovery,
            [velune_application_api::RecoveryAction::OpenSettings {
                target: "fixture-cage".into(),
            }]
        );
    }
    // Count reads here, without the service's concurrent recovery probes.
    let search = core.search_installed("synthetic", &[]).unwrap();
    let crate::SearchCoverage::Partial {
        failures, pending, ..
    } = search.coverage
    else {
        panic!("cached matches cannot certify an unavailable share")
    };
    assert!(pending.is_empty(), "{pending:?}");
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].failure.code, "share.unmounted");
    assert!(cached.iter().all(|(_, id)| {
        search
            .conversations
            .iter()
            .any(|row| &row.conversation.id == id)
    }));
    core.read_conversation(runtime, id).unwrap();
    assert_eq!(core.delivery_snapshot().unwrap().messages.len(), messages);
    assert_eq!(root.read("unmounted-calls"), calls);
    assert!(!root.join("unexpected-cage-operation").exists());
}

#[test]
fn cage_account_activity_moves_a_shared_history_between_review_and_running() {
    let root = TempRoot::new("cage-claude-active");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let harness = configure_cage(&root, core);
    let instance = core.resolve_runtime_address(&harness.id);
    let agent_dir = core
        .history_source_context(instance.configured_instance().unwrap())
        .unwrap()
        .agent_dir;
    let session_id = seed_claude_history(&agent_dir, root.path());
    let id = format!("{}:{session_id}", harness.id);
    let projects = agent_dir.join("projects");
    let project = fs::read_dir(&projects).unwrap().next().unwrap().unwrap();
    let transcript = format!("{session_id}.jsonl");
    let account = root.join("cage-account");
    let account_project = account.join("projects").join(project.file_name());
    fs::create_dir_all(&account_project).unwrap();
    fs::hard_link(
        project.path().join(&transcript),
        account_project.join(&transcript),
    )
    .unwrap();

    let record = process_record(&root, &account, 51);
    status(&record, 51, &session_id, "busy", "100");
    let stale = process_record(&root, &account, 52);
    status(&stale, 52, &session_id, "busy", "99");
    let unrelated = root.join("other-cage-account");
    let unrelated_project = unrelated.join("projects").join(project.file_name());
    fs::create_dir_all(&unrelated_project).unwrap();
    fs::copy(
        project.path().join(&transcript),
        unrelated_project.join(&transcript),
    )
    .unwrap();
    let unrelated_record = process_record(&root, &unrelated, 53);
    status(&unrelated_record, 53, &session_id, "busy", "100");

    core.conversation_browser_preferences.grouping = ConversationBrowserGrouping::Status;
    core.list().unwrap();
    let group = |core: &CoreRuntime| {
        core.cached_list()
            .conversations
            .into_iter()
            .find(|item| item.conversation.id == id)
            .unwrap()
            .group
    };
    assert_eq!(
        group(core),
        Some(ConversationGroupKey::Status {
            status: ConversationStatusGroup::Review
        })
    );
    core.open_conversation(&harness.id, &id).unwrap();
    core.conversation_activity(0);
    wait_for_scan(core);
    assert_eq!(
        group(core),
        Some(ConversationGroupKey::Status {
            status: ConversationStatusGroup::Running
        })
    );
    let snapshot = core.delivery_snapshot().unwrap();
    assert_eq!(snapshot.run_state, RunState::Elsewhere);
    assert!(!snapshot.actions.can_send);

    let phone = core.snapshot_result().unwrap().snapshot.unwrap();
    assert_eq!(
        phone.actions.input_access,
        crate::conversation::InputAccess::ExternalExecution
    );
    let offline = root.join("proc/offline");
    fs::write(&offline, "").unwrap();
    status(&record, 51, &session_id, "idle", "100");
    core.observe_cage_activity(true);
    wait_for_scan(core);
    let disconnected = core.delivery_snapshot().unwrap();
    assert_eq!(disconnected.run_state, RunState::Elsewhere);
    assert!(!disconnected.actions.can_send);

    core.observe_cage_activity(false);
    fs::remove_file(offline).unwrap();
    core.observe_cage_activity(true);
    wait_for_scan(core);
    assert!(core.conversation_activity(0).sessions.is_empty());
    // No new message or draft write will wake an open phone. Its existing
    // transcript subscription must deliver the restored send permission.
    let runtime = core
        .publish_retained_transcript(&harness.id, &id)
        .unwrap()
        .unwrap();
    let Some(crate::SnapshotUpdate::Changed { snapshot }) =
        core.published_transcript_update(&runtime, &id, phone.cursor)
    else {
        panic!("a phone still showing external execution cannot send after Claude returns idle");
    };
    assert_eq!(snapshot.message_ids, phone.message_ids);
    assert_eq!(snapshot.run_state, RunState::Idle);
    assert_eq!(
        snapshot.actions.input_access,
        crate::conversation::InputAccess::Editable
    );
    assert!(snapshot.actions.can_send);
    assert_eq!(core.delivery_snapshot().unwrap().run_state, RunState::Idle);
    assert_eq!(
        group(core),
        Some(ConversationGroupKey::Status {
            status: ConversationStatusGroup::Review
        })
    );
    core.observe_cage_activity(false);
    assert!(core.delivery_snapshot().unwrap().actions.can_send);
}

#[test]
fn cage_failure_dismissal_survives_replay_and_restart() {
    use crate::{ConversationOrganizationChange, ConversationReference};
    use std::io::Write;

    let root = TempRoot::new("cage-failure-lifecycle");
    let mut app = open(&root);
    let harness = configure_cage(&root, &mut app.runtime);
    let diagnostics = velune_telemetry::ClientTelemetry::open_service(
        &root.join("app"),
        velune_telemetry::TelemetryIdentity::new("test", "failure-lifecycle").unwrap(),
        None,
    )
    .unwrap();
    app.runtime.set_telemetry(diagnostics.clone());
    let scope = root.join("app");
    let problems = || diagnostics.problems(&scope.to_string_lossy()).unwrap();
    let runtime = &harness.id;
    let agent_dir = app
        .runtime
        .history_source_context(
            app.runtime
                .resolve_runtime_address(runtime)
                .configured_instance()
                .unwrap(),
        )
        .unwrap()
        .agent_dir;
    let session_id = seed_claude_history(&agent_dir, root.path());
    let id = format!("{runtime}:{session_id}");
    let project = fs::read_dir(agent_dir.join("projects"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let file = project.path().join(format!("{session_id}.jsonl"));
    let base = fs::read_to_string(&file).unwrap();
    let parent = base
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .rev()
        .find_map(|entry| entry["uuid"].as_str().map(str::to_owned))
        .unwrap();
    let append = |entry: Value| {
        writeln!(
            fs::OpenOptions::new().append(true).open(&file).unwrap(),
            "{entry}"
        )
        .unwrap();
    };
    let inject = |event: &str, parent: &str, second: u8| {
        append(json!({
            "type":"assistant", "uuid":event, "parentUuid":parent, "isApiErrorMessage":true,
            "timestamp":format!("2099-01-01T00:00:{second:02}Z"), "error":"authentication_failed",
            "message":{"stop_reason":"stop_sequence","content":[{"type":"text","text":"synthetic error Authorization: Bearer cage-secret"}]},
        }))
    };
    let row = |core: &mut CoreRuntime| {
        core.list()
            .unwrap()
            .conversations
            .into_iter()
            .find(|item| item.conversation.id == id)
            .unwrap()
    };
    let reread = |core: &mut CoreRuntime| {
        core.open_conversation(runtime, &id).unwrap();
        core.delivery_snapshot().unwrap()
    };
    let core = &mut app.runtime;
    let initial = row(core);
    let reference = ConversationReference {
        runtime_id: runtime.clone(),
        conversation_id: id.clone(),
        native_read_state: None,
        displayed_activity_unix_ms: None,
        displayed_content_version: initial.conversation.content_version.clone(),
    };
    core.organize_conversations(
        vec![reference.clone()],
        ConversationOrganizationChange::MarkRead,
    )
    .unwrap();
    inject("failure-1", &parent, 1);
    let failure = row(core);
    assert!(failure.failed && failure.unread);
    let first = reread(core).follow_up.failure_notice.unwrap();
    assert_eq!(first.message_id.as_deref(), Some("failure-1"));
    assert_eq!(
        first.failure,
        crate::conversation::RuntimeFailureKind::Unauthorized
    );
    let detail = first.detail.as_deref().unwrap();
    assert!(detail.contains("synthetic error"), "{detail}");
    assert!(
        detail.contains("Authorization: Bearer [redacted]"),
        "{detail}"
    );
    assert!(!detail.contains("cage-secret"), "{detail}");
    let recorded = problems()
        .into_iter()
        .find(|problem| problem.id == first.id)
        .unwrap();
    assert_eq!(recorded.code.as_deref(), Some("execution_failed"));
    assert!(recorded.detail.contains(runtime) && recorded.detail.contains(&id));
    core.dismiss_conversation_failure(runtime, &id, &first.id)
        .unwrap();
    let dismissed_record = problems()
        .into_iter()
        .find(|problem| problem.id == first.id)
        .unwrap();
    assert_eq!(dismissed_record.code.as_deref(), Some("failure_dismissed"));
    assert!(dismissed_record.resolved_at_unix_ms.is_some());
    let unavailable = root.join("unavailable");
    fs::write(&unavailable, "").unwrap();
    let disconnected = core.list().unwrap();
    assert!(
        disconnected
            .history_failures
            .iter()
            .any(|failure| &failure.runtime_id == runtime)
    );
    assert!(
        core.delivery_snapshot()
            .unwrap()
            .follow_up
            .failure_notice
            .is_none()
    );
    fs::remove_file(unavailable).unwrap();
    append(json!({"type":"system","uuid":"metadata","timestamp":"2099-01-01T00:00:02Z"}));
    let replay = reread(core);
    assert!(replay.follow_up.failure_notice.is_none());
    assert!(
        replay
            .messages
            .iter()
            .any(|message| message.id == "failure-1")
    );
    let dismissed = row(core);
    assert!(!dismissed.unread && !dismissed.failed);
    drop(app);

    let mut app = open(&root);
    let core = &mut app.runtime;
    assert!(reread(core).follow_up.failure_notice.is_none());
    assert!(!row(core).failed);
    inject("failure-2", "failure-1", 3);
    let second = reread(core).follow_up.failure_notice.unwrap();
    assert_ne!(second.id, first.id);
    core.dismiss_conversation_failure(runtime, &id, &first.id)
        .unwrap();
    assert_eq!(reread(core).follow_up.failure_notice.unwrap().id, second.id);
    let fresh = row(core);
    assert!(fresh.unread && fresh.failed);

    let account = root.join("cage-account");
    let mounted_project = account.join("projects").join(project.file_name());
    fs::create_dir_all(&mounted_project).unwrap();
    fs::hard_link(&file, mounted_project.join(file.file_name().unwrap())).unwrap();
    let record = process_record(&root, &account, 51);
    status(&record, 51, &session_id, "busy", "100");
    core.observe_cage_activity(true);
    wait_for_scan(core);
    let active = reread(core);
    assert_eq!(active.run_state, RunState::Elsewhere);
    assert!(active.follow_up.failure_notice.is_none());
    let recovered = row(core);
    assert!(recovered.unread && !recovered.failed);

    let reference = ConversationReference {
        displayed_activity_unix_ms: None,
        displayed_content_version: recovered.conversation.content_version.clone(),
        ..reference
    };
    core.organize_conversations(
        vec![reference.clone()],
        ConversationOrganizationChange::MarkUnread,
    )
    .unwrap();
    assert!(row(core).unread);
    core.organize_conversations(vec![reference], ConversationOrganizationChange::MarkRead)
        .unwrap();
    assert!(!row(core).unread);
    append(
        json!({"type":"assistant","uuid":"real-reply","parentUuid":"failure-2",
        "timestamp":"2099-01-01T00:00:04Z","message":{"model":"claude-fixture",
        "stop_reason":"end_turn","content":[{"type":"text","text":"synthetic success"}]}}),
    );
    assert!(reread(core).follow_up.failure_notice.is_none());
    assert!(row(core).unread);
}

#[cfg(target_os = "linux")]
#[test]
fn guest_reports_unfinished_async_subagents_of_a_live_parent() {
    let script = concat!(
        "__name__ = 'fixture'\n",
        include_str!("../live/cage_claude_activity.py"),
        "\n",
        include_str!("cage_activity_subagents.py"),
    );
    assert!(
        velune_process::command("python3")
            .args(["-c", script])
            .status()
            .unwrap()
            .success()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn guest_wakes_for_account_events_and_process_exit() {
    let script = concat!(
        "__name__ = 'fixture'\n",
        include_str!("../live/cage_claude_activity.py"),
        "\n",
        include_str!("cage_activity_events.py"),
    );
    assert!(
        velune_process::command("python3")
            .args(["-c", script])
            .status()
            .unwrap()
            .success()
    );
}
