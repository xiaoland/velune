use super::*;
use std::fs;
use velune_application_api::{DeliveredBlock, DeliveredSnapshot, ObservedConversation};
use velune_conversation::RunState;
use velune_test_support::TempRoot;

mod agent_addresses;
mod catalog;
mod environments;
mod first_turn;
mod observation;
mod read_state;
use first_turn::ACTIVITY_HELPER;
use first_turn::CACTIVITY;
mod composer;
mod forks;
mod history_intents;
mod model_catalog;
mod server_turns;
mod write_intents;

fn until<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "Cohub observation did not converge"
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn wait_for_child_exit(pid: &str) {
    until(|| {
        let child_exists = velune_process::command("/bin/kill")
            .args(["-0", pid.trim()])
            .output()
            .unwrap()
            .status
            .success();
        (!child_exists).then_some(())
    });
}

fn open_cohub_agent_fixture(root: &TempRoot) -> ApplicationService {
    let app = ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    test_list_every_origin(&app, &ClientViewId("cohub-fixture-defaults".into()));
    app
}

fn imported_cohub_agent(
    root: &TempRoot,
    app: &ApplicationService,
    view: &ClientViewId,
) -> crate::config::RuntimeInstance {
    fs::write(
        root.join("cohub_history.mjs"),
        r#"
import json, sys
request = json.load(sys.stdin)
if request["operation"] == "list":
    result = {"projects":[{"id":"space","name":"Test Space","roots":[],"kind":{
        "kind":"cohubSpace","slug":None,"isDefault":True,"runtime":{
            "kind":"local","connected":True,"runtimeId":"rt-9","harnesses":["claude"],"approvalModes":{"claude":[]}}}}],
        "assignments":{},"conversations":[]}
elif request["operation"] == "list_active":
    result = {"activeConversationIds":[]}
else:
    raise AssertionError(request["operation"])
print(json.dumps(result))
"#,
    )
    .unwrap();
    import_cohub_fixture_agent(root, app, view)
}

fn import_cohub_fixture_agent(
    root: &TempRoot,
    app: &ApplicationService,
    view: &ClientViewId,
) -> crate::config::RuntimeInstance {
    let execute = |command| app.execute(view.clone(), command);
    let runtime = serde_json::from_value::<crate::config::RuntimeInstance>(serde_json::json!({
        "id":"cohub-1", "name":"Cohub", "enabled":true, "typeId":"cohub-10",
        "gatewayId":"default", "settings":{"binary":"/usr/bin/false",
            "nodeBinary":root.executable("cohub-python-node", velune_test_support::COHUB_PYTHON_NODE), "agentDir":root.to_path_buf()},
    }))
    .unwrap();
    execute(Command::UpsertRuntime { runtime }).unwrap();
    let Response::ReadConfiguration(configuration) = execute(Command::ReadConfiguration).unwrap()
    else {
        panic!("configuration response");
    };
    assert!(
        !configuration.history_pending,
        "the fixture must finish reading Cohub Spaces before harness discovery"
    );
    assert!(
        configuration
            .history_failures
            .iter()
            .all(|failure| failure.runtime_id != "cohub-1"),
        "Cohub fixture history failed: {:?}",
        configuration.history_failures
    );
    let Response::DiscoverAgentHarnesses(candidates) = execute(Command::DiscoverAgentHarnesses {
        runtime_id: "cohub-1@rt-9".into(),
    })
    .unwrap() else {
        panic!("Cohub harness discovery response");
    };
    execute(Command::UpsertAgentHarness {
        harness: candidates
            .into_iter()
            .next()
            .expect("Cohub candidate")
            .harness,
    })
    .unwrap();
    let Response::ReadConfiguration(configuration) = execute(Command::ReadConfiguration).unwrap()
    else {
        panic!("configuration response");
    };
    configuration
        .runtime_instances
        .into_iter()
        .find(|runtime| runtime.id == "cohub-1#claude@rt-9")
        .expect("public Cohub agent")
}

