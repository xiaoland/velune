use super::*;

#[test]
fn analytics_gateway_metrics_use_their_eligible_samples() {
    let home = TempRoot::new("analytics-gateway-report");
    let app = open_application(&home);
    let mut primary = gateway_request("request", 1000, 1100);
    primary.first_output_ms = Some(50);
    primary.elapsed_ms = 150;
    let mut failover = gateway_request("request/2", 1100, 1300);
    failover.root_request_id = "request".into();
    failover.attempt_index = 2;
    failover.outcome = GatewayOutcome::Incomplete;
    failover.elapsed_ms = 250;
    failover.usage.input = Some(10);
    failover.usage.output = Some(20);
    failover.usage.cache_read_input = None;
    failover.usage.cached_input = Some(20);
    let mut failed = gateway_request("failed", 1300, 1500);
    failed.outcome = GatewayOutcome::Failed;
    failed.elapsed_ms = 350;
    failed.first_output_ms = Some(75);
    failed.usage.input = Some(0);
    failed.usage.output = Some(30);
    failed.usage.cache_read_input = Some(0);
    let mut incomplete = gateway_request("incomplete", 1500, 1580);
    incomplete.outcome = GatewayOutcome::Incomplete;
    incomplete.elapsed_ms = 100;
    incomplete.first_output_ms = Some(30);
    incomplete.usage.input = None;
    incomplete.usage.output = Some(8);
    incomplete.usage.cached_input = None;
    incomplete.usage.cache_read_input = None;
    for request in [primary, failover, failed, incomplete] {
        app.analytics.record(request);
    }

    let report = app
        .analytics_query(AnalyticsQuery {
            from_ms: 0,
            to_ms: 2_000,
            bucket_boundaries_ms: vec![0, 2_000],
            provider_id: None,
            model_record_key: None,
            request_limit: 10,
        })
        .unwrap();
    let totals = report.overview;
    assert_eq!(totals.first_output_reported_count, 3);
    assert_eq!(totals.first_output_p50_ms, Some(50));
    assert_eq!(totals.first_output_p95_ms, Some(75));
    assert_eq!(totals.elapsed_p50_ms, Some(150));
    assert_eq!(totals.elapsed_p95_ms, Some(350));
    assert_eq!(totals.eligible_speed_count, 3);
    assert_eq!(totals.output_tokens_per_second, Some(100.0));
    assert_eq!(totals.eligible_generation_speed_count, 2);
    assert_eq!(totals.generation_tokens_per_second, Some(180.0));
    assert_eq!(totals.cache_read_tokens, Some(60));
    assert_eq!(totals.cache_hit_ratio, Some(50.0 / 110.0));
    assert_eq!(totals.cache_hit_eligible_count, 2);
    assert_eq!(totals.request_count, 4);
    assert_eq!(totals.logical_request_count, 3);
    assert_eq!(totals.failover_attempt_count, 1);
    assert_eq!(report.trend[0].totals.first_output_p95_ms, Some(75));
    assert_eq!(
        report.providers[0].totals.cache_hit_ratio,
        Some(50.0 / 110.0)
    );
    assert_eq!(report.models[0].totals.logical_request_count, 3);

    let [incomplete, failed, failover, primary] = report.requests.as_slice() else {
        panic!("expected all four requests");
    };
    assert_eq!(incomplete.generation_tokens_per_second, Some(160.0));
    assert_eq!(failed.generation_tokens_per_second, None);
    assert_eq!(failover.generation_tokens_per_second, None);
    assert_eq!(failover.root_request_id, "request");
    assert_eq!(failover.attempt_index, 2);
    assert_eq!(primary.output_tokens_per_second, Some(100.0));
    assert_eq!(primary.generation_tokens_per_second, Some(200.0));
}

