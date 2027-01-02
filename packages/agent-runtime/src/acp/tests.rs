use super::*;

#[test]
fn permission_projection_uses_effect_declared_by_agent() {
    let projected = |id: &'static str, kind| {
        let option = project_permission_option(wire::PermissionOption::new(id, id, kind));
        assert_eq!(option.id, id);
        option.approval_kind
    };
    assert_eq!(
        projected("allow", wire::PermissionOptionKind::AllowAlways),
        Some(ApprovalOptionKind::AllowAlways)
    );
    assert_eq!(
        projected("not-an-allow-id", wire::PermissionOptionKind::AllowOnce),
        Some(ApprovalOptionKind::AllowOnce)
    );
}

#[test]
fn auth_required_user_message_is_redacted_before_application_display() {
    let error = rpc_error(&json!({"code":-32000,
            "message":"Sign in again Authorization: Bearer acp-secret"}))
    .unwrap();
    assert_eq!(
        error.user_message(),
        Some("Sign in again Authorization: Bearer [redacted]")
    );
}

#[test]
fn rpc_error_keeps_code_message_and_native_data() {
    let error = rpc_error(&json!({"code":-32000,"message":"synthetic unavailable",
            "data":{"upstreamCode":"server_overloaded","requestId":"synthetic"}}))
    .unwrap();
    let text = error.to_string();
    for value in [
        "-32000",
        "synthetic unavailable",
        "server_overloaded",
        "requestId",
    ] {
        assert!(text.contains(value));
    }
    assert!(rpc_error(&json!({"code":"invalid","message":"bad"})).is_err());
}

pub(super) fn synthetic_client(mode: &str) -> (Client, velune_test_support::TempRoot) {
    let root = velune_test_support::TempRoot::new("acp-peer");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let helper = root.write("peer.py", include_str!("tests/peer.py"));
    let client = Client::connect(Config {
        binary: "/usr/bin/python3".into(),
        adapter: crate::acp_adapter::Adapter::Generic {
            args: vec![helper.to_string_lossy().into_owned(), mode.into()],
            environment: Default::default(),
        },
        execution: ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: Some(root.path().to_owned()),
        mcp_servers: vec![],
    })
    .unwrap();
    (client, root)
}

