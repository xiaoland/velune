use super::*;

#[test]
fn following_the_current_runtime_cannot_create_a_new_segment() {
    assert!(!may_continue_in_runtime(false, true, false));
    assert!(!may_continue_in_runtime(true, true, true));
    assert!(!may_continue_in_runtime(true, false, false));
    assert!(may_continue_in_runtime(false, true, true));
    assert!(may_continue_in_runtime(false, false, false));
}

#[cfg(unix)]
#[test]
fn a_confirmed_gateway_history_without_a_record_key_can_follow_a_unique_model() {
    use crate::conversation::{Message, MessageBlock, MessageRole, TurnSettings};
    use crate::local::execution::gateway_execution_tests::{provider, save, snapshot};

    let root = velune_test_support::TempRoot::new("confirmed-gateway-history");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    save(
        core,
        provider("only", "http://127.0.0.1:1/v1"),
        "synthetic-test",
    );
    core.runtime_instances.push(RuntimeInstance {
        id: "codex".into(),
        enabled: true,
        name: "Codex".into(),
        gateway_id: "default".into(),
        type_id: RuntimeKind::Codex166,
        settings: Default::default(),
    });
    let id = "codex:history";
    let mut history = snapshot(id);
    history.conversation.runtime_id = "codex".into();
    history.context_runtime_id = "codex".into();
    history.messages.push(Message {
        id: "user".into(),
        role: MessageRole::User,
        completed: true,
        timestamp_unix_ms: None,
        timestamp_is_observed: false,
        blocks: vec![MessageBlock::Text {
            text: "synthetic".into(),
        }],
        turn_settings: Some(TurnSettings {
            model: Some("shared-model-name".into()),
            model_provider: Some("velune".into()),
            effort: Some("high".into()),
            ..Default::default()
        }),
        turn_usage: None,
        branch_point: None,
        agent_source: None,
        phase: None,
        delivery: Default::default(),
    });
    core.present_history(history.clone(), None);
    assert!(core.session.model_record_key.is_none());
    assert_eq!(
        core.following_model_selection("codex", id, None).unwrap(),
        Some(ModelSelection::Managed {
            model_record_key: "only".into()
        })
    );
    save(
        core,
        provider("other", "http://127.0.0.1:1/v1"),
        "synthetic-test",
    );
    core.present_history(history, None);
    assert!(
        core.following_model_selection("codex", id, None)
            .unwrap_err()
            .to_string()
            .contains("请在执行配置中选一个模型再发送")
    );
}