#[test]
fn analytics_interval_union_clamps_and_counts_only_new_coverage() {
    let intervals = [[145, 175], [80, 140], [170, 180], [135, 165], [130, 150]];
    assert_eq!(merge_intervals_ms(&intervals, 100, 200), 80);
    assert_eq!(
        merge_intervals_ms(&[[201, 205], [210, 205], [190, 220], [160, 160]], 100, 200),
        10,
    );
    assert_eq!(merge_intervals_ms(&[[1, 2], [2, 3], [4, 5]], 0, 10), 3);
    assert_eq!(merge_intervals_ms(&intervals, 200, 200), 0);
    assert_eq!(
        merge_intervals_ms(&[[i64::MIN, i64::MAX]], i64::MIN, i64::MAX),
        u64::MAX
    );
}

#[test]
fn analytics_execution_reports_and_details_preserve_provenance() {
    let home = TempRoot::new("analytics-execution-report");
    let app = open_application(&home);
    let managed = managed_turn();
    let native = TurnRow {
        turn_id: "native-turn".into(),
        conversation_id: "native-conversation".into(),
        runtime_id: "local-runtime".into(),
        runtime_name: "Local Runtime".into(),
        runtime_kind: "claude_code".into(),
        execution_location: "local".into(),
        execution_kind: "contextMaintenance".into(),
        model_source: "native".into(),
        model_record_key: None,
        effort: None,
        started_at_ms: 220,
        ended_at_ms: 280,
        wall_duration_ms: 60,
        human_wait_ms: 0,
        observed_tool_active_ms: None,
        human_wait_intervals_json: "[]".into(),
        tool_intervals_json: "[]".into(),
        outcome: "failed".into(),
        harness_input_tokens: Some(400),
        harness_output_tokens: Some(80),
        harness_cache_read_tokens: Some(0),
        harness_cache_write_tokens: Some(30),
        harness_reasoning_tokens: Some(12),
        harness_context_tokens: Some(500),
        harness_context_window: Some(200_000),
        harness_session_cost_micro_usd: Some(150),
        gateway_correlation_gap: None,
        project_id: None,
        ..managed.clone()
    };
    let older_native = TurnRow {
        turn_id: "older-native-turn".into(),
        started_at_ms: 60,
        ended_at_ms: 90,
        wall_duration_ms: 30,
        outcome: "unknown".into(),
        model_label: None,
        harness_input_tokens: Some(10),
        harness_output_tokens: Some(5),
        harness_session_cost_micro_usd: Some(100),
        ..native.clone()
    };
    app.analytics.record_turn(TurnAnalyticsRecord {
        turn: managed.clone(),
        activities: vec![
            TurnActivityRecord {
                seq: 2,
                kind: "tool".into(),
                label: "Tool".into(),
                status: "running".into(),
                started_at_ms: 170,
                ended_at_ms: None,
                duration_ms: None,
                reference_id: None,
                output_bytes: None,
            },
            TurnActivityRecord {
                seq: 1,
                kind: "tool".into(),
                label: "Earlier tool".into(),
                status: "completed".into(),
                started_at_ms: 145,
                ended_at_ms: Some(175),
                duration_ms: Some(30),
                reference_id: Some("tool-1".into()),
                output_bytes: None,
            },
        ],
    });
    for turn in [native, older_native] {
        app.analytics.record_turn(TurnAnalyticsRecord {
            turn,
            activities: Vec::new(),
        });
    }
    let mut primary = gateway_request("managed-request", 80, 140);
    primary.runtime_id = Some(managed.runtime_id.clone());
    primary.runtime_name = Some(managed.runtime_name.clone());
    primary.runtime_kind = Some(managed.runtime_kind.clone());
    primary.conversation_id = Some(managed.conversation_id.clone());
    primary.turn_id = Some(managed.turn_id.clone());
    primary.execution_location = Some(managed.execution_location.clone());
    primary.correlation_gap = managed.gateway_correlation_gap.clone();
    let mut failover = AnalyticsRecord {
        request_id: "managed-request/2".into(),
        attempt_index: 2,
        started_at_ms: 130,
        terminal_at_ms: 150,
        ..primary.clone()
    };
    failover.usage.input = Some(50);
    failover.usage.output = Some(20);
    failover.usage.cached_input = Some(10);
    failover.usage.cache_read_input = None;
    app.analytics.record(AnalyticsRecord {
        request_id: "uncorrelated-request".into(),
        turn_id: None,
        ..primary.clone()
    });
    app.analytics.record(primary);
    app.analytics.record(failover);

    let query = ExecutionAnalyticsQuery {
        from_ms: 90,
        to_ms: 281,
        runtime_id: None,
        model_source: None,
        model_label: None,
        effort: None,
        execution_location: None,
        outcome: None,
        turn_limit: 1,
    };
    let report = app.execution_analytics_query(query.clone()).unwrap();
    assert_eq!(report.turns.len(), 1);
    let latest = &report.turns[0];
    assert_eq!(latest.turn_id, "native-turn");
    assert_eq!(latest.model_source, AnalyticsModelSource::Native);
    assert_eq!(
        latest.execution_kind,
        ExecutionAnalyticsKind::ContextMaintenance
    );
    assert_eq!(latest.gateway_request_count, 0);
    assert_eq!(latest.gateway_model_active_ms, None);
    assert_eq!(latest.observed_tool_active_ms, None);
    assert_eq!(latest.gateway_input_tokens, None);
    assert_eq!(latest.harness_input_tokens, Some(400));
    assert_eq!(latest.harness_session_cost_micro_usd, Some(150));
    assert_eq!(latest.unattributed_ms, 60);

    let totals = report.overview;
    assert_eq!(totals.turn_count, 3);
    assert_eq!(totals.completed_count, 1);
    assert_eq!(totals.failed_count, 1);
    assert_eq!(totals.unknown_count, 1);
    assert_eq!(totals.completion_rate, Some(1.0 / 3.0));
    assert_eq!(totals.total_wall_ms, 190);
    assert_eq!(totals.wall_p50_ms, Some(60));
    assert_eq!(totals.wall_p95_ms, Some(100));
    assert_eq!(totals.total_gateway_model_ms, Some(50));
    assert_eq!(totals.gateway_model_covered_count, 1);
    assert_eq!(totals.total_human_wait_ms, 30);
    assert_eq!(totals.total_observed_tool_ms, Some(35));
    assert_eq!(totals.observed_tool_covered_count, 1);
    assert_eq!(totals.total_unattributed_ms, 110);
    assert_eq!(totals.tool_call_count, 9);
    assert_eq!(totals.tool_failed_count, 3);
    assert_eq!(totals.compaction_count, 6);
    assert_eq!(totals.runtime_failure_count, 12);
    assert_eq!(totals.runtime_retry_count, 15);
    assert_eq!(totals.sub_agent_count, 18);
    assert_eq!(totals.background_task_count, 21);
    assert_eq!(totals.gateway_request_count, 2);
    assert_eq!(totals.gateway_failover_count, 1);
    assert_eq!(totals.gateway_input_tokens, Some(150));
    assert_eq!(totals.gateway_output_tokens, Some(30));
    assert_eq!(totals.gateway_cache_read_tokens, Some(50));
    assert_eq!(totals.gateway_usage_covered_count, 1);
    assert_eq!(totals.harness_input_tokens, Some(417));
    assert_eq!(totals.harness_output_tokens, Some(93));
    assert_eq!(totals.harness_cache_read_tokens, Some(2));
    assert_eq!(totals.harness_usage_covered_count, 3);
    assert_eq!(totals.harness_cost_micro_usd, Some(150));
    assert_eq!(totals.harness_cost_covered_count, 2);
    assert!(report.storage_warning.is_none());
    assert_eq!(report.dropped_count, 0);

    assert_eq!(report.by_runtime.len(), 2);
    let runtime = report
        .by_runtime
        .iter()
        .find(|group| group.key == "remote-runtime")
        .unwrap();
    assert_eq!(runtime.name, "Remote Runtime");
    assert_eq!(runtime.subtitle.as_deref(), Some("codex（ssh）"));
    assert_eq!(runtime.totals.turn_count, 1);
    assert_eq!(report.by_model.len(), 3);
    for (source, subtitle) in [
        (AnalyticsModelSource::Managed, "托管模型"),
        (AnalyticsModelSource::Native, "原生模型"),
    ] {
        let model = report
            .by_model
            .iter()
            .find(|group| group.model_source == Some(source) && group.name == "Shared Model Label")
            .unwrap();
        assert_eq!(model.subtitle.as_deref(), Some(subtitle));
        assert_eq!(model.totals.turn_count, 1);
    }
    let unspecified = report
        .by_effort
        .iter()
        .find(|group| group.effort.is_none())
        .unwrap();
    assert_eq!(unspecified.name, "未指定");
    assert_eq!(unspecified.totals.turn_count, 2);
    assert_eq!(unspecified.totals.harness_cost_micro_usd, Some(150));
    assert_eq!(
        report
            .by_location
            .iter()
            .map(|group| group.name.as_str())
            .collect::<Vec<_>>(),
        ["本机", "SSH 远端"],
    );

    for (filtered, expected_count) in [
        (
            ExecutionAnalyticsQuery {
                runtime_id: Some("local-runtime".into()),
                ..query.clone()
            },
            2,
        ),
        (
            ExecutionAnalyticsQuery {
                model_source: Some(AnalyticsModelSource::Managed),
                ..query.clone()
            },
            1,
        ),
        (
            ExecutionAnalyticsQuery {
                model_label: Some("Shared Model Label".into()),
                ..query.clone()
            },
            2,
        ),
        (
            ExecutionAnalyticsQuery {
                effort: Some("high".into()),
                ..query.clone()
            },
            1,
        ),
        (
            ExecutionAnalyticsQuery {
                execution_location: Some("ssh".into()),
                ..query.clone()
            },
            1,
        ),
        (
            ExecutionAnalyticsQuery {
                outcome: Some(ExecutionAnalyticsOutcome::Unknown),
                ..query.clone()
            },
            1,
        ),
        (
            ExecutionAnalyticsQuery {
                to_ms: 280,
                ..query.clone()
            },
            2,
        ),
    ] {
        let filtered = app.execution_analytics_query(filtered).unwrap();
        assert_eq!(filtered.overview.turn_count, expected_count);
        assert_eq!(filtered.turns.len(), 1);
    }
    for invalid in [
        ExecutionAnalyticsQuery {
            turn_limit: 0,
            ..query.clone()
        },
        ExecutionAnalyticsQuery {
            to_ms: query.from_ms,
            ..query.clone()
        },
    ] {
        assert!(matches!(
            app.execution_analytics_query(invalid),
            Err(Error::Invalid(..))
        ));
    }

    check_execution_details(&app, &managed);
}

