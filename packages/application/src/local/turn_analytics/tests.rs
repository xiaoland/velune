use super::*;

#[test]
fn context_window_comes_from_the_token_sample_or_exact_managed_model() {
    use crate::config::{
        ExecutionBackend, ModelRoute, ProviderDefinition, ProviderModel, RequestProfile,
    };
    use crate::{ModelSelection, Options};
    use velune_test_support::TempRoot;

    let home = TempRoot::new("turn-analytics-context");
    let mut app = crate::Application::open(Options {
        home_directory: home.dir("state"),
        resources_directory: home.dir("resources"),
    })
    .unwrap();
    app.runtime.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "pi".into(),
        name: "Pi".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: "gateway".into(),
        settings: Default::default(),
    }];
    let model = |key: &str, window| ProviderModel {
        record_key: key.into(),
        provider_model_id: "shared-id".into(),
        nickname: "Shared Label".into(),
        icon: None,
        context_window: Some(window),
        max_output_tokens: None,
        reasoning_levels: None,
        request_parameters: None,
        pi_projection: None,
    };
    app.runtime.gateways = vec![GatewayConfig {
        id: "gateway".into(),
        name: "Synthetic Gateway".into(),
        routes: vec![ModelRoute {
            enabled: true,
            record_key: "managed-route".into(),
            name: "Managed Route".into(),
            members: vec!["chosen-model".into(), "first-model".into()],
            strategy: crate::config::RoutingStrategy::Order,
            weights: Default::default(),
            sticky: Some(false),
            preference: None,
            standby: vec![],
            quota_limits: Default::default(),
        }],
        providers: vec![ProviderDefinition {
            enabled: true,
            id: "provider".into(),
            name: "Synthetic Provider".into(),
            protocol: Protocol::Responses,
            endpoint: "http://127.0.0.1:1/v1".into(),
            execution_backend: ExecutionBackend::Http,
            request_profile: RequestProfile::Native,
            quota_source: crate::config::ProviderQuotaSource::None,
            authentication: Default::default(),
            quota_authentication: Default::default(),
            billing: Default::default(),
            budget: None,
            quota_limits: Vec::new(),
            codex_client_version: None,
            models: vec![model("first-model", 1_000), model("chosen-model", 2_000)],
        }],
    }];
    let base: crate::conversation::ConversationSnapshot = serde_json::from_value(serde_json::json!({
            "revision": 1, "conversation": {"id": "session", "title": {"source": "untitled"}, "runtimeId": "pi"},
            "contextRuntimeId": "pi", "runState": "idle", "messages": [],
            "transcriptItems": [], "transcriptOutline": [], "transcriptMessageIdentities": [],
            "actions": {"canSend": true, "canCancel": false, "canSwitch": true}
        })).unwrap();
    let managed = |key: &str| ModelSelection::Managed {
        model_record_key: key.into(),
    };
    for (selection, reported_window, expected_window, edit_config) in [
        (managed("chosen-model"), None, Some(2_000), false),
        (managed("managed-route"), None, Some(2_000), false),
        (managed("chosen-model"), Some(3_000), Some(3_000), false),
        (managed("shared-id"), None, None, false),
        (
            ModelSelection::Native {
                provider_id: None,
                model_id: "shared-id".into(),
            },
            None,
            None,
            false,
        ),
        (managed("chosen-model"), None, Some(2_000), true),
    ] {
        let core = &mut app.runtime;
        core.session.set_history(base.clone());
        core.session.model_selection = Some(Some(selection));
        if edit_config {
            let runtime = core.runtime_instances[0].clone();
            let gateway = core.gateways[0].clone();
            let gateway = core
                .gateway_launch(&runtime, gateway, BTreeMap::new(), Some("session".into()))
                .start()
                .unwrap();
            let state = std::mem::take(&mut core.session.active_state);
            core.session.install_execution(
                state,
                execution::SessionExecution::managed(runtime, gateway),
            );
        }
        core.begin_turn_analytics(ExecutionKind::UserTurn);
        if edit_config {
            core.gateways[0].providers[0].models[1].context_window = Some(6_000);
        }
        let turn_id = core
            .session
            .turn_analytics
            .as_ref()
            .unwrap()
            .turn_id
            .clone();
        let view = core.session.history_mut().unwrap();
        view.executions.begin(ExecutionKind::UserTurn, false);
        for (id, tokens, window) in [
            ("old-pair", Some(100), Some(4_000)),
            ("latest-tokens", Some(500), reported_window),
            ("window-only", None, Some(5_000)),
        ] {
            let mut message: crate::conversation::Message =
                serde_json::from_value(serde_json::json!({
                    "id": id, "role": "assistant", "completed": true, "blocks": []
                }))
                .unwrap();
            message.turn_usage = Some(crate::conversation::TurnUsage {
                context_tokens: tokens,
                context_window: window,
                ..Default::default()
            });
            view.messages.push(message);
            view.executions.attach(id);
        }
        let activity = view.executions.current.clone().unwrap();
        core.finish_turn_analytics(
            Some(&activity.id),
            Some(&activity.execution_id),
            Some(TurnOutcome::Completed),
        );
        let detail = app.read_execution_turn_detail(&turn_id).unwrap().unwrap();
        assert_eq!(detail.turn.harness_context_tokens, Some(500));
        assert_eq!(detail.turn.harness_context_window, expected_window);
    }
}