#[test]
fn elicitation_form_negotiates_and_routes_typed_reply_and_cancellation() {
    let (mut client, root) = synthetic_client("form");
    client.create(&root, "synthetic-acp").unwrap();
    for turn in 0..3 {
        client.send("question", &[]).unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        while client.snapshot().unwrap().pending_interactions.is_empty()
            && client.turn_running()
            && Instant::now() < deadline
        {
            client.poll().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if turn != 1 {
            let interaction = client.snapshot().unwrap().pending_interactions[0].clone();
            assert!(matches!(
                interaction.kind,
                InteractionKind::UserInput { .. }
            ));
            if turn == 0 {
                client
                    .reply(
                        &interaction.id,
                        RuntimeInteractionReply::Answers {
                            answers: vec![InteractionAnswer {
                                question_id: "count".into(),
                                values: vec!["2".into()],
                            }],
                        },
                    )
                    .unwrap();
            } else {
                client.cancel().unwrap();
            }
        }
        while client.turn_running() && Instant::now() < deadline {
            client.poll().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!client.turn_running());
        assert!(client.snapshot().unwrap().pending_interactions.is_empty());
    }
    client.shutdown().unwrap();
}

fn poll_until(client: &mut Client, ready: impl Fn(&Client) -> bool) -> Result<()> {
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while !ready(client) {
        assert!(
            Instant::now() < deadline,
            "ACP peer did not reach the expected state"
        );
        client.poll()?;
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(())
}

fn text_messages(snapshot: &ConversationSnapshot) -> Vec<&str> {
    snapshot
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| {
            if let MessageBlock::Text { text } = block {
                Some(text.as_str())
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn create_load_and_resume_use_the_confirmed_history_and_returned_model() {
    let (mut client, home) = synthetic_client("history");
    let created = client.create(&home, "synthetic-acp").unwrap();
    assert_eq!(created.conversation.id, "synthetic-acp:synthetic");
    assert_eq!(
        created.conversation.created_at_unix_ms,
        Some(1_767_323_045_000),
        "RFC3339 `_meta` creation time is authoritative"
    );
    assert_eq!(text_messages(&created), ["first second"]);
    assert_eq!(client.current_model_id(), Some("model/a"));
    client.select_model("model/b").unwrap();
    assert_eq!(client.current_model_id(), Some("model/b"));

    let saved_cwd = home.join("removed-worktree");
    assert!(!saved_cwd.exists());
    let loaded = client.load("loaded", &saved_cwd, "synthetic-acp").unwrap();
    assert_eq!(loaded.conversation.id, "synthetic-acp:loaded");
    assert_eq!(
        loaded.conversation.created_at_unix_ms,
        Some(1_706_933_106_000),
        "numeric seconds `_meta` creation time is normalized to milliseconds"
    );
    assert_eq!(loaded.conversation.cwd.as_deref(), saved_cwd.to_str());
    assert_eq!(text_messages(&loaded), ["authoritative replay"]);
    assert!(loaded.messages[0].completed);
    client.select_model("model/b").unwrap();
    assert!(
        client.config_options().iter().any(|option| {
            option.id == "thought_level" && option.value == ConfigValue::Select("deep".into())
        }),
        "reselecting the restored model reset the agent's reasoning level"
    );
    let resumed = client
        .resume("loaded", &saved_cwd, "synthetic-acp", 10)
        .unwrap();
    assert_eq!(resumed.conversation.id, "synthetic-acp:loaded");
    assert_eq!(resumed.conversation.cwd.as_deref(), saved_cwd.to_str());
    assert_eq!(resumed.conversation.created_at_unix_ms, None);
    assert!(text_messages(&resumed).is_empty());
    client.preserve_conversation_created(Some(42));
    assert_eq!(
        client.snapshot().unwrap().conversation.created_at_unix_ms,
        Some(42),
        "opening an existing session can continue the creation time already known locally"
    );
    client.preserve_conversation_created(Some(43));
    assert_eq!(
        client.snapshot().unwrap().conversation.created_at_unix_ms,
        Some(42),
        "a later open never replaces the established creation time"
    );
    client.shutdown().unwrap();
}

#[test]
fn session_list_reads_created_at_meta_in_each_supported_shape() {
    let (mut client, _) = synthetic_client("history");
    let (sessions, _) = client.list_sessions_with_pins(None, "runtime").unwrap();
    let created = sessions
        .iter()
        .map(|summary| (summary.id.as_str(), summary.created_at_unix_ms))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(
        created["runtime:listed-rfc"],
        Some(1_767_323_045_000),
        "RFC3339 creation metadata"
    );
    assert_eq!(
        created["runtime:listed-seconds"],
        Some(1_706_933_106_000),
        "numeric seconds creation metadata"
    );
    assert_eq!(
        created["runtime:listed-ms"],
        Some(1_706_933_106_000),
        "numeric milliseconds creation metadata"
    );
    client.shutdown().unwrap();
}

#[test]
fn unsuccessful_open_never_publishes_a_provisional_identity_or_history() {
    for method in ["create", "load", "resume"] {
        let (mut client, home) = synthetic_client("reject-open");
        let saved_cwd = home.join("removed-worktree");
        let (result, category, detail) = match method {
            "create" => (
                client.create(&home, "synthetic-acp"),
                "internal",
                "ACP 会话配置身份重复",
            ),
            "load" => (
                client.load("rejected", &saved_cwd, "synthetic-acp"),
                "rpc",
                "not opened",
            ),
            "resume" => (
                client.resume("rejected", &saved_cwd, "synthetic-acp", 0),
                "rpc",
                "not opened",
            ),
            _ => unreachable!(),
        };
        let error = result.expect_err("open must fail");
        assert_eq!(error.code(), category);
        assert!(error.to_string().contains(detail), "{method}: {error}");
        assert!(
            client.snapshot().is_none(),
            "{method} published a rejected session identity"
        );
        assert!(
            client
                .send("must not target the rejected session", &[])
                .unwrap_err()
                .to_string()
                .contains("连接已关闭")
        );
    }
}

#[test]
fn control_rejection_keeps_the_connection_and_turn_error_preserves_output() {
    let (mut client, home) = synthetic_client("reject");
    client.create(&home, "synthetic-acp").unwrap();
    let rejected = client.select_model("model/b").unwrap_err();
    assert_eq!(rejected.code(), "rpc");
    assert!(rejected.to_string().contains("synthetic rejected"));
    assert_eq!(client.current_model_id(), Some("model/a"));
    client.close_session().unwrap();

    let (mut client, home) = synthetic_client("prompt-error");
    client.create(&home, "synthetic-acp").unwrap();
    client.send("question", &[]).unwrap();
    poll_until(&mut client, |client| !client.turn_running()).unwrap();
    let snapshot = client.snapshot().unwrap();
    assert_eq!(snapshot.run_state, RunState::Failed);
    assert_eq!(text_messages(snapshot), ["question", "output before error"]);
    // The ACP fixture returns agent_message_chunk and a terminal RPC error.
    // Text in either response carries no native usage and must not invent any.
    assert!(
        snapshot
            .messages
            .iter()
            .all(|message| message.turn_usage.is_none())
    );
    let failure = snapshot
        .messages
        .iter()
        .flat_map(|m| &m.blocks)
        .find_map(|b| match b {
            MessageBlock::RuntimeFailure {
                failure, detail, ..
            } => Some((*failure, detail)),
            _ => None,
        })
        .expect("terminal ACP error becomes a typed failure");
    assert_eq!(failure.0, crate::conversation::RuntimeFailureKind::Other);
    assert!(failure.1.contains("after execution"), "{}", failure.1);
    assert!(failure.1.contains("toolRan"), "{}", failure.1);
    assert!(
        failure.1.contains("Authorization: Bearer [redacted]"),
        "{}",
        failure.1
    );
    assert!(!failure.1.contains("acp-secret"), "{}", failure.1);
    client.close_session().unwrap();
}

#[test]
fn acknowledged_config_survives_disconnect_and_unconfirmed_interactions_expire() {
    let (mut client, home) = synthetic_client("accepted-disconnect");
    client.create(&home, "synthetic-acp").unwrap();
    client.select_model("model/b").unwrap();
    assert_eq!(client.current_model_id(), Some("model/b"));
    assert_eq!(
        poll_until(&mut client, |_| false).unwrap_err().code(),
        "transport"
    );
    assert_eq!(client.current_model_id(), Some("model/b"));
    assert!(client.connection_closed());

    let (mut client, home) = synthetic_client("disconnect");
    client.create(&home, "synthetic-acp").unwrap();
    client.send("question", &[]).unwrap();
    poll_until(&mut client, |client| {
        !client.snapshot().unwrap().pending_interactions.is_empty()
    })
    .unwrap();
    let id = client.snapshot().unwrap().pending_interactions[0]
        .id
        .clone();
    home.touch("disconnect-now");
    assert_eq!(
        poll_until(&mut client, |_| false).unwrap_err().code(),
        "transport"
    );
    let snapshot = client.snapshot().unwrap();
    assert_eq!(snapshot.run_state, RunState::Failed);
    assert!(snapshot.pending_interactions.is_empty());
    assert_eq!(
        text_messages(snapshot),
        ["question", "output before disconnect"]
    );
    assert!(
        client
            .reply(&id, RuntimeInteractionReply::Cancel)
            .unwrap_err()
            .to_string()
            .contains("请求已失效")
    );
    client.poll().unwrap();
    assert!(client.connection_closed());
}

#[test]
fn live_permission_form_and_cancel_reach_their_own_peer_in_order() {
    let (mut client, home) = synthetic_client("live");
    client.create(&home, "synthetic-acp").unwrap();
    client.send("question", &[]).unwrap();
    poll_until(&mut client, |client| {
        client.snapshot().unwrap().pending_interactions.len() == 2
    })
    .unwrap();
    let pending = client.snapshot().unwrap().pending_interactions.clone();
    let (mut next, next_home) = synthetic_client("live");
    next.create(&next_home, "synthetic-acp").unwrap();
    next.send("question", &[]).unwrap();
    poll_until(&mut next, |c| {
        c.snapshot().unwrap().pending_interactions.len() == 2
    })
    .unwrap();
    assert!(
        next.reply(&pending[0].id, RuntimeInteractionReply::Cancel)
            .unwrap_err()
            .to_string()
            .contains("请求已失效")
    );
    assert_eq!(next.snapshot().unwrap().pending_interactions.len(), 2);
    next.shutdown().unwrap();

    for entry in pending {
        let reply = match entry.kind {
            InteractionKind::Approval { .. } => RuntimeInteractionReply::Decision {
                option_id: "yes".into(),
            },
            InteractionKind::UserInput { .. } => RuntimeInteractionReply::Answers {
                answers: vec![InteractionAnswer {
                    question_id: "value".into(),
                    values: vec!["answer".into()],
                }],
            },
            other => panic!("unexpected interaction: {other:?}"),
        };
        client.reply(&entry.id, reply).unwrap();
    }
    assert!(client.turn_running());
    client.cancel().unwrap();
    poll_until(&mut client, |client| !client.turn_running()).unwrap();
    let snapshot = client.snapshot().unwrap();
    assert_eq!(snapshot.run_state, RunState::Idle);
    assert!(snapshot.pending_interactions.is_empty());
    assert_eq!(
        text_messages(snapshot),
        ["question", "p deliveredq deliveredcancel delivered"]
    );
}

#[test]
fn same_wire_request_id_cannot_identify_both_a_permission_and_a_form() {
    for mode in ["duplicate-permission-first", "duplicate-elicitation-first"] {
        let (mut client, home) = synthetic_client(mode);
        client.create(&home, "synthetic-acp").unwrap();
        client.send("question", &[]).unwrap();
        let result = poll_until(&mut client, |client| {
            client.snapshot().unwrap().pending_interactions.len() > 1
        });
        let error = result
            .err()
            .unwrap_or_else(|| panic!("{mode}: published two interactions for one wire ID"));
        assert!(
            error.to_string().contains("ACP Agent 请求身份重复"),
            "{mode}: {error}"
        );
        let snapshot = client.snapshot().unwrap();
        assert!(snapshot.pending_interactions.is_empty());
        assert!(client.connection_closed());
        assert!(!home.exists("duplicate-reply"));
    }
}

#[test]
fn idle_form_remains_answerable_after_the_control_timeout() {
    let (mut client, home) = synthetic_client("idle-form");
    client.create(&home, "synthetic-acp").unwrap();
    poll_until(&mut client, |c| {
        !c.snapshot().unwrap().pending_interactions.is_empty()
    })
    .unwrap();
    let id = client.snapshot().unwrap().pending_interactions[0]
        .id
        .clone();
    std::thread::sleep(CONTROL_TIMEOUT + std::time::Duration::from_millis(100));
    client.poll().unwrap();
    client
        .reply(
            &id,
            RuntimeInteractionReply::Answers {
                answers: vec![InteractionAnswer {
                    question_id: "value".into(),
                    values: vec!["still here".into()],
                }],
            },
        )
        .unwrap();
    poll_until(&mut client, |c| {
        text_messages(c.snapshot().unwrap()) == ["idle answer delivered"]
    })
    .unwrap();
    assert!(client.snapshot().unwrap().pending_interactions.is_empty());
    assert_eq!(home.read("reply-count"), "1");
    client.shutdown().unwrap();
}

#[cfg(unix)]
#[test]
fn acp_launch_inherits_governance_with_explicit_harness_overrides() {
    use crate::execution::{RuntimeEnvironmentSettings, RuntimeProxySettings};

    let root = velune_test_support::TempRoot::new("acp-governance");
    let helper = root.write("peer.py", include_str!("tests/peer.py"));
    let _client = Client::connect(Config {
        binary: "/usr/bin/python3".into(),
        adapter: crate::acp_adapter::Adapter::Generic {
            args: vec![helper.to_string_lossy().into_owned(), "governance".into()],
            environment: BTreeMap::from([
                ("HTTPS_PROXY".into(), "https://harness.example".into()),
                ("NO_PROXY".into(), "".into()),
                ("LANG".into(), "C".into()),
            ]),
        },
        execution: ExecutionTarget::Local,
        environment_settings: RuntimeEnvironmentSettings {
            proxy: Some(RuntimeProxySettings {
                https_proxy: Some("https://environment.example".into()),
                no_proxy: Some("localhost,.internal.example".into()),
                ..Default::default()
            }),
            timezone: Some("Etc/UTC".into()),
            locale: Some("en_US.UTF-8".into()),
            compute_profile: None,
        },
        os_home: Some(root.path().to_owned()),
        mcp_servers: Vec::new(),
    })
    .unwrap();

    let launch: Value =
        serde_json::from_slice(&std::fs::read(root.path().join("launch.json")).unwrap()).unwrap();
    assert_eq!(
        launch,
        json!({
            "HTTPS_PROXY": "https://harness.example",
            "https_proxy": "https://harness.example",
            "NO_PROXY": "localhost,.internal.example",
            "no_proxy": "localhost,.internal.example",
            "TZ": "Etc/UTC",
            "LANG": "C",
            "LC_ALL": "C",
            "HOME": root.path(),
        })
    );
}

#[test]
fn user_resource_projection_preserves_text_input_evidence() {
    let (mut client, root) = synthetic_client("history");
    client.create(&root, "synthetic-acp").unwrap();
    let update = |content| json!({"sessionUpdate":"user_message_chunk", "messageId":"user-resource", "content":content});
    client
        .update(&update(json!({"type":"text","text":"check"})))
        .unwrap();
    let before = client
        .snapshot()
        .unwrap()
        .messages
        .iter()
        .find(|message| message.role == MessageRole::User)
        .unwrap()
        .clone();
    client
        .update(&update(
            json!({"type":"resource_link","name":"report.txt","uri":"file:///native/report.txt"}),
        ))
        .unwrap();
    let after = client
        .snapshot()
        .unwrap()
        .messages
        .iter()
        .find(|message| message.id == before.id)
        .unwrap();
    assert!(matches!(
        after.blocks.last(),
        Some(MessageBlock::Notice { .. })
    ));
    assert!(before.same_input_content(after));
}

#[test]
fn message_time_acp_live_chunks_and_load_replay() {
    let (mut client, root) = synthetic_client("history");
    client.create(&root, "synthetic-acp").unwrap();
    let update = |text| json!({"sessionUpdate":"user_message_chunk","messageId":"time-test","content":{"type":"text","text":text}});
    client.update(&update("a")).unwrap();
    let first = client
        .snapshot()
        .unwrap()
        .messages
        .last()
        .unwrap()
        .timestamp_unix_ms;
    assert!(first.is_some());
    client.update(&update("b")).unwrap();
    assert_eq!(
        client
            .snapshot()
            .unwrap()
            .messages
            .last()
            .unwrap()
            .timestamp_unix_ms,
        first
    );
    let loaded = client.load("loaded", &root, "synthetic-acp").unwrap();
    assert!(
        loaded
            .messages
            .iter()
            .all(|m| m.timestamp_unix_ms.is_none())
    );
}