fn check_execution_details(app: &Application, managed: &TurnRow) {
    let detail = app
        .read_execution_turn_detail(&managed.turn_id)
        .unwrap()
        .unwrap();
    assert_eq!(detail.turn.execution_kind, ExecutionAnalyticsKind::UserTurn);
    assert_eq!(detail.turn.model_source, AnalyticsModelSource::Managed);
    assert_eq!(detail.turn.harness_input_tokens, Some(7));
    assert_eq!(detail.turn.gateway_input_tokens, Some(150));
    assert_eq!(detail.turn.gateway_model_active_ms, Some(50));
    assert_eq!(detail.turn.human_wait_ms, 30);
    assert_eq!(detail.turn.observed_tool_active_ms, Some(35));
    let wall = detail.turn.wall_duration_ms;
    assert_eq!(80 + detail.turn.unattributed_ms, wall);
    for phase in [
        detail.turn.gateway_model_active_ms.unwrap(),
        detail.turn.human_wait_ms,
        detail.turn.observed_tool_active_ms.unwrap(),
    ] {
        assert!(phase <= wall);
    }
    assert_eq!(
        detail
            .activities
            .iter()
            .map(|activity| activity.seq)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(detail.activities[0].reference_id.as_deref(), Some("tool-1"));
    assert_eq!(detail.activities[0].duration_ms, Some(30));
    assert_eq!(detail.activities[1].ended_at_ms, None);
    assert_eq!(detail.requests.len(), 2);
    assert_eq!(detail.requests[0].request_id, "managed-request");
    let failover = &detail.requests[1];
    assert_eq!(failover.root_request_id, "managed-request");
    assert_eq!(failover.attempt_index, 2);
    assert_eq!(failover.runtime_id.as_ref(), Some(&managed.runtime_id));
    assert_eq!(failover.runtime_name.as_ref(), Some(&managed.runtime_name));
    assert_eq!(failover.runtime_kind.as_ref(), Some(&managed.runtime_kind));
    assert_eq!(
        failover.conversation_id.as_ref(),
        Some(&managed.conversation_id)
    );
    assert_eq!(failover.turn_id.as_ref(), Some(&managed.turn_id));
    assert_eq!(
        failover.execution_location.as_ref(),
        Some(&managed.execution_location)
    );
    assert_eq!(failover.correlation_gap, managed.gateway_correlation_gap);
    let native_detail = app
        .read_execution_turn_detail("native-turn")
        .unwrap()
        .unwrap();
    assert!(native_detail.requests.is_empty());
    assert_eq!(native_detail.turn.harness_cache_write_tokens, Some(30));
    assert_eq!(native_detail.turn.harness_reasoning_tokens, Some(12));
    assert_eq!(native_detail.turn.harness_context_tokens, Some(500));
    assert_eq!(native_detail.turn.harness_context_window, Some(200_000));
    assert!(app.read_execution_turn_detail("missing").unwrap().is_none());
}

#[test]
fn analytics_corrupt_intervals_are_errors() {
    for turn in [
        TurnRow {
            human_wait_intervals_json: "invalid".into(),
            ..managed_turn()
        },
        TurnRow {
            tool_intervals_json: "[[123]]".into(),
            ..managed_turn()
        },
    ] {
        assert!(matches!(execution_turn(turn, &[]), Err(Error::Invalid(..))));
    }
}

#[test]
fn execution_query_handles_unspecified_filters_and_cost_session_resets() {
    let mut t1 = managed_turn();
    t1.turn_id = "turn-a1".into();
    t1.ended_at_ms = 1_000;
    t1.effort = None;
    t1.model_label = None;
    t1.harness_session_cost_micro_usd = Some(1_200_000);

    let mut t2 = managed_turn();
    t2.turn_id = "turn-a2-earlier-in-same-session".into();
    t2.ended_at_ms = 2_000;
    t2.effort = Some("high".into());
    t2.harness_session_cost_micro_usd = Some(200_000);

    let mut t3 = managed_turn();
    t3.turn_id = "turn-a2-later-in-same-session".into();
    t3.ended_at_ms = 3_000;
    t3.effort = Some("high".into());
    t3.harness_session_cost_micro_usd = Some(500_000);

    let base_query = ExecutionAnalyticsQuery {
        from_ms: 0,
        to_ms: 10_000,
        runtime_id: None,
        model_source: None,
        model_label: None,
        effort: Some(String::new()),
        execution_location: None,
        outcome: None,
        turn_limit: 50,
    };
    let sum_a2_plus_a1 = {
        let s3 = execution_turn(t3, &[]).unwrap();
        let s2 = execution_turn(t2, &[]).unwrap();
        let s1 = execution_turn(t1, &[]).unwrap();
        assert!(matches_execution_query(&s1, &base_query));
        assert!(!matches_execution_query(&s2, &base_query));
        let mut acc = ExecutionAccumulator::default();
        acc.add(&s3).unwrap();
        acc.add(&s2).unwrap();
        acc.add(&s1).unwrap();
        acc.finish()
    };
    assert_eq!(sum_a2_plus_a1.harness_cost_micro_usd, Some(1_700_000));
}