#[test]
fn merge_intervals_handles_overlaps_clamping_and_disjoint_spans() {
    assert_eq!(merge_intervals(&[], 0, 100), 0);
    assert_eq!(merge_intervals(&[[200, 300], [50, 50]], 0, 100), 0);
    assert_eq!(
        merge_intervals(&[[-10, 30], [20, 50], [70, 150]], 0, 100),
        80
    );
    assert_eq!(merge_intervals(&[[10, 20], [30, 45]], 0, 100), 25);
}

#[test]
fn sanitization_removes_paths_and_shell_arguments() {
    assert_eq!(sanitize_conversation_id("conv-123"), "conv-123");
    let pi_id = "rt-pi:/Users/someone/secret/project/session.jsonl";
    let sanitized = sanitize_conversation_id(pi_id);
    assert!(sanitized.starts_with("rt-pi:redacted:"));
    assert!(!sanitized.contains('/'));
    assert_eq!(sanitized, sanitize_conversation_id(pi_id));

    assert_eq!(sanitize_tool_label("Read"), "Read");
    assert_eq!(sanitize_tool_label("文件修改"), "文件修改");
    let long_label = "工具".repeat(80);
    assert!(sanitize_tool_label(&long_label).len() < long_label.len());
    assert_eq!(
        sanitize_tool_label("cat /Users/alice/.ssh/id_rsa"),
        "命令执行"
    );
    assert_eq!(compaction_status("上下文压缩已取消"), "cancelled");
    assert_eq!(compaction_status("上下文压缩失败：timeout"), "failed");
    assert_eq!(compaction_status("上下文已压缩"), "completed");
}

#[test]
fn activity_cap_reserves_truncation_and_terminal_turn_end() {
    let mut tracker = ActiveTurnTracker {
        turn_id: "t1".into(),
        started_at_ms: 100,
        runtime_id: "rt".into(),
        runtime_name: "RT".into(),
        runtime_kind: "codex".into(),
        execution_location: "local".into(),
        execution_kind: ExecutionKind::UserTurn,
        conversation_id: "c1".into(),
        model_source: "managed".into(),
        model_record_key: None,
        model_label: None,
        effort: None,
        permission_mode: None,
        gateway_correlation_gap: None,
        project_id: String::new(),
        initial_activity_id: None,
        baseline_message_ids: BTreeSet::new(),
        dispatched: true,
        open_human_waits: BTreeMap::new(),
        human_wait_intervals: Vec::new(),
        open_tools: BTreeMap::new(),
        completed_tools: BTreeSet::new(),
        tool_intervals: Vec::new(),
        seen_retry_failures: BTreeSet::new(),
        observed_transient_failure_count: 0,
        observed_transient_retry_count: 0,
        seen_background_conversations: BTreeSet::new(),
        initial_background_conversations: 0,
        initial_unnamed_background_tasks: 0,
        max_unnamed_background_tasks: 0,
        activities: Vec::new(),
        dropped_activities: 0,
        next_seq: 0,
    };
    for idx in 0..(MAX_TURN_ACTIVITIES + 25) {
        tracker.push_activity(
            "tool",
            "Read",
            "completed",
            100 + idx as i64,
            Some(105 + idx as i64),
            None,
        );
    }
    tracker.push_terminal_turn_end("轮次完成", "completed", 999);
    assert_eq!(tracker.activities.len(), MAX_TURN_ACTIVITIES);
    assert!(tracker.dropped_activities > 0);
    assert_eq!(
        tracker.activities[MAX_TURN_ACTIVITIES - 2].kind,
        "truncation"
    );
    let last = tracker.activities.last().unwrap();
    assert_eq!(last.kind, "turn");
    assert_eq!(last.status, "completed");
    assert_eq!(last.ended_at_ms, Some(999));
}
