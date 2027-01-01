use super::*;
use crate::config::UsageDisplay::{Remaining, Used};
use sha2::{Digest, Sha256};
use std::fs;
use velune_test_support::TempRoot;

mod responsiveness;

struct Fixture(TempRoot);
impl Fixture {
    fn new() -> Self {
        Self(TempRoot::new("usage"))
    }
    fn open(&self) -> ApplicationService {
        ApplicationService::open(Options {
            home_directory: self.0.to_path_buf(),
            resources_directory: self.0.to_path_buf(),
        })
        .unwrap()
    }
}
fn display(
    service: &ApplicationService,
    view: &str,
) -> (crate::config::UsageDisplay, crate::config::UsageDisplay) {
    let Response::ReadConfiguration(value) = service
        .execute(ClientViewId(view.into()), Command::ReadConfiguration)
        .unwrap()
    else {
        panic!("list response")
    };
    (value.usage_display, value.context_usage_display)
}

fn browser_preferences(
    service: &ApplicationService,
    view: &str,
) -> crate::config::ConversationBrowserPreferences {
    let Response::ReadConfiguration(value) = service
        .execute(ClientViewId(view.into()), Command::ReadConfiguration)
        .unwrap()
    else {
        panic!("configuration response")
    };
    value.conversation_browser_preferences
}

#[test]
fn usage_preferences_persist_and_isolate_views() {
    let fixture = Fixture::new();
    let app = fixture.open();
    app.execute(
        ClientViewId("local".into()),
        Command::SetUsageDisplay { display: Remaining },
    )
    .unwrap();
    assert_eq!(display(&app, "local"), (Remaining, Used));
    app.execute(
        ClientViewId("local".into()),
        Command::SetContextUsageDisplay { display: Remaining },
    )
    .unwrap();
    assert_eq!(display(&app, "local"), (Remaining, Remaining));
    assert_eq!(display(&app, "existing"), (Remaining, Remaining));
    app.execute(
        ClientViewId("local".into()),
        Command::SetContextUsageDisplay { display: Used },
    )
    .unwrap();
    assert_eq!(display(&app, "local"), (Remaining, Used));
    assert_eq!(display(&app, "existing"), (Remaining, Remaining));
    assert_eq!(display(&app, "new"), (Remaining, Used));
    app.execute_checked(
        ClientViewId("remote".into()),
        ExecutionContext::default(),
        Command::SetUsageDisplay { display: Used },
    )
    .unwrap();
    assert_eq!(display(&app, "remote"), (Used, Used));
    assert_eq!(display(&app, "local"), (Remaining, Used));
    assert_eq!(display(&app, "after-remote"), (Remaining, Used));
    app.close(false).unwrap();
    let reopened = fixture.open();
    assert_eq!(display(&reopened, "restarted"), (Remaining, Used));
    reopened.close(false).unwrap();
}

#[test]
fn quota_display_follows_execution_device_for_an_already_open_remote_view() {
    let fixture = Fixture::new();
    let app = fixture.open();
    let read = || {
        let Response::ReadConfiguration(snapshot) = app
            .execute_checked(
                ClientViewId("remote-quota".into()),
                ExecutionContext::default(),
                Command::ReadConfiguration,
            )
            .unwrap()
            .response
        else {
            panic!("configuration response")
        };
        snapshot
    };
    assert_eq!(read().usage_display, Used);
    for display in [Remaining, Used] {
        app.execute(
            ClientViewId("local".into()),
            Command::SetUsageDisplay { display },
        )
        .unwrap();
        let remote = read();
        assert_eq!(remote.usage_display, Used);
        assert_eq!(
            serde_json::to_value(remote).unwrap()["deviceUsageDisplay"],
            serde_json::to_value(display).unwrap()
        );
    }
}

