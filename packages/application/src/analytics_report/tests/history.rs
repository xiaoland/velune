use super::*;

#[test]
fn analytics_context_zone_boundaries_and_gateway_provenance() {
    let home = TempRoot::new("analytics-context-source");
    let app = open_application(&home);
    for (id, tokens, window, gap, expected_tokens, zone, source) in [
        (
            "smart",
            Some(399),
            Some(1_000),
            None,
            Some(399),
            AnalyticsContextZone::Smart,
            AnalyticsContextSource::Harness,
        ),
        (
            "caution",
            Some(400),
            Some(1_000),
            None,
            Some(400),
            AnalyticsContextZone::Caution,
            AnalyticsContextSource::Harness,
        ),
        (
            "high",
            Some(500),
            Some(1_000),
            Some("gap"),
            Some(500),
            AnalyticsContextZone::High,
            AnalyticsContextSource::Harness,
        ),
        (
            "gateway",
            None,
            Some(1_000),
            None,
            Some(490),
            AnalyticsContextZone::Caution,
            AnalyticsContextSource::GatewayLastRequest,
        ),
        (
            "partial-latest",
            None,
            Some(1_000),
            None,
            None,
            AnalyticsContextZone::Unknown,
            AnalyticsContextSource::Unknown,
        ),
        (
            "gap",
            None,
            Some(1_000),
            Some("gap"),
            None,
            AnalyticsContextZone::Unknown,
            AnalyticsContextSource::Unknown,
        ),
        (
            "missing",
            Some(400),
            None,
            None,
            Some(400),
            AnalyticsContextZone::Unknown,
            AnalyticsContextSource::Unknown,
        ),
        (
            "zero",
            None,
            Some(0),
            None,
            None,
            AnalyticsContextZone::Unknown,
            AnalyticsContextSource::Unknown,
        ),
    ] {
        record_turn(
            &app,
            TurnRow {
                harness_context_window: window,
                gateway_correlation_gap: gap.map(str::to_owned),
                project_id: None,
                ..context_turn(id, "context-session", 100, tokens)
            },
        );

        for (suffix, start, input, complete, outcome) in [
            ("a", 140, 910, true, GatewayOutcome::Completed),
            ("b", 140, 480, true, GatewayOutcome::Completed),
            ("partial", 150, 890, false, GatewayOutcome::Completed),
            ("rejected", 160, 990, true, GatewayOutcome::Rejected),
        ] {
            if suffix == "partial" && id != "partial-latest" {
                continue;
            }
            let mut request = gateway_request(&format!("{id}-{suffix}"), start, start + 20);
            request.turn_id = Some(id.into());
            request.usage.input = Some(input);
            request.usage.output = complete.then_some(10);
            request.usage_complete = complete;
            request.outcome = outcome;
            app.analytics.record(request);
        }

        let turn = app.read_execution_turn_detail(id).unwrap().unwrap().turn;
        assert_eq!(turn.context_tokens, expected_tokens, "{id}");
        assert_eq!(turn.context_zone, Some(zone), "{id}");
        assert_eq!(turn.context_source, Some(source), "{id}");
        assert_eq!(
            turn.context_utilization_ratio.is_none(),
            zone == AnalyticsContextZone::Unknown,
            "{id}"
        );
    }
}

#[test]
fn analytics_compaction_drop_excludes_failed_and_cancelled_maintenance() {
    let home = TempRoot::new("analytics-maintenance-outcome");
    let app = open_application(&home);
    for outcome in ["failed", "cancelled", "completed"] {
        record_turn(
            &app,
            context_turn(&format!("{outcome}-before"), outcome, 100, Some(800)),
        );
        record_turn(
            &app,
            TurnRow {
                execution_kind: "contextMaintenance".into(),
                outcome: outcome.into(),
                ..context_turn(&format!("{outcome}-maintenance"), outcome, 300, Some(200))
            },
        );
    }
    let report = app
        .session_analytics_query(SessionAnalyticsQuery {
            from_ms: 0,
            to_ms: 1000,
            session_limit: 10,
        })
        .unwrap();
    assert_eq!(report.sessions.len(), 3);
    for session in report.sessions {
        assert_eq!(
            session.turns[1].context_drop_tokens,
            (session.conversation_id == "completed").then_some(600)
        );
    }
}

