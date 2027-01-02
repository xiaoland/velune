use super::*;
use crate::conversation::{Message, MessageBlock, MessageRole};
use crate::local::execution::gateway_execution_tests::{provider, save, snapshot};
use crate::provider_authentication::AuthenticationMaterial;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use velune_test_support::TempRoot;

fn native(model_id: &str) -> ModelSelection {
    ModelSelection::Native {
        provider_id: Some("openai".into()),
        model_id: model_id.into(),
    }
}

fn managed(key: &str) -> ModelSelection {
    ModelSelection::Managed {
        model_record_key: key.into(),
    }
}

fn account_fixture(root: &TempRoot, same_account: bool) -> (crate::Application, RuntimeInstance) {
    // Credentials exist only inside this isolated fixture.
    let token = format!(
        "test.{}.test",
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&serde_json::json!({"sub": "subject"})).unwrap())
    );
    let auth = serde_json::json!({
        "auth_mode": "chatgpt",
        "tokens": {"id_token": token, "account_id": if same_account {"scope"} else {"other-scope"}}
    });
    let agent_dir = root.dir("agent");
    root.write("agent/auth.json", serde_json::to_vec(&auth).unwrap());
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    let mut draft = provider("original", crate::CODEX_SUBSCRIPTION_ENDPOINT);
    draft.models[0].provider_model_id = "model-a".into();
    let mut target = draft.models[0].clone();
    target.record_key = "target".into();
    target.nickname = "Target model".into();
    target.provider_model_id = "model-b".into();
    draft.models.push(target);
    save(core, draft, "synthetic");
    let provider = &mut core
        .gateways
        .iter_mut()
        .find(|gateway| gateway.id == "default")
        .unwrap()
        .providers[0];
    provider.authentication.material = AuthenticationMaterial::CodexSubscription {
        credential_id: "fixture".into(),
        configured: true,
    };
    let session = serde_json::json!({
        "generation": provider.authentication.generation,
        "access_token": "synthetic", "refresh_token": "synthetic",
        "id_token": token, "account_id": "scope", "expires_at": u64::MAX, "invalidated": false
    });
    root.dir("state/subscription-auth");
    root.write(
        "state/subscription-auth/fixture.json",
        serde_json::to_vec(&session).unwrap(),
    );
    let binary = root.executable(
        "agent/codex",
        include_str!("../../../../test-support/fixtures/codex/window_rpc.py"),
    );
    let runtime = RuntimeInstance {
        id: "codex".into(),
        name: "Codex".into(),
        gateway_id: "default".into(),
        enabled: true,
        type_id: RuntimeKind::Codex166,
        settings: [
            ("agentDir".into(), agent_dir.to_string_lossy().into_owned()),
            ("binary".into(), binary.to_string_lossy().into_owned()),
            ("nodeBinary".into(), "/usr/bin/false".into()),
        ]
        .into(),
    };
    core.runtime_instances.push(runtime.clone());
    (app, runtime)
}

const CONVERSATION: &str = "codex:00000000-0000-7000-8000-000000000040";

fn fixture_turn_settings(gateway: bool) -> TurnSettings {
    TurnSettings {
        runtime_id: Some("codex".into()),
        model: Some("model-a".into()),
        model_provider: Some(if gateway { "velune" } else { "openai" }.into()),
        model_selection: Some(if gateway {
            managed("original")
        } else {
            native("model-a")
        }),
        ..Default::default()
    }
}

fn history(core: &mut CoreRuntime, gateway: bool) {
    let mut view = snapshot(CONVERSATION);
    view.conversation.runtime_id = "codex".into();
    view.conversation.cwd = core
        .runtime_instances
        .iter()
        .find(|runtime| runtime.id == "codex")
        .and_then(|runtime| runtime.settings.get("agentDir").cloned());
    view.context_runtime_id = "codex".into();
    view.model_record_key = gateway.then(|| "original".into());
    view.messages.push(Message {
        id: "user".into(),
        role: MessageRole::User,
        completed: true,
        timestamp_unix_ms: None,
        timestamp_is_observed: false,
        blocks: vec![MessageBlock::Text {
            text: "synthetic".into(),
        }],
        turn_settings: Some(fixture_turn_settings(gateway)),
        turn_usage: None,
        branch_point: None,
        agent_source: None,
        phase: None,
        delivery: Default::default(),
    });
    core.present_history(view, None);
}