#[test]
fn cohub_send_commands_check_both_address_directions_before_dispatch() {
    let configured = "cohub-1";
    let current = "cohub-1#claude@rt-9";
    for address in [
        configured,
        current,
        "unknown-send-agent",
        "cohub-1#claude@rt-old",
    ] {
        for (source, target) in [
            (address, None),
            (address, Some(configured)),
            (configured, Some(address)),
        ] {
            let root = TempRoot::new("cohub-address-send-matrix");
            fs::write(
                root.join("cohub_history.mjs"),
                include_str!("../../../test-support/fixtures/cohub/address_history.py"),
            )
            .unwrap();
            fs::write(
                root.join("cohub_rpc.mjs"),
                include_str!("../../../test-support/fixtures/cohub/address_rpc.py"),
            )
            .unwrap();
            let app = open_cohub_agent_fixture(&root);
            let view = ClientViewId("cohub-four-send-addresses".into());
            import_cohub_fixture_agent(&root, &app, &view);
            let execute = |command| app.execute(view.clone(), command);
            let selection = Some(crate::ModelSelection::Native {
                provider_id: None,
                model_id: "matrix-model".into(),
            });
            execute(Command::OpenConversation {
                runtime_id: configured.into(),
                conversation_id: "cohub-1:space/session".into(),
            })
            .unwrap();
            let conversation_id = "cohub-1:space/session".to_owned();
            let turn = crate::ComposedTurn {
                ignore_daily_limit: false,
                text: "Synthetic address prompt".into(),
                effort: None,
                permission_mode: None,
                attachments: Vec::new(),
            };
            let command = match target {
                None => Command::SendCurrentTurn {
                    source_runtime_id: source.into(),
                    conversation_id,
                    turn,
                },
                Some(target) => Command::SendTurn {
                    submission_id: None,
                    source_runtime_id: source.into(),
                    conversation_id,
                    target_runtime_id: target.into(),
                    selection,
                    turn,
                },
            };
            let kind = command.kind();
            let log = root.join("address-prompts.jsonl");
            match (address, execute(command)) {
                ("unknown-send-agent", Err(error)) => {
                    assert!(
                        error.message.ends_with("（代理地址：unknown-send-agent）"),
                        "{kind:?}: {error}"
                    );
                    assert!(!log.exists());
                }
                ("cohub-1#claude@rt-old", Err(error)) => {
                    assert_eq!(
                        error.code, "cohub_registration_mismatch",
                        "{kind:?}: {error}"
                    );
                    assert!(!log.exists());
                }
                (_, Ok(Response::SendTurn(result)))
                    if matches!(address, "cohub-1" | "cohub-1#claude@rt-9") =>
                {
                    assert_eq!(
                        result.snapshot.unwrap().conversation.id,
                        "cohub-1:space/session"
                    );
                    let prompt: serde_json::Value =
                        serde_json::from_str(&fs::read_to_string(log).unwrap()).unwrap();
                    assert_eq!(
                        prompt["harness"].as_str(),
                        (target == Some(current)).then_some("claude")
                    );
                }
                (_, Err(error)) => panic!("{kind:?} {source} -> {target:?}: {error}"),
                (_, Ok(_)) => panic!("{kind:?} used incorrect address {address}"),
            }
        }
    }
}

enum ComposerPermission {
    Advertised,
    Default,
    DefaultOnly,
}

#[test]
fn client_lookup_errors_name_the_missing_object_and_id() {
    let root = TempRoot::new("lookup-failure-detail");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("lookup-failure-detail".into());
    imported_cohub_agent(&root, &app, &view);
    for (command, class, message) in [
        (
            Command::SelectRuntime {
                id: "deleted-agent".into(),
            },
            FailureClass::NotFound,
            "找不到所选代理，请刷新代理列表后重新选择（代理地址：deleted-agent）",
        ),
        (
            Command::ReadAgentRuntime {
                runtime_id: "deleted-environment".into(),
            },
            FailureClass::NotFound,
            "找不到运行环境「deleted-environment」",
        ),
        (
            Command::ReadConversation {
                runtime_id: "cohub-1".into(),
                conversation_id: "other-account:space/session".into(),
            },
            FailureClass::Defect,
            "无法在运行时「cohub-1」中解析会话 ID「other-account:space/session」",
        ),
        (
            Command::ReadProviderApiKey {
                gateway_id: "retired-gateway".into(),
                provider_id: "provider".into(),
            },
            FailureClass::NotFound,
            "找不到网关「retired-gateway」",
        ),
        (
            Command::ReadProviderApiKey {
                gateway_id: "default".into(),
                provider_id: "retired-provider".into(),
            },
            FailureClass::NotFound,
            "找不到提供商「retired-provider」",
        ),
    ] {
        let kind = command.kind();
        let Err(error) = app.execute(view.clone(), command) else {
            panic!("{kind:?} unexpectedly succeeded");
        };
        assert_eq!(error.class(), class, "{kind:?}");
        assert_eq!(error.code, "invalid", "{kind:?}");
        assert_eq!(error.message, message, "{kind:?}");
    }
}