#[test]
fn analytics_cold_reload_respects_model_keys_and_unfiltered_session_adjacency() {
    let home = TempRoot::new("analytics-cold-reload-continuity");
    let app = open_application(&home);
    let row = |id, session, start, key: &str, warm| TurnRow {
        model_record_key: Some(key.into()),
        harness_input_tokens: Some(10_000),
        harness_cache_read_tokens: Some(if warm { 9_000 } else { 0 }),
        ..context_turn(id, session, start, None)
    };
    for turn in [
        row("key-a", "different-keys", 100, "model-a", true),
        row("key-b", "different-keys", 300_200, "model-b", false),
        row("first-a", "filtered", 100, "model-a", true),
        TurnRow {
            effort: Some("low".into()),
            ..row("intervening-b", "filtered", 200, "model-a", false)
        },
        row("later-a", "filtered", 300_200, "model-a", false),
        row("warm", "control", 100, "model-a", true),
        row("cold", "control", 300_200, "model-a", false),
    ] {
        record_turn(&app, turn);
    }
    let report = app
        .execution_analytics_query(ExecutionAnalyticsQuery {
            from_ms: 0,
            to_ms: 1_000_000,
            turn_limit: 10,
            effort: Some("high".into()),
            runtime_id: None,
            model_label: None,
            model_source: None,
            execution_location: None,
            outcome: None,
        })
        .unwrap();
    assert_eq!(report.turns.len(), 6);
    assert_eq!(report.cache_cold_reload_count, 1);
    assert_eq!(report.cache_cold_reload_uncached_tokens, 10_000);
}