fn resolve(
    core: &mut CoreRuntime,
    runtime: &RuntimeInstance,
    selected: ModelSelection,
) -> ModelSelection {
    core.resolve_sending_options(
        runtime,
        None,
        CONVERSATION,
        Some(&selected),
        &crate::ComposedTurn {
            text: "synthetic".into(),
            ignore_daily_limit: false,
            effort: None,
            permission_mode: None,
            attachments: vec![],
        },
    )
    .unwrap()
    .selection()
    .unwrap()
    .clone()
}

fn next_turn_keys(core: &CoreRuntime, runtime: &RuntimeInstance) -> Vec<String> {
    core.conversation_next_turn_input(runtime, None, core.conversation_head().as_ref(), None)
        .unwrap()
        .same_account_model_keys
}

fn await_account_keys(core: &CoreRuntime, runtime: &RuntimeInstance, expected: &[&str]) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let _ = next_turn_keys(core, runtime);
        if core.provider_account.same_accounts.settled(&runtime.id) {
            assert_eq!(next_turn_keys(core, runtime), expected);
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "same-account observation did not finish"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn next_turn_has_no_same_account_annotation_before_observation() {
    use std::time::{Duration, Instant};
    let root = TempRoot::new("account-next-turn-observation");
    let (mut app, mut runtime) = account_fixture(&root, true);
    history(&mut app.runtime, false);
    // Run the normal SSH file protocol against a synthetic login with a slow transport.
    let ssh = root.executable(
        "ssh",
        r#"#!/bin/sh
here=${0%/*}
for arg do remote=$arg; done
touch "$here/ssh-started"
while [ ! -f "$here/ssh-release" ]; do sleep 0.05; done
exec /bin/sh -c "$remote"
"#,
    );
    runtime
        .set_execution(crate::RuntimeExecution {
            transport: crate::RuntimeTransport::Ssh {
                binary: ssh.to_string_lossy().into_owned(),
                destination: "fixture.invalid".into(),
                port: None,
            },
            remote_resources_directory: Some(root.path().to_string_lossy().into_owned()),
            ..Default::default()
        })
        .unwrap();
    assert!(
        !app.runtime
            .history_source_context(&runtime)
            .unwrap()
            .target
            .is_local()
    );

    let start = Instant::now();
    assert!(next_turn_keys(&app.runtime, &runtime).is_empty());
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "input waited for the remote account read"
    );
    let deadline = Instant::now() + Duration::from_secs(1);
    while !root.join("ssh-started").exists() {
        assert!(
            Instant::now() < deadline,
            "account observation did not start"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let preview_started = Instant::now();
    assert!(next_turn_keys(&app.runtime, &runtime).is_empty());
    // Queue presentation uses the same observation, even for an explicit model switch.
    assert!(
        app.runtime
            .codex_same_account_selection(&runtime, CONVERSATION, &managed("target"), true)
            .unwrap()
            .is_none()
    );
    assert!(
        preview_started.elapsed() < Duration::from_secs(1),
        "queue preview waited for the remote account read"
    );
    root.write("ssh-release", "");
    await_account_keys(&app.runtime, &runtime, &["original", "target"]);

    let original = root.read("agent/auth.json");
    let mut changed: serde_json::Value = serde_json::from_str(&original).unwrap();
    changed["tokens"]["account_id"] = serde_json::json!("another-account");
    root.write("agent/auth.json", serde_json::to_vec(&changed).unwrap());
    app.runtime.refresh_remote_same_account(&runtime);
    await_account_keys(&app.runtime, &runtime, &[]);
    root.write("agent/auth.json", original);
    app.runtime.refresh_remote_same_account(&runtime);
    await_account_keys(&app.runtime, &runtime, &["original", "target"]);
}

#[test]
fn local_login_change_invalidates_account_annotation_and_send_checks_current_login() {
    let root = TempRoot::new("account-next-turn-local-change");
    let (mut app, runtime) = account_fixture(&root, true);
    history(&mut app.runtime, false);
    assert!(next_turn_keys(&app.runtime, &runtime).is_empty());
    assert_eq!(
        resolve(&mut app.runtime, &runtime, managed("target")),
        native("model-b")
    );
    await_account_keys(&app.runtime, &runtime, &["original", "target"]);

    let path = root.join("agent/auth.json");
    assert!(app.runtime.same_account_watch_paths().contains(&path));
    let original = root.read("agent/auth.json");
    let mut changed: serde_json::Value = serde_json::from_str(&original).unwrap();
    changed["tokens"]["account_id"] = serde_json::json!("another-account");
    root.write("agent/auth.json", serde_json::to_vec(&changed).unwrap());
    assert_eq!(
        resolve(&mut app.runtime, &runtime, managed("target")),
        managed("target")
    );
    app.runtime
        .same_account_files_changed(|candidate| candidate == path);
    await_account_keys(&app.runtime, &runtime, &[]);

    root.write("agent/auth.json", original);
    app.runtime
        .same_account_files_changed(|candidate| candidate == path);
    await_account_keys(&app.runtime, &runtime, &["original", "target"]);
}

#[test]
fn same_account_native_to_gateway_keeps_native_provider_and_selected_physical_model() {
    let root = TempRoot::new("account-native-to-gateway");
    let (mut app, runtime) = account_fixture(&root, true);
    history(&mut app.runtime, false);
    await_account_keys(&app.runtime, &runtime, &["original", "target"]);
    assert_eq!(
        resolve(&mut app.runtime, &runtime, managed("target")),
        native("model-b")
    );
    let queued = switch_request(managed("target"));
    let preview = app
        .runtime
        .resolve_turn_request_for(
            "codex",
            CONVERSATION,
            queued.selection.as_ref(),
            &queued.turn,
            TurnPurpose::QueuePreview,
        )
        .unwrap();
    assert_eq!(preview.selection(), Some(&native("model-b")));
}

#[test]
fn same_account_gateway_to_native_keeps_gateway_provider_and_selected_physical_model() {
    let root = TempRoot::new("account-gateway-to-native");
    let (mut app, runtime) = account_fixture(&root, true);
    history(&mut app.runtime, true);
    assert_eq!(
        resolve(&mut app.runtime, &runtime, native("model-b")),
        managed("target")
    );
}

#[test]
fn different_account_or_unavailable_identity_does_not_map_provider() {
    let root = TempRoot::new("account-different");
    let (mut app, runtime) = account_fixture(&root, false);
    assert!(app.runtime.same_account_model_keys(&runtime).is_empty());
    history(&mut app.runtime, false);
    assert_eq!(
        resolve(&mut app.runtime, &runtime, managed("target")),
        managed("target")
    );
    history(&mut app.runtime, true);
    assert_eq!(
        resolve(&mut app.runtime, &runtime, native("model-b")),
        native("model-b")
    );
    std::fs::remove_file(root.join("agent/auth.json")).unwrap();
    history(&mut app.runtime, false);
    assert_eq!(
        resolve(&mut app.runtime, &runtime, managed("target")),
        managed("target")
    );
}

#[test]
fn same_account_requires_subject_and_current_credential_generation() {
    let root = TempRoot::new("account-credential-identity");
    let (mut app, runtime) = account_fixture(&root, true);
    let mut auth: serde_json::Value = serde_json::from_str(&root.read("agent/auth.json")).unwrap();
    await_account_keys(&app.runtime, &runtime, &["original", "target"]);
    let original = auth.clone();
    auth["tokens"]["id_token"] = serde_json::json!(format!(
        "test.{}.test",
        URL_SAFE_NO_PAD.encode(b"{\"sub\":\"other-subject\"}")
    ));
    root.write("agent/auth.json", serde_json::to_vec(&auth).unwrap());
    app.runtime
        .same_account_files_changed(|path| path == root.join("agent/auth.json"));
    await_account_keys(&app.runtime, &runtime, &[]);

    root.write("agent/auth.json", serde_json::to_vec(&original).unwrap());
    app.runtime
        .same_account_files_changed(|path| path == root.join("agent/auth.json"));
    await_account_keys(&app.runtime, &runtime, &["original", "target"]);
    let credential = root.join("state/subscription-auth/fixture.json");
    let contents = root.read("state/subscription-auth/fixture.json");
    let mut changed: serde_json::Value = serde_json::from_str(&contents).unwrap();
    changed["invalidated"] = serde_json::json!(true);
    root.write(
        "state/subscription-auth/fixture.json",
        serde_json::to_vec(&changed).unwrap(),
    );
    app.runtime
        .same_account_files_changed(|path| path == credential);
    await_account_keys(&app.runtime, &runtime, &[]);
    root.write("state/subscription-auth/fixture.json", contents);
    app.runtime
        .same_account_files_changed(|path| path == credential);
    await_account_keys(&app.runtime, &runtime, &["original", "target"]);
    let provider = &mut app
        .runtime
        .gateways
        .iter_mut()
        .find(|gateway| gateway.id == "default")
        .unwrap()
        .providers[0];
    provider.authentication.generation += 1;
    app.runtime
        .provider_account
        .configure(&app.runtime.gateways);
    await_account_keys(&app.runtime, &runtime, &[]);
}

fn encrypted_history(root: &TempRoot, core: &mut CoreRuntime, gateway: bool) {
    root.write(
        "agent/thread-provider",
        if gateway { "velune" } else { "openai" },
    );
    root.write("agent/rollout.jsonl", r#"{"type":"compacted","payload":{"message":"","replacement_history":[{"type":"message","role":"user","content":[{"type":"input_text","text":"synthetic"}]},{"type":"compaction","encrypted_content":"synthetic-only"}]}}
"#);
    core.focus_conversation(CONVERSATION);
    history(core, gateway);
    // A remote follow-up is admitted only after the native control observation.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match core.observed_input_access() {
            crate::conversation::InputAccess::Editable => break,
            crate::conversation::InputAccess::CheckingControl
                if std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            access => panic!("synthetic conversation control unavailable: {access:?}"),
        }
    }
}

fn switch_request(selection: ModelSelection) -> crate::local::TurnRequest {
    crate::local::TurnRequest {
        question_id: None,
        submission_id: None,
        cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
        source_runtime_id: "codex".into(),
        conversation_id: CONVERSATION.into(),
        runtime_id: "codex".into(),
        selection: Some(selection),
        turn: crate::ComposedTurn {
            text: "synthetic follow-up".into(),
            ignore_daily_limit: false,
            effort: None,
            permission_mode: None,
            attachments: vec![],
        },
    }
}

fn send_switch(
    core: &mut CoreRuntime,
    selection: ModelSelection,
) -> Result<crate::SnapshotResult, RuntimeError> {
    core.send_turn(switch_request(selection))
}

#[test]
fn same_account_switches_send_to_original_thread_even_with_encrypted_history() {
    for gateway in [false, true] {
        let root = TempRoot::new("same-account-in-place");
        let (mut app, _runtime) = account_fixture(&root, true);
        let core = &mut app.runtime;
        encrypted_history(&root, core, gateway);
        let result = send_switch(
            core,
            if gateway {
                native("model-b")
            } else {
                managed("target")
            },
        )
        .unwrap();
        assert!(result.continuation.is_none());
        assert_eq!(core.session.conversation_id(), Some(CONVERSATION));
        let prompts: serde_json::Value =
            serde_json::from_str(&root.read("agent/prompts.json")).unwrap();
        assert_eq!(prompts.as_array().unwrap().len(), 1);
        assert_eq!(
            prompts[0]["threadId"],
            CONVERSATION.split_once(':').unwrap().1
        );
        assert_eq!(prompts[0]["model"], "model-b");
        app.close_stopping_work().unwrap();
    }
}

#[test]
fn different_account_encrypted_history_explains_target_and_keep_current() {
    let root = TempRoot::new("different-account-encrypted");
    let (mut app, _runtime) = account_fixture(&root, false);
    let core = &mut app.runtime;
    encrypted_history(&root, core, false);
    let error = send_switch(core, managed("target")).unwrap_err();
    let RuntimeError::Contract(failure) = error else {
        panic!("expected encrypted history failure, got {error:?}")
    };
    assert_eq!(failure.code, "portable_summary_required");
    assert!(failure.message.contains("Target model"));
    assert!(failure.message.contains("沿用当前"));
    assert!(!root.exists("agent/prompts.json"));
    assert_eq!(core.session.conversation_id(), Some(CONVERSATION));
}

#[test]
fn same_account_reverse_without_a_unique_model_stops_before_handoff() {
    let root = TempRoot::new("same-account-ambiguous");
    let (mut app, _runtime) = account_fixture(&root, true);
    let core = &mut app.runtime;
    encrypted_history(&root, core, true);
    let provider = &mut core
        .gateways
        .iter_mut()
        .find(|gateway| gateway.id == "default")
        .unwrap()
        .providers[0];
    let mut duplicate = provider.models[1].clone();
    duplicate.record_key = "duplicate".into();
    provider.models.push(duplicate);
    let failure = send_switch(core, native("model-b")).unwrap_err();
    assert!(
        failure.to_string().contains("没有唯一对应的模型"),
        "unexpected failure: {failure:?}"
    );
    assert!(!root.exists("agent/prompts.json"));
}

#[test]
fn same_account_queued_switch_dispatches_on_original_thread() {
    for gateway in [false, true] {
        let root = TempRoot::new("same-account-queued-switch");
        let (mut app, _) = account_fixture(&root, true);
        let core = &mut app.runtime;
        encrypted_history(&root, core, gateway);
        let request = switch_request(if gateway {
            native("model-b")
        } else {
            managed("target")
        });
        core.queue_after_work(request, None);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !core.session.send_queue.is_empty() {
            core.send_next_queued();
            core.drain_sessions().unwrap();
            assert!(
                std::time::Instant::now() < deadline,
                "queue did not dispatch: {:?}",
                core.current_snapshot().unwrap().follow_up
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(core.session.send_queue.is_empty());
        assert!(core.session.logical_projection.is_none());
        assert_eq!(core.session.conversation_id(), Some(CONVERSATION));
        let prompts: serde_json::Value =
            serde_json::from_str(&root.read("agent/prompts.json")).unwrap();
        assert_eq!(prompts.as_array().unwrap().len(), 1);
        assert_eq!(
            prompts[0]["threadId"],
            CONVERSATION.split_once(':').unwrap().1
        );
        assert_eq!(prompts[0]["model"], "model-b");
        app.close_stopping_work().unwrap();
    }
}

#[test]
fn same_account_edited_resend_and_fork_use_original_provider() {
    use crate::conversation::EditPlacement;
    for gateway in [false, true] {
        for placement in [EditPlacement::InPlace, EditPlacement::Fork] {
            let root = TempRoot::new("same-account-edited-switch");
            let (mut app, _) = account_fixture(&root, true);
            let core = &mut app.runtime;
            encrypted_history(&root, core, gateway);
            root.write("agent/turns.json", "[399,400]");
            root.write("agent/allow-native-fork", "");
            let mut view = core.read_history("codex", CONVERSATION).unwrap();
            view.snapshot.model_record_key = gateway.then(|| "original".into());
            for message in &mut view.snapshot.messages {
                if message.role == MessageRole::User {
                    message.turn_settings = Some(fixture_turn_settings(gateway));
                }
            }
            core.present_history(view, None);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let view = loop {
                let view = core.current_snapshot().unwrap();
                if view.actions.input_access == crate::conversation::InputAccess::Editable {
                    break view;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(10));
            };
            let user = view
                .messages
                .iter()
                .rev()
                .find(|message| message.role == MessageRole::User)
                .unwrap();
            let choice = view
                .follow_up
                .editable
                .iter()
                .find(|choice| choice.message_id == user.id)
                .unwrap();
            let request = switch_request(if gateway {
                native("model-b")
            } else {
                managed("target")
            });
            let result = core
                .edit_message_for_test(
                    "codex",
                    CONVERSATION,
                    &user.id,
                    placement,
                    None,
                    choice.revision.as_deref(),
                    request.selection,
                    request.turn,
                    None,
                )
                .unwrap();
            assert!(result.continuation.is_none());
            assert!(core.session.logical_projection.is_none());
            let target = if placement == EditPlacement::Fork {
                assert!(root.exists("agent/fork-options.json"));
                let fork: serde_json::Value =
                    serde_json::from_str(&root.read("agent/fork-options.json")).unwrap();
                assert_eq!(fork["threadId"], CONVERSATION.split_once(':').unwrap().1);
                assert_eq!(fork["lastTurnId"], "399");
                assert_eq!(root.read("agent/turns.json"), "[399,400]");
                "codex:00000000-0000-7000-8000-000000000041"
            } else {
                assert!(!root.exists("agent/fork-options.json"));
                CONVERSATION
            };
            assert_eq!(core.session.conversation_id(), Some(target));
            let prompts: serde_json::Value =
                serde_json::from_str(&root.read("agent/prompts.json")).unwrap();
            assert_eq!(prompts.as_array().unwrap().len(), 1);
            assert_eq!(prompts[0]["threadId"], target.split_once(':').unwrap().1);
            assert_eq!(prompts[0]["model"], "model-b");
            app.close_stopping_work().unwrap();
        }
    }
}

#[test]
fn handoff_summary_admits_the_same_subscription_account_and_preserves_thread_provider() {
    for same_account in [true, false] {
        let root = TempRoot::new("handoff-summary-account");
        let (mut app, runtime) = account_fixture(&root, same_account);
        history(&mut app.runtime, false);
        let expected: &[&str] = if same_account {
            &["original", "target"]
        } else {
            &[]
        };
        await_account_keys(&app.runtime, &runtime, expected);
        let selected = app.runtime.handoff_summary_native_model(
            &runtime,
            CONVERSATION,
            "openai",
            &managed("target"),
            true,
        );
        if same_account {
            let model = selected.expect("the subscription uses the source thread account");
            assert_eq!(model.provider_id.as_deref(), Some("openai"));
            assert_eq!(model.id, "model-b");
        } else {
            assert!(selected.is_none());
        }
    }
}