#[test]
fn isolated_local_view_preferences_do_not_replace_persisted_defaults() {
    let fixture = Fixture::new();
    let app = fixture.open();
    let main = crate::config::ConversationBrowserPreferences {
        grouping: crate::config::ConversationBrowserGrouping::Project,
        runtime_id: Some("main-runtime".into()),
        // Test builds restore a missing filter as "all"; keep the round trip exact.
        initiator: Some(crate::config::ConversationInitiatorFilter::All),
        ..Default::default()
    };
    let archive = crate::config::ConversationBrowserPreferences {
        grouping: crate::config::ConversationBrowserGrouping::Runtime,
        runtime_id: Some("archive-runtime".into()),
        ..Default::default()
    };
    app.execute(
        ClientViewId("local".into()),
        Command::SetConversationBrowserPreferences {
            preferences: main.clone(),
        },
    )
    .unwrap();
    let blocked_default_write =
        crate::repository::commit_failure_path(&fixture.0.join("presentation-defaults.json"));
    std::fs::create_dir(&blocked_default_write).unwrap();
    app.submit(
        ClientView::Isolated(ClientViewId("archive-window".into())),
        Command::SetConversationBrowserPreferences {
            preferences: archive.clone(),
        },
        Some(SubmissionCancellation::default()),
    )
    .unwrap();
    std::fs::remove_dir(blocked_default_write).unwrap();

    assert_eq!(browser_preferences(&app, "local"), main);
    assert_eq!(
        browser_preferences_isolated(&app, "archive-window"),
        archive
    );
    app.execute(ClientViewId("archive-window".into()), Command::ReleaseView)
        .unwrap();
    assert_eq!(browser_preferences(&app, "local"), main);
    app.close(false).unwrap();

    let reopened = fixture.open();
    assert_eq!(browser_preferences(&reopened, "restarted"), main);
    let updated_main = crate::config::ConversationBrowserPreferences {
        initiator: Some(crate::config::ConversationInitiatorFilter::All),
        grouping: crate::config::ConversationBrowserGrouping::None,
        runtime_id: Some("new-main-runtime".into()),
        ..Default::default()
    };
    reopened
        .execute(
            ClientViewId("local".into()),
            Command::SetConversationBrowserPreferences {
                preferences: updated_main.clone(),
            },
        )
        .unwrap();
    reopened.close(false).unwrap();

    let reopened_again = fixture.open();
    assert_eq!(
        browser_preferences(&reopened_again, "restarted"),
        updated_main
    );
    reopened_again.close(false).unwrap();
}

fn browser_preferences_isolated(
    service: &ApplicationService,
    view: &str,
) -> crate::config::ConversationBrowserPreferences {
    let Response::ReadConfiguration(value) = service
        .submit(
            ClientView::Isolated(ClientViewId(view.into())),
            Command::ReadConfiguration,
            None,
        )
        .unwrap()
    else {
        panic!("configuration response")
    };
    value.conversation_browser_preferences
}

#[test]
fn failed_context_save_does_not_change_view_or_defaults() {
    let fixture = Fixture::new();
    let app = fixture.open();
    assert_eq!(display(&app, "local"), (Used, Used));
    let path = fixture.0.join("presentation-defaults.json");
    if path.is_file() {
        fs::remove_file(&path).unwrap();
    }
    fs::create_dir(&path).unwrap();
    assert!(
        app.execute(
            ClientViewId("local".into()),
            Command::SetContextUsageDisplay { display: Remaining }
        )
        .is_err()
    );
    assert_eq!(display(&app, "local"), (Used, Used));
    assert_eq!(display(&app, "new"), (Used, Used));
    fs::remove_dir(&path).unwrap();
    app.close(false).unwrap();
}