#[test]
fn cold_cohub_send_keeps_owner_responsive_and_can_read_older_history_after_acceptance() {
    let root = TempRoot::new("cohub-cold-window");
    fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../../test-support/fixtures/cohub/window_history.py"),
    )
    .unwrap();
    fs::write(
        root.join("cohub_rpc.mjs"),
        include_str!("../../../test-support/fixtures/cohub/window_rpc.py"),
    )
    .unwrap();
    let app = ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("cohub-window-send".into());
    app.execute(view.clone(), Command::UpsertRuntime {
        runtime: serde_json::from_value(serde_json::json!({
            "id":"cloud","name":"Cohub","enabled":true,"typeId":"cohub-10","gatewayId":"default",
            "settings":{"binary":"/usr/bin/false","nodeBinary":root.executable("cohub-python-node", velune_test_support::COHUB_PYTHON_NODE),"agentDir":root.to_path_buf()},
        })).unwrap(),
    }).unwrap();

    let attachment = root.join("window-note.txt");
    fs::write(&attachment, b"window attachment").unwrap();
    fs::write(root.join("block-head"), "").unwrap();
    let conversation = "cloud:space/long";
    let result = std::thread::scope(|scope| {
        let send = scope.spawn(|| {
            app.execute(
                view.clone(),
                Command::SendTurn {
                    submission_id: Some("window-send".into()),
                    source_runtime_id: "cloud".into(),
                    conversation_id: conversation.into(),
                    target_runtime_id: "cloud".into(),
                    selection: None,
                    turn: crate::ComposedTurn {
                        ignore_daily_limit: false,
                        text: "continue from the window".into(),
                        effort: None,
                        permission_mode: None,
                        attachments: vec![attachment.to_string_lossy().into_owned()],
                    },
                },
            )
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while !root.join("head-started").exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let (ready, received) = std::sync::mpsc::channel();
        let owner = &app;
        scope.spawn(move || {
            let response = owner.execute(
                ClientViewId("second-view".into()),
                Command::ReadComposerOwner,
            );
            let _ = ready.send(response);
        });
        let responsive = received.recv_timeout(std::time::Duration::from_secs(2));
        fs::write(root.join("release-head"), "").unwrap();
        assert!(
            root.join("head-started").exists(),
            "send did not use a bounded read"
        );
        assert!(
            responsive.is_ok_and(|result| result.is_ok()),
            "owner blocked on history"
        );
        send.join().unwrap().unwrap()
    });
    let Response::SendTurn(result) = result else {
        panic!("send response")
    };
    assert_eq!(
        result.submission_receipt,
        Some(crate::SubmissionReceipt::Sending)
    );
    let snapshot = result.snapshot.expect("live window");
    assert_eq!(
        snapshot.message_ids.last().map(String::as_str),
        Some("cohub-user:new")
    );
    assert!(
        snapshot.message_ids.iter().any(|id| id == "cohub-user:400"),
        "a bridge publishing its new interval must not erase the browser's seed"
    );
    let cursor = snapshot.cursor;
    assert_eq!(snapshot.usage.context_tokens, Some(41));
    assert!(!snapshot.usage.tokens_complete);
    let Response::ReadConversationHistoryPage(Some(page)) = app
        .execute(
            view,
            Command::ReadConversationHistoryPage {
                runtime_id: "cloud".into(),
                conversation_id: conversation.into(),
                before: Some(snapshot.older_cursor.expect("older cursor survives send")),
                retain: true,
            },
        )
        .unwrap()
    else {
        panic!("older window must remain readable");
    };
    assert!(
        page.snapshot
            .message_ids
            .iter()
            .any(|id| id == "cohub-user:396")
    );
    assert_eq!(
        page.snapshot.message_ids.last().map(String::as_str),
        Some("cohub-user:new")
    );
    let Response::ReadSnapshotUpdate(crate::SnapshotUpdate::Changed { snapshot: delta }) = app
        .execute(
            ClientViewId("second-view".into()),
            Command::ReadSnapshotUpdate {
                runtime_id: "cloud".into(),
                conversation_id: conversation.into(),
                since: cursor,
            },
        )
        .unwrap()
    else {
        panic!("an ordinary subscriber must receive the loaded older interval");
    };
    assert_eq!(delta.base, Some(cursor));
    assert_eq!(delta.message_ids, page.snapshot.message_ids);
    assert_eq!(delta.older_cursor, page.older_cursor);
    assert_eq!(delta.usage.context_tokens, Some(41));
    assert!(!delta.usage.tokens_complete);
    let sent: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("accepted-turn")).unwrap()).unwrap();
    assert!(sent["effort"].is_null());
    assert_eq!(sent["text"], "continue from the window");
    assert_eq!(
        sent["stagedFiles"],
        serde_json::json!([
            {"path": "/tmp/uploads/window/window-note.txt", "size": 17}
        ])
    );
    let reads = fs::read_to_string(root.join("history-calls")).unwrap();
    assert!(!reads.lines().any(|line| line.starts_with("read ")));
    assert!(!reads.lines().any(|line| line.starts_with("models ")));
}