#[test]
fn analytics_session_trajectory_and_comparison_use_chronological_segments() {
    let home = TempRoot::new("analytics-session-context");
    let app = open_application(&home);
    let turn = |id, start, tokens| context_turn(id, "left", start, tokens);
    for row in [
        TurnRow {
            execution_kind: "contextMaintenance".into(),
            ..turn("setup", 20, None)
        },
        TurnRow {
            harness_input_tokens: Some(10_000),
            harness_cache_read_tokens: Some(9_000),
            ..turn("first", 100, Some(390))
        },
        TurnRow {
            compaction_count: 1,
            harness_input_tokens: Some(1_000),
            harness_cache_read_tokens: Some(600),
            ..turn("second", 300_200, Some(300))
        },
        TurnRow {
            execution_kind: "contextMaintenance".into(),
            ..turn("maintenance", 300_350, None)
        },
        turn("after-maintenance", 300_500, Some(100)),
        TurnRow {
            runtime_id: "continued".into(),
            runtime_name: "Continued".into(),
            harness_input_tokens: Some(15_000),
            harness_cache_read_tokens: Some(15_000),
            ..turn("continued", 700_000, Some(900))
        },
        TurnRow {
            compaction_count: 1,
            harness_input_tokens: Some(10_000),
            harness_cache_read_tokens: Some(0),
            ..turn("switch-back", 1_100_000, Some(200))
        },
        context_turn("right", "right", 200, Some(550)),
        context_turn("unlinked", "", 210, Some(200)),
    ] {
        record_turn(&app, row);
    }
    let report = app
        .session_analytics_query(SessionAnalyticsQuery {
            from_ms: 0,
            to_ms: 2_000_000,
            session_limit: 1,
        })
        .unwrap();
    assert!(report.sessions_truncated);
    assert_eq!(report.unlinked_turn_count, 1);
    let left = &report.sessions[0];
    assert_eq!(left.conversation_id, "left");
    assert!(left.display_label.starts_with("Remote Runtime  "));
    assert_eq!(left.runtime_names, ["Remote Runtime", "Continued"]);
    assert!(left.is_multi_runtime);
    assert!(left.briefing_tax_confirmed);
    assert_eq!(left.briefing_tax_ratio, Some(0.39));
    assert_eq!(left.totals.turn_count, 7);
    assert_eq!(left.turns[2].idle_gap_ms, Some(300_000));
    assert_eq!(left.turns[2].context_drop_tokens, Some(90));
    assert!(left.turns[2].cache_cold_reload);
    assert_eq!(left.turns[3].context_drop_tokens, Some(200));
    assert_eq!(left.turns[6].context_drop_tokens, None);
    assert!(!left.turns[6].cache_cold_reload);
    assert_eq!(left.cache_cold_reload_count, 1);
    assert_eq!(left.cache_cold_reload_uncached_tokens, 400);

    let comparison = app
        .compare_sessions("left", "right", 101, 2_000_000)
        .unwrap()
        .unwrap();
    assert!(!comparison.left.briefing_tax_confirmed);
    assert_eq!(comparison.left.briefing_tax_ratio, None);
    assert!(!comparison.left.turns[0].cache_cold_reload);
    assert_eq!(comparison.right.briefing_tax_ratio, Some(0.55));
    assert!(
        app.compare_sessions("left", "missing", 0, 2_000_000)
            .unwrap()
            .is_none()
    );

    let report = app
        .execution_analytics_query(ExecutionAnalyticsQuery {
            from_ms: 0,
            to_ms: 2_000_000,
            turn_limit: 1,
            runtime_id: None,
            model_source: None,
            model_label: None,
            effort: None,
            execution_location: None,
            outcome: None,
        })
        .unwrap();
    assert_eq!(report.turns.len(), 1);
    assert_eq!(report.cache_cold_reload_count, 1);
    assert_eq!(report.cache_cold_reload_uncached_tokens, 400);
    assert_eq!(
        report
            .by_context_zone
            .iter()
            .map(|group| (group.context_zone, group.totals.turn_count))
            .collect::<Vec<_>>(),
        [
            (AnalyticsContextZone::Smart, 5),
            (AnalyticsContextZone::High, 2),
            (AnalyticsContextZone::Unknown, 2),
        ]
    );
}