#[test]
fn handoff_service_commands_keep_owner_alive_when_source_is_missing() {
    let fixture = Fixture::new();
    let app = fixture.open();
    let view = ClientViewId("handoff-invalid-source".into());

    let requirements = app.execute(
        view.clone(),
        Command::ReadHandoffRequirements {
            source_runtime_id: "missing-source".into(),
            conversation_id: "missing-thread".into(),
            target_runtime_id: "pi".into(),
            request_id: None,
        },
    );
    assert!(matches!(
        requirements,
        Ok(Response::ReadHandoffRequirements(_))
    ));

    assert!(
        app.execute(
            view.clone(),
            Command::BeginHandoffSummary {
                source_runtime_id: "missing-source".into(),
                conversation_id: "missing-thread".into(),
                target_runtime_id: "pi".into(),
                summary_model: None,
                effort: None,
            },
        )
        .is_err()
    );

    assert!(
        app.execute(
            view.clone(),
            Command::SendPreparedHandoff {
                source_runtime_id: "missing-source".into(),
                conversation_id: "missing-thread".into(),
                target_runtime_id: "pi".into(),
                selection: None,
                turn: velune_application_api::ComposedTurn {
                    ignore_daily_limit: false,
                    text: "synthetic request".into(),
                    effort: None,
                    permission_mode: None,
                    attachments: Vec::new(),
                },
                prepared_token: "invalid-token".into(),
            },
        )
        .is_err()
    );

    assert!(matches!(
        app.execute(view, Command::ReadConfiguration),
        Ok(Response::ReadConfiguration(_))
    ));
    app.close(false).unwrap();
}