enum DelayedCohubIdentity {
    Ack,
    Stream,
    Rejected,
}

#[test]
fn cohub_rename_does_not_read_history_before_renaming() {
    let root = TempRoot::new("cohub-rename-only");
    fs::write(root.join("cohub_history.mjs"), ACTIVITY_HELPER).unwrap();
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-rename".into());
    import_cohub_fixture_agent(&root, &app, &view);
    let Response::ReadConfiguration(_) = app
        .execute(view.clone(), Command::ReadConfiguration)
        .unwrap()
    else {
        panic!("directory");
    };
    fs::remove_file(root.join("ops")).unwrap();
    let Response::RenameConversation(receipt) = app
        .execute(
            view,
            Command::RenameConversation {
                runtime_id: "cohub-1".into(),
                conversation_id: "cohub-1:space/session".into(),
                title: "Renamed".into(),
            },
        )
        .unwrap()
    else {
        panic!("rename receipt");
    };
    assert!(matches!(
        receipt.effect,
        velune_application_api::ConversationRenameEffect::Applied
    ));
    // Nothing is read from the helper before the rename itself.
    assert!(
        fs::read_to_string(root.join("ops"))
            .unwrap()
            .starts_with("rename\n")
    );
    app.close(false).unwrap();
}

fn cohub_write_with_owner_probe(operation: &str, command: Command) -> Response {
    let root = TempRoot::new("cohub-write-owner");
    root.write("cohub_history.mjs", ACTIVITY_HELPER.as_bytes());
    root.touch(format!("gate-{operation}"));
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-write-owner".into());
    import_cohub_fixture_agent(&root, &app, &view);
    std::thread::scope(|scope| {
        let write = scope.spawn(|| app.execute(view.clone(), command));
        until(|| {
            root.join(format!("{operation}-entered"))
                .is_file()
                .then_some(())
        });
        let (reply, received) = mpsc::channel();
        let app = &app;
        scope.spawn(move || {
            let _ = reply.send(app.execute(
                ClientViewId("cohub-write-other-view".into()),
                Command::ReadComposerChoices,
            ));
        });
        let while_waiting = received.recv_timeout(Duration::from_secs(2));
        root.touch(format!("{operation}-release"));
        assert!(
            matches!(while_waiting, Ok(Ok(Response::ReadComposerChoices(_)))),
            "另一个视图未能在 Cohub 写入回执之前读到 owner"
        );
        write.join().unwrap().unwrap()
    })
}

#[test]
fn cohub_rename_keeps_the_owner_available_while_the_helper_is_waiting() {
    use velune_application_api::{ConversationListing, ConversationRenameEffect};

    let Response::RenameConversation(receipt) = cohub_write_with_owner_probe(
        "rename",
        Command::RenameConversation {
            runtime_id: "cohub-1".into(),
            conversation_id: "cohub-1:space/session".into(),
            title: "Renamed while open".into(),
        },
    ) else {
        panic!("rename receipt");
    };
    assert!(matches!(receipt.effect, ConversationRenameEffect::Applied));
    let ConversationListing::Refreshed { snapshot } = receipt.listing else {
        panic!("confirmed listing");
    };
    assert!(snapshot.conversations.iter().any(|item| {
        item.conversation.id == "cohub-1:space/session"
            && item.conversation.title.display_text() == "Renamed while open"
    }));
}