#[test]
fn analytics_session_limits_preserve_totals_and_export_bounds_and_privacy() {
    use super::super::export::{
        MAX_EXPORT_BYTES, MAX_EXPORT_SESSIONS, MAX_EXPORT_TURNS_PER_SESSION, SCHEMA_VERSION,
    };

    let home = TempRoot::new("analytics-diagnostic-export");
    let app = open_application(&home);
    let private_id = "/Users/private/hidden/session.jsonl";
    for index in 0..=MAX_EXPORT_TURNS_PER_SESSION {
        let mut row = context_turn(
            &format!("private-turn-{index}"),
            private_id,
            index.into(),
            Some(500),
        );
        row.runtime_name = "/Users/private/runtime".into();
        row.model_label = Some("DO-NOT-EXPORT-MODEL-LABEL".into());
        app.analytics.record_turn(TurnAnalyticsRecord {
            turn: row,
            activities: vec![TurnActivityRecord {
                seq: 0,
                kind: "tool".into(),
                label: "DO-NOT-EXPORT-ACTIVITY".into(),
                status: "completed".into(),
                started_at_ms: index.into(),
                ended_at_ms: None,
                duration_ms: None,
                reference_id: Some(private_id.into()),
                output_bytes: None,
            }],
        });
    }
    app.analytics.barrier().unwrap();

    let report = app
        .session_analytics_query(SessionAnalyticsQuery {
            from_ms: 0,
            to_ms: 5_000,
            session_limit: 1,
        })
        .unwrap();
    let summary = &report.sessions[0];
    assert!(summary.turns_truncated);
    assert_eq!(summary.turns.len(), 200);
    assert_eq!(summary.totals.turn_count, 201);
    assert!(!summary.display_label.contains("/Users"));
    let one = app
        .export_execution_diagnostic(0, 5_000, Some(private_id))
        .unwrap();
    assert!(one.truncated);
    assert_eq!(one.schema_version, SCHEMA_VERSION);
    for private in ["/Users", "private-turn", "DO-NOT-EXPORT"] {
        assert!(!one.json.contains(private), "{private}");
    }
    let parsed: serde_json::Value = serde_json::from_str(&one.json).unwrap();
    assert_eq!(parsed["schema_version"], SCHEMA_VERSION);
    assert_eq!(parsed["truncation"]["turn_limit"], true);
    assert_eq!(parsed["truncation"]["byte_limit"], false);
    assert_eq!(
        parsed["sessions"][0]["turns"].as_array().unwrap().len(),
        200
    );

    for session in 0..=MAX_EXPORT_SESSIONS {
        let id = format!("session-{session}");
        for index in 0..30 {
            record_turn(
                &app,
                context_turn(&format!("{id}-{index}"), &id, 1_000 + index, Some(600)),
            );
        }
        app.analytics.barrier().unwrap();
    }
    let all = app.export_execution_diagnostic(0, 5_000, None).unwrap();
    assert!(all.truncated);
    assert!(all.json.len() <= MAX_EXPORT_BYTES);
    let parsed: serde_json::Value = serde_json::from_str(&all.json).unwrap();
    assert_eq!(parsed["truncated"], true);
    assert_eq!(parsed["truncation"]["session_limit"], true);
    assert_eq!(parsed["truncation"]["turn_limit"], true);
    assert_eq!(parsed["truncation"]["byte_limit"], true);
    assert!(parsed["sessions"].as_array().unwrap().len() <= MAX_EXPORT_SESSIONS as usize);

    let missing = app
        .export_execution_diagnostic(0, 5_000, Some("missing"))
        .unwrap();
    assert!(!missing.truncated);
    let parsed: serde_json::Value = serde_json::from_str(&missing.json).unwrap();
    assert_eq!(parsed["sessions"], serde_json::json!([]));
}

#[test]
fn analytics_cold_reload_uses_combined_uncached_and_creation_at_idle_boundary() {
    let home = TempRoot::new("analytics-cache-cold-reload");
    let app = open_application(&home);
    for (index, (gap, previous_read, current_read, expected)) in [
        (300_000, 400, 500, Some(500)),
        (299_999, 400, 500, None),
        (300_000, 399, 500, None),
        (300_000, 400, 501, None),
    ]
    .into_iter()
    .enumerate()
    {
        let conversation_id = format!("cache-{index}");
        let first = format!("{conversation_id}-warm");
        let second = format!("{conversation_id}-after-idle");
        for (id, start, read) in [
            (&first, 100, previous_read),
            (&second, 200 + gap, current_read),
        ] {
            record_turn(&app, context_turn(id, &conversation_id, start, None));
            let mut request = gateway_request(id, start, start + 50);
            request.turn_id = Some(id.clone());
            request.protocol = velune_gateway::Protocol::Messages;
            request.usage.input = Some(1_000);
            request.usage.cache_read_input = Some(read);
            request.usage.uncached_input = Some(100);
            request.usage.cache_creation_input = Some(900 - read);
            app.analytics.record(request);
        }
        let comparison = app
            .compare_sessions(&conversation_id, &conversation_id, 0, 500_000)
            .unwrap()
            .unwrap();
        let after_idle = &comparison.left.turns[1];
        assert_eq!(after_idle.cache_cold_reload, expected.is_some());
        assert_eq!(after_idle.cache_cold_reload_uncached_tokens, expected);
    }
}