#[cfg(unix)]
#[test]
fn snapshot_poll_retains_a_linked_prefix_until_the_native_tail_recovers() {
    use crate::{DeliveredBlock, SnapshotUpdate, conversation::RunState};
    use serde_json::json;

    const SOURCE: &str = "00000000-0000-4000-8000-000000000001";
    const TAIL: &str = "00000000-0000-4000-8000-000000000002";
    const PREFIX: &str = "synthetic sealed prefix";
    const RESTORED: &str = "synthetic recovered tail";

    let fixture = Fixture::new();
    let app = fixture.open();
    let view = ClientViewId("linked-history-tab".into());
    let workspace = fixture.0.join("workspace");
    fs::create_dir(&workspace).unwrap();
    let project = workspace
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    for runtime in ["source", "tail"] {
        let agent_dir = fixture.0.join(runtime);
        fs::create_dir_all(agent_dir.join("projects").join(&project)).unwrap();
        app.execute(
            view.clone(),
            Command::UpsertRuntimeWithExecution {
                runtime: serde_json::from_value(json!({
                    "id": runtime, "name": runtime, "enabled": true,
                    "typeId": "claude-code-2.1", "gatewayId": "default",
                    "settings": { "binary": "/usr/bin/false", "agentDir": agent_dir },
                }))
                .unwrap(),
                execution: crate::RuntimeExecution {
                    home: crate::RuntimeHome::Existing {
                        path: fixture.0.to_string_lossy().into_owned(),
                    },
                    ..Default::default()
                },
            },
        )
        .unwrap();
    }
    app.close(false).unwrap();

    let write_native = |runtime: &str, native_id: &str, text: &str| {
        let path = fixture.0.join(runtime).join("projects").join(&project);
        let record = json!({
            "uuid": format!("user-{native_id}"), "parentUuid": null,
            "sessionId": native_id, "cwd": workspace,
            "type": "user", "message": { "role": "user", "content": text },
        });
        let path = path.join(format!("{native_id}.jsonl"));
        fs::write(&path, format!("{record}\n")).unwrap();
        path
    };
    let source_path = write_native("source", SOURCE, PREFIX);
    let id = format!("source:{SOURCE}");
    let prefix = [(
        crate::conversation::MessageRole::User,
        [crate::conversation::MessageBlock::Text {
            text: PREFIX.into(),
        }],
    )];
    let prefix_digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&prefix).unwrap()));
    let associations = json!({
        "schemaVersion": 3, "links": [{ "id": id, "segments": [
            { "runtimeInstanceId": "source", "runtimeTypeId": "claude-code-2.1",
              "nativeConversationId": id, "cwd": workspace,
              "cutoff": { "messageCount": 1, "prefixDigest": prefix_digest }, "deleted": false },
            { "runtimeInstanceId": "tail", "runtimeTypeId": "claude-code-2.1",
              "nativeConversationId": format!("tail:{TAIL}"), "cwd": workspace, "deleted": false }
        ] }]
    });
    fs::write(
        fixture.0.join("conversation-links.json"),
        associations.to_string(),
    )
    .unwrap();

    let app = fixture.open();
    let execute = |command| app.execute(view.clone(), command).unwrap();
    let Response::ReadConversation(crate::SnapshotResult {
        snapshot: Some(opened),
        composer_target_basis: None,
        ..
    }) = app
        .execute_checked(
            view.clone(),
            ExecutionContext::default(),
            Command::ReadConversation {
                runtime_id: "source".into(),
                conversation_id: id.clone(),
            },
        )
        .unwrap()
        .response
    else {
        panic!("a damaged tail should not prevent opening the sealed prefix");
    };
    assert_eq!(opened.run_state, RunState::Failed);
    assert!(!opened.actions.can_send);
    assert!(opened.messages.iter().any(|message| {
        message
            .blocks
            .iter()
            .any(|block| matches!(block, DeliveredBlock::Text { text } if text == PREFIX))
    }));
    let is_tail_gap = |id: &String| id == "logical-history-gap:1";
    assert!(opened.message_ids.iter().any(is_tail_gap));

    let poll = || {
        execute(Command::ReadSnapshotUpdate {
            runtime_id: "source".into(),
            conversation_id: id.clone(),
            since: opened.cursor,
        })
    };
    for _ in 0..2 {
        assert!(matches!(
            poll(),
            Response::ReadSnapshotUpdate(SnapshotUpdate::Unchanged)
        ));
    }
    let Response::ReadSnapshot(crate::SnapshotResult {
        snapshot: Some(full),
        ..
    }) = execute(Command::ReadSnapshot {
        runtime_id: "source".into(),
        conversation_id: id.clone(),
    })
    else {
        panic!("a full poll should keep showing the sealed prefix");
    };
    assert_eq!(full.message_ids, opened.message_ids);
    assert!(!full.actions.can_send);

    let Response::ReadSnapshotUpdate(SnapshotUpdate::Changed {
        snapshot: cold_delta,
    }) = execute(Command::ReadSnapshotUpdate {
        runtime_id: "source".into(),
        conversation_id: id.clone(),
        since: crate::TranscriptCursor {
            generation: 0,
            sequence: 0,
        },
    })
    else {
        panic!("an unknown cursor needs a complete degraded projection");
    };
    assert_eq!(cold_delta.base, None);
    assert_eq!(cold_delta.message_ids, opened.message_ids);

    fs::remove_file(source_path).unwrap();
    let Response::ReadSnapshotUpdate(SnapshotUpdate::Changed {
        snapshot: both_missing,
    }) = poll()
    else {
        panic!("an unreadable sealed prefix should appear as an additional gap");
    };
    assert!(
        both_missing
            .message_ids
            .iter()
            .any(|id| id == "logical-history-gap:0")
    );
    assert!(both_missing.message_ids.iter().any(is_tail_gap));
    assert!(!both_missing.message_ids.contains(&opened.message_ids[0]));
    assert!(!both_missing.actions.can_send);
    write_native("source", SOURCE, PREFIX);
    write_native("tail", TAIL, RESTORED);
    let Response::ReadSnapshotUpdate(SnapshotUpdate::Changed {
        snapshot: recovered,
    }) = poll()
    else {
        panic!("an available tail should replace the read-only projection");
    };
    assert_eq!(recovered.run_state, RunState::Idle);
    assert!(recovered.actions.can_send);
    assert_eq!(recovered.message_ids[0], opened.message_ids[0]);
    assert!(!recovered.message_ids.iter().any(is_tail_gap));
    assert!(recovered.messages.iter().any(|message| {
        message
            .blocks
            .iter()
            .any(|block| matches!(block, DeliveredBlock::Text { text } if text == RESTORED))
    }));
    app.close(false).unwrap();
}

#[test]
fn cancelled_submission_is_scoped_to_one_owner_job() {
    let fixture = Fixture::new();
    let app = fixture.open();
    let send = || Command::SendTurn {
        submission_id: None,
        source_runtime_id: "missing".into(),
        conversation_id: "missing:synthetic".into(),
        target_runtime_id: "missing".into(),
        selection: None,
        turn: crate::ComposedTurn {
            ignore_daily_limit: false,
            text: "synthetic".into(),
            attachments: vec![],
            effort: None,
            permission_mode: None,
        },
    };
    let cancelled = crate::SubmissionCancellation::default();
    cancelled.cancel();
    let error = app
        .submit(
            ClientView::Primary(ClientViewId("local".into())),
            send(),
            Some(cancelled),
        )
        .err()
        .unwrap();
    assert_eq!(error.code, "submission_cancelled");
    let error = app
        .execute(ClientViewId("local".into()), send())
        .err()
        .unwrap();
    assert_ne!(error.code, "submission_cancelled");
    app.close(false).unwrap();
}