#[test]
fn cohub_archive_keeps_the_owner_available_while_the_helper_is_waiting() {
    use velune_application_api::{
        ConversationListing, OrganizationEvidence, OrganizationItemStatus,
    };
    let Response::OrganizeConversations(receipt) = cohub_write_with_owner_probe(
        "archive",
        Command::OrganizeConversations {
            conversations: vec![crate::ConversationReference {
                runtime_id: "cohub-1".into(),
                conversation_id: "cohub-1:space/session".into(),
                native_read_state: None,
                displayed_activity_unix_ms: None,
                displayed_content_version: None,
            }],
            change: crate::ConversationOrganizationChange::Archive,
        },
    ) else {
        panic!("archive receipt");
    };
    assert!(matches!(
        receipt.items[0].status,
        OrganizationItemStatus::Applied {
            evidence: OrganizationEvidence::NativeApplied
        }
    ));
    let ConversationListing::Refreshed { snapshot } = receipt.listing else {
        panic!("confirmed listing");
    };
    assert!(
        !snapshot
            .conversations
            .iter()
            .any(|item| item.conversation.id == "cohub-1:space/session")
    );
}

#[test]
fn cohub_opened_conversation_carries_the_listed_activity_and_can_be_marked_read() {
    let root = TempRoot::new("cohub-read-activity");
    fs::write(root.join("cohub_history.mjs"), ACTIVITY_HELPER).unwrap();
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-read".into());
    import_cohub_fixture_agent(&root, &app, &view);
    let Response::ReadConfiguration(page) = app
        .execute(view.clone(), Command::ReadConfiguration)
        .unwrap()
    else {
        panic!("directory");
    };
    let row = page
        .conversations
        .iter()
        .find(|row| row.conversation.id == "cohub-1:space/session")
        .expect("listed Cohub conversation");
    assert_eq!(row.conversation.updated_at_unix_ms, Some(CACTIVITY));
    let Response::OpenConversation(opened) = app
        .execute(
            view.clone(),
            Command::OpenConversation {
                runtime_id: "cohub-1".into(),
                conversation_id: "cohub-1:space/session".into(),
            },
        )
        .unwrap()
    else {
        panic!("open");
    };
    let shown = opened.snapshot.unwrap().conversation;
    assert_eq!(shown.updated_at_unix_ms, Some(CACTIVITY));
    app.execute(
        view,
        Command::OrganizeConversations {
            conversations: vec![crate::ConversationReference {
                runtime_id: shown.runtime_id,
                conversation_id: shown.id,
                native_read_state: None,
                displayed_activity_unix_ms: shown.updated_at_unix_ms,
                displayed_content_version: None,
            }],
            change: crate::ConversationOrganizationChange::MarkRead,
        },
    )
    .unwrap();
    app.close(false).unwrap();
}

#[test]
fn cohub_observed_conversation_keeps_the_listed_activity() {
    let root = TempRoot::new("cohub-observed-activity");
    root.write("running", b"");
    root.write("active-history", b"");
    fs::write(root.join("cohub_history.mjs"), ACTIVITY_HELPER).unwrap();
    fs::write(
        root.join("cohub_rpc.mjs"),
        include_str!("../../../test-support/fixtures/cohub/address_rpc.py"),
    )
    .unwrap();
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-observed-activity".into());
    import_cohub_fixture_agent(&root, &app, &view);
    let id = "cohub-1:space/session";
    let execute = |command| app.execute(view.clone(), command);
    execute(Command::OpenConversation {
        runtime_id: "cohub-1".into(),
        conversation_id: id.into(),
    })
    .unwrap();
    execute(Command::SetObservedConversations {
        conversations: vec![ObservedConversation {
            runtime_id: "cohub-1".into(),
            conversation_id: id.into(),
        }],
    })
    .unwrap();
    let log = root.join("address-observations.log");
    assert!(velune_test_support::wait_until(
        Duration::from_secs(8),
        || { fs::read_to_string(&log).is_ok_and(|pids| pids.lines().count() == 1) }
    ));
    let Response::ReadSnapshot(result) = execute(Command::ReadSnapshot {
        runtime_id: "cohub-1".into(),
        conversation_id: id.into(),
    })
    .unwrap() else {
        panic!("snapshot");
    };
    assert_eq!(
        result.snapshot.unwrap().conversation.updated_at_unix_ms,
        Some(CACTIVITY)
    );
    app.close(false).unwrap();
}
