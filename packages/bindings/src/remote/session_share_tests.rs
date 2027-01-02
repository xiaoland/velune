use super::*;
use std::{fs, time::Duration};
use velune_application::Options;
use velune_application_api::{
    ComposedTurn, ModelSelection, NextTurnIntent, RuntimeTurnChoice, TurnChoice,
    conversation::EditPlacement,
};
use velune_test_support::TempRoot;

#[tokio::test]
async fn device_control_sends_saved_settings_and_manages_history_through_the_owner() {
    let root = TempRoot::new("mcp-session-control");
    let application = ApplicationService::open(Options {
        home_directory: root.dir("state"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("mcp-fixture".into());
    let runtime_id = "synthetic".to_owned();
    crate::remote::mcp_fixture::install(&application, view.clone(), &root, "MCP synthetic Codex");
    let control = DeviceControl {
        application: application.clone(),
        view,
    };
    let call = |command| control.execute(command, SendTarget::Composer);
    let created = call(Command::CreateConversation {
        runtime_id: runtime_id.clone(),
        cwd: Some(root.display().to_string()),
        temporary: false,
        project: None,
        selection: None,
    })
    .await
    .unwrap();
    let conversation_id = created["value"]["snapshot"]["conversation"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let selection = ModelSelection::Native {
        provider_id: Some("openai".into()),
        model_id: "fixture-model".into(),
    };
    call(Command::SetNextTurnIntent {
        intent: NextTurnIntent {
            conversation_id: conversation_id.clone(),
            runtime_id: Some(runtime_id.clone()),
            choices: vec![RuntimeTurnChoice {
                runtime_id: runtime_id.clone(),
                choice: TurnChoice {
                    model: Some(selection.clone()),
                    effort: Some("high".into()),
                    permission_mode: Some("read-only".into()),
                },
            }],
        },
    })
    .await
    .unwrap();
    let upload = call(Command::UploadAttachment {
        name: "test.txt".into(),
        bytes: b"fixture".to_vec(),
    })
    .await
    .unwrap();
    let uploaded = upload["value"]["reference"].as_str().unwrap().to_owned();
    call(Command::SendTurn {
        submission_id: None,
        source_runtime_id: runtime_id.clone(),
        target_runtime_id: runtime_id.clone(),
        conversation_id: conversation_id.clone(),
        selection: None,
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: "MCP first submission".into(),
            effort: None,
            permission_mode: None,
            attachments: vec![uploaded.clone()],
        },
    })
    .await
    .unwrap();
    let read = || {
        call(Command::ReadConversation {
            runtime_id: runtime_id.clone(),
            conversation_id: conversation_id.clone(),
        })
    };
    let mut snapshot = Value::Null;
    for _ in 0..100 {
        snapshot = read().await.unwrap()["value"]["snapshot"].clone();
        if snapshot["runState"] == "idle"
            && snapshot["messages"]
                .as_array()
                .is_some_and(|messages| !messages.is_empty())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let wire = fs::read_to_string(root.join("turns.jsonl")).unwrap();
    let sent: Value = serde_json::from_str(wire.trim()).unwrap();
    assert_eq!(sent["effort"], "high", "{sent}");
    assert_eq!(sent["model"], "fixture-model", "{sent}");
    assert_eq!(sent["sandboxPolicy"]["type"], "readOnly", "{sent}");
    assert!(
        sent["input"][0]["text"]
            .as_str()
            .unwrap()
            .contains("test.txt"),
        "{sent}"
    );
    let message_id = snapshot["messages"][0]["id"].as_str().unwrap().to_owned();
    let block_index = snapshot["messages"][0]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .position(|block| block["kind"] == "file")
        .unwrap() as u32;
    let attachment = call(Command::ReadAttachment {
        runtime_id: runtime_id.clone(),
        conversation_id: conversation_id.clone(),
        message_id: message_id.clone(),
        block_index,
        message_stamp: None,
        range: None,
    })
    .await
    .unwrap();
    assert_eq!(attachment["value"]["bytes"], "Zml4dHVyZQ==");
    assert!(attachment["value"].get("total_bytes").is_none());
    let part = call(Command::ReadAttachment {
        runtime_id: runtime_id.clone(),
        conversation_id: conversation_id.clone(),
        message_id: message_id.clone(),
        block_index,
        message_stamp: None,
        range: Some(velune_application_api::AttachmentRange {
            offset: 2,
            length: 3,
        }),
    })
    .await
    .unwrap();
    assert_eq!(part["value"]["bytes"], "eHR1");
    assert_eq!(part["value"]["total_bytes"], 7);
    let fork = call(Command::ForkConversation {
        runtime_id: runtime_id.clone(),
        conversation_id: conversation_id.clone(),
        message_id: message_id.clone(),
    })
    .await
    .unwrap();
    assert_ne!(
        fork["value"]["snapshot"]["conversation"]["id"],
        conversation_id
    );
    let snapshot = read().await.unwrap()["value"]["snapshot"].clone();
    let revision = snapshot["followUp"]["editable"][0]["revision"]
        .as_str()
        .unwrap_or_else(|| panic!("missing edit revision: {}", snapshot["followUp"]))
        .to_owned();
    call(Command::EditMessage {
        submission_id: None,
        runtime_id,
        conversation_id: conversation_id.clone(),
        message_id,
        placement: EditPlacement::InPlace,
        target_runtime_id: None,
        expected_revision: Some(revision),
        selection: Some(selection),
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: "MCP history edit".into(),
            effort: None,
            permission_mode: None,
            attachments: vec![],
        },
    })
    .await
    .unwrap();
    let trace = root.join("turns.jsonl");
    for _ in 0..100 {
        let inputs = fs::read_to_string(&trace).unwrap();
        if let Some(replacement) = inputs.lines().nth(1) {
            let replacement: Value = serde_json::from_str(replacement).unwrap();
            let text = replacement["input"][0]["text"].as_str().unwrap();
            assert!(
                text.contains("MCP history edit") && text.contains("test.txt"),
                "{text}"
            );
            application
                .bind_mcp_device("device-fixture".into())
                .unwrap();
            let conversation_ref = velune_mcp::Reference::new(
                "device-fixture",
                velune_mcp::Object::Conversation(conversation_id.clone()),
            )
            .to_string();
            let caller = || McpContext {
                principal: "gateway-fixture".into(),
                scope: velune_mcp::Scope::Device,
            };
            let unified_attachment = control
                .mcp(
                    caller(),
                    velune_mcp::Request::Attach(velune_mcp::Attach {
                        device: None,
                        conversation_ref: Some(conversation_ref.clone()),
                        name: "unified.txt".into(),
                        bytes: "Zml4dHVyZQ==".into(),
                    }),
                )
                .await
                .unwrap();
            let reference = unified_attachment["attachment_ref"].as_str().unwrap();
            let attachment = control
                .mcp(
                    caller(),
                    velune_mcp::Request::Read(velune_mcp::Read::new(reference.into())),
                )
                .await
                .unwrap();
            assert_eq!(attachment["bytes"], "Zml4dHVyZQ==");
            let request: velune_mcp::Submit = serde_json::from_value(json!({
                "target":{"conversation_ref":conversation_ref},
                "input":{"text":"MCP v2 attachment","attachments":[reference]},
                "idempotency_key":"second-send",
            }))
            .unwrap();
            let mut changes = control.mcp_event_changes().unwrap();
            let result = control
                .mcp(caller(), velune_mcp::Request::Submit(request))
                .await
                .unwrap();
            assert_eq!(result["conversation_ref"], conversation_ref);
            assert_eq!(result["delivery"], "pull");
            assert!(!result.to_string().contains("gateway-fixture"));
            tokio::time::timeout(Duration::from_secs(3), changes.changed())
                .await
                .unwrap()
                .unwrap();
            let inbox =
                velune_mcp::Request::Read(velune_mcp::Read::new(velune_mcp::INBOX_REF.into()));
            let terminal = control.mcp(caller(), inbox.clone()).await.unwrap();
            assert_eq!(terminal["events"][0]["turn_ref"], result["turn_ref"]);
            assert_eq!(terminal["events"][0]["type"], "turn.finished");
            let isolated = control
                .mcp(
                    McpContext {
                        principal: "other-delegation".into(),
                        scope: velune_mcp::Scope::Device,
                    },
                    inbox,
                )
                .await
                .unwrap();
            assert_eq!(isolated["events"], json!([]));
            let trace = fs::read_to_string(&trace).unwrap();
            let send: Value = serde_json::from_str(trace.lines().nth(2).unwrap()).unwrap();
            assert!(
                send["input"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("unified.txt")
            );
            application.close(true).unwrap();
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    application.close(true).unwrap();
    panic!("history edit did not dispatch");
}

#[cfg(target_os = "macos")]
#[test]
fn cohub_share_bindings_require_the_canonical_conversation_source() {
    use crate::{
        BindingRemoteOptions,
        cohub_address_tests::{ACCOUNT, CONVERSATION, CURRENT, OLD, UNKNOWN, addressed_app},
    };
    use velune_remote::{DiscoveryConfig, McpGatewayConfig, PathPolicy, RelayConfig};
    let root = TempRoot::new("cohub-binding-local-share");
    let app = addressed_app(&root);
    let endpoint = VeluneRemoteEndpoint::open(
        BindingRemoteOptions {
            identity_file: root.join("test-identity").to_string_lossy().into_owned(),
            state_file: root
                .join("test-remote-state.json")
                .to_string_lossy()
                .into_owned(),
            device_name: "Synthetic loopback endpoint".into(),
            relay: RelayConfig::default(),
            discovery: DiscoveryConfig::None,
            path_policy: PathPolicy::Automatic,
            bind_addresses: vec!["127.0.0.1:0".into()],
            request_timeout_ms: 5_000,
        },
        Some(app.clone()),
    )
    .unwrap();
    let gateway_endpoint = VeluneRemoteEndpoint::open(
        BindingRemoteOptions {
            identity_file: root
                .join("synthetic-gateway-identity")
                .to_string_lossy()
                .into_owned(),
            state_file: root
                .join("synthetic-gateway-state.json")
                .to_string_lossy()
                .into_owned(),
            device_name: "Synthetic gateway".into(),
            relay: RelayConfig::default(),
            discovery: DiscoveryConfig::None,
            path_policy: PathPolicy::Automatic,
            bind_addresses: vec!["127.0.0.1:0".into()],
            request_timeout_ms: 5_000,
        },
        None,
    )
    .unwrap();
    let gateway = gateway_endpoint.descriptor().unwrap().endpoint_id;
    let configuration = endpoint
        .update_mcp_gateway(
            Some(McpGatewayConfig {
                mcp_url: "https://fixture.invalid/mcp".into(),
                gateway_id: gateway.clone(),
            }),
            None,
        )
        .unwrap();
    for address in [ACCOUNT, CURRENT, UNKNOWN, OLD] {
        let share = endpoint.share_sessions_with_gateway(
            gateway.clone(),
            vec![BindingSessionShare {
                runtime_id: address.into(),
                conversation_id: CONVERSATION.into(),
                read: true,
                send: false,
                stop: false,
            }],
            configuration.revision,
        );
        let hapi = endpoint.start_hapi_share(0, address.into(), CONVERSATION.into());
        if address == ACCOUNT {
            assert!(!share.unwrap().is_empty());
            assert!(
                endpoint
                    .read_mcp_gateway()
                    .unwrap()
                    .authorization
                    .session_share
            );
            let hapi = hapi.unwrap();
            assert_eq!(
                endpoint.active_hapi_share_id().unwrap(),
                Some(hapi.id.clone())
            );
            endpoint.stop_hapi_share(hapi.id).unwrap();
            endpoint
                .revoke_gateway_session_share(gateway.clone())
                .unwrap();
        } else {
            assert!(
                matches!(share, Err(BindingError::Diagnostic { detail, failure_class: velune_application_api::FailureClass::Defect, .. }) if detail == "部分所选会话已不存在"),
                "{address}"
            );
            assert!(
                matches!(hapi, Err(BindingError::Diagnostic { code, .. }) if code == "configuration"),
                "{address}"
            );
            assert!(
                !endpoint
                    .read_mcp_gateway()
                    .unwrap()
                    .authorization
                    .session_share
            );
            assert!(endpoint.active_hapi_share_id().unwrap().is_none());
        }
    }
    endpoint.shutdown().unwrap();
    gateway_endpoint.shutdown().unwrap();
    app.shutdown().unwrap();
}

#[tokio::test]
async fn disabled_saved_target_fails_without_sending_to_command_target() {
    let root = TempRoot::new("share-disabled-saved-target");
    let application = ApplicationService::open(Options {
        home_directory: root.dir("state"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("share-fixture".into());
    crate::remote::mcp_fixture::install(&application, view.clone(), &root, "Available");
    let disabled: velune_application_api::config::RuntimeInstance = serde_json::from_value(json!({
        "id": "disabled", "name": "Disabled", "enabled": false,
        "typeId": "codex-0.166", "gatewayId": "default",
        "settings": {
            "binary": root.join("codex"),
            "nodeBinary": "/usr/bin/false",
            "agentDir": root.dir("disabled")
        }
    }))
    .unwrap();
    application
        .execute(view.clone(), Command::UpsertRuntime { runtime: disabled })
        .unwrap();
    let control = DeviceControl {
        application: application.clone(),
        view,
    };
    let created = control
        .execute(
            Command::CreateConversation {
                runtime_id: "synthetic".into(),
                cwd: Some(root.display().to_string()),
                temporary: false,
                project: None,
                selection: None,
            },
            SendTarget::Command,
        )
        .await
        .unwrap();
    let conversation_id = created["value"]["snapshot"]["conversation"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    control
        .execute(
            Command::SetNextTurnIntent {
                intent: NextTurnIntent {
                    conversation_id: conversation_id.clone(),
                    runtime_id: Some("disabled".into()),
                    choices: vec![],
                },
            },
            SendTarget::Command,
        )
        .await
        .unwrap();
    let error = control
        .execute(
            Command::SendTurn {
                submission_id: None,
                source_runtime_id: "synthetic".into(),
                target_runtime_id: "synthetic".into(),
                conversation_id,
                selection: None,
                turn: ComposedTurn {
                    text: "must not reach native agent".into(),
                    effort: None,
                    permission_mode: None,
                    attachments: vec![],
                    ignore_daily_limit: false,
                },
            },
            SendTarget::Composer,
        )
        .await
        .expect_err("disabled saved target was silently replaced");
    let encoded = serde_json::to_value(error).unwrap();
    assert_eq!(encoded["application"]["code"], "runtime_disabled");
    assert_eq!(encoded["application"]["class"], "defect");
    assert!(!root.join("turns.jsonl").exists());
    application.close(false).unwrap();
}

#[tokio::test]
async fn a_remote_command_without_a_model_keeps_the_follow_intent() {
    let root = TempRoot::new("remote-command-follow");
    let application = ApplicationService::open(Options {
        home_directory: root.dir("state"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("remote-command".into());
    crate::remote::mcp_fixture::install(&application, view.clone(), &root, "Available");
    let other = serde_json::from_value(json!({
        "id": "other-agent", "name": "Other", "enabled": false,
        "typeId": "codex-0.166", "gatewayId": "default",
        "settings": { "binary": root.join("codex"), "agentDir": root.dir("other") }
    }))
    .unwrap();
    application
        .execute(view.clone(), Command::UpsertRuntime { runtime: other })
        .unwrap();
    let control = DeviceControl {
        application: application.clone(),
        view,
    };
    let call = |command| control.execute(command, SendTarget::Command);
    let created = call(Command::CreateConversation {
        runtime_id: "synthetic".into(),
        cwd: Some(root.display().to_string()),
        temporary: false,
        project: None,
        selection: None,
    })
    .await
    .unwrap();
    let conversation_id = created["value"]["snapshot"]["conversation"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    call(Command::SetNextTurnIntent {
        intent: NextTurnIntent {
            conversation_id: conversation_id.clone(),
            runtime_id: Some("other-agent".into()),
            choices: vec![RuntimeTurnChoice {
                runtime_id: "synthetic".into(),
                choice: TurnChoice {
                    model: Some(ModelSelection::Native {
                        provider_id: Some("openai".into()),
                        model_id: "fixture-model".into(),
                    }),
                    effort: Some("high".into()),
                    permission_mode: Some("read-only".into()),
                },
            }],
        },
    })
    .await
    .unwrap();
    call(Command::SendTurn {
        submission_id: None,
        source_runtime_id: "synthetic".into(),
        target_runtime_id: "synthetic".into(),
        conversation_id,
        selection: None,
        turn: ComposedTurn {
            text: "explicit command follows its own target".into(),
            effort: None,
            permission_mode: None,
            attachments: vec![],
            ignore_daily_limit: false,
        },
    })
    .await
    .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let sent: Value = loop {
        if let Ok(wire) = fs::read_to_string(root.join("turns.jsonl"))
            && let Ok(sent) = serde_json::from_str(wire.trim())
        {
            break sent;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "missing native command"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(
        sent["input"][0]["text"],
        "explicit command follows its own target"
    );
    assert_eq!(sent["model"], Value::Null, "{sent}");
    assert_eq!(sent["effort"], Value::Null, "{sent}");
    assert_ne!(sent["sandboxPolicy"]["type"], "readOnly", "{sent}");
    application.close(true).unwrap();
}