#[cfg(unix)]
#[test]
fn cancellation_during_runtime_preparation_never_dispatches_prompt() {
    let fixture = Fixture::new();
    let script = fixture.0.join("agent.py");
    let events = fixture.0.join("events");
    let gate = fixture.0.join("hold");
    fs::write(&script, r#"
import json, os, pathlib, sys, time
root = pathlib.Path(sys.argv[1])
def emit(value): print(json.dumps({'jsonrpc':'2.0', **value}), flush=True)
for line in sys.stdin:
    msg = json.loads(line); method = msg.get('method'); req = msg.get('id')
    with (root / 'events').open('a') as f: f.write(str(method) + '\n')
    if method == 'initialize':
        if (root / 'hold').exists():
            (root / 'preparing').touch()
            while (root / 'hold').exists(): time.sleep(.01)
        value = {'protocolVersion':1, 'agentCapabilities':{'loadSession':True, 'sessionCapabilities':{'list':{}}}}
    elif method == 'session/list': value = {'sessions':[{'sessionId':'synthetic','cwd':str(root),'title':'Synthetic'}]}
    elif method == 'session/load': value = {}
    elif method == 'session/new': value = {'sessionId':'synthetic'}
    elif method == 'session/prompt': value = {'stopReason':'end_turn'}
    else: value = {}
    if req is not None: emit({'id':req, 'result':value})
"#).unwrap();
    let app = fixture.open();
    app.execute(ClientViewId("local".into()), Command::UpsertAcpRuntime {
            runtime: serde_json::from_value(serde_json::json!({
                "id":"synthetic", "name":"Synthetic", "enabled":true, "typeId":"acp-v1", "gatewayId":"default", "settings":{"binary":"/usr/bin/python3"}
            })).unwrap(),
            execution: crate::RuntimeExecution { home: crate::RuntimeHome::Existing { path: fixture.0.to_string_lossy().into_owned() }, ..Default::default() },
            launch: crate::AcpLaunch { args:vec![script.to_string_lossy().into_owned(),fixture.0.to_string_lossy().into_owned()], environment:Default::default() },
        }).unwrap();
    app.execute(
        ClientViewId("local".into()),
        Command::ReadConversation {
            runtime_id: "synthetic".into(),
            conversation_id: "synthetic:synthetic".into(),
        },
    )
    .unwrap();
    fs::write(&gate, "hold").unwrap();
    let cancellation = crate::SubmissionCancellation::default();
    let worker = {
        let app = app.clone();
        let cancellation = cancellation.clone();
        std::thread::spawn(move || {
            app.submit(
                ClientView::Primary(ClientViewId("local".into())),
                Command::SendTurn {
                    submission_id: None,
                    source_runtime_id: "synthetic".into(),
                    conversation_id: "synthetic:synthetic".into(),
                    target_runtime_id: "synthetic".into(),
                    selection: None,
                    turn: crate::ComposedTurn {
                        ignore_daily_limit: false,
                        text: "must not reach runtime".into(),
                        attachments: vec![],
                        effort: None,
                        permission_mode: None,
                    },
                },
                Some(cancellation),
            )
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !fixture.0.join("preparing").exists()
        && Instant::now() < deadline
        && !worker.is_finished()
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    let preparing = fixture.0.join("preparing").exists();
    cancellation.cancel();
    fs::remove_file(gate).unwrap();
    let result = worker.join().unwrap();
    assert!(
        preparing,
        "send did not reach synthetic runtime preparation: {:?}",
        result.as_ref().err()
    );
    assert_eq!(result.err().unwrap().code, "submission_cancelled");
    assert!(
        !fs::read_to_string(events)
            .unwrap()
            .lines()
            .any(|line| line == "session/prompt")
    );
    app.close(false).unwrap();
}
