use super::execution::merge_intervals_ms;
use super::*;
use crate::{
    Options,
    analytics::{TurnActivityRecord, TurnAnalyticsRecord, TurnRow},
};
use velune_gateway::{AnalyticsOutcome as GatewayOutcome, AnalyticsRecord, AnalyticsSink};
use velune_test_support::TempRoot;

mod executions;
mod history;
mod pricing;
use pricing::observed_scope;

fn open_application(home: &TempRoot) -> Application {
    Application::open(Options {
        home_directory: home.dir("state"),
        resources_directory: home.dir("resources"),
    })
    .unwrap()
}

fn gateway_request(id: &str, start: i64, end: i64) -> AnalyticsRecord {
    let elapsed_ms = end.abs_diff(start);
    let mut request = AnalyticsRecord {
        request_id: id.into(),
        root_request_id: id.into(),
        attempt_index: 1,
        runtime_id: None,
        runtime_name: None,
        runtime_kind: None,
        conversation_id: None,
        turn_id: None,
        execution_location: None,
        correlation_gap: None,
        project_id: None,
        provider_id: "provider".into(),
        provider_name: "Provider".into(),
        model_record_key: "model-key".into(),
        provider_model_id: "upstream".into(),
        protocol: velune_gateway::Protocol::Responses,
        started_at_ms: start,
        terminal_at_ms: end,
        elapsed_ms,
        first_output_ms: None,
        terminal_elapsed_ms: Some(elapsed_ms),
        status: Some(200),
        outcome: GatewayOutcome::Completed,
        usage: Default::default(),
        usage_reported: true,
        usage_complete: true,
        prompt: None,
        payload_bytes: None,
        timed_out: None,
    };
    request.usage.input = Some(100);
    request.usage.output = Some(10);
    request.usage.cached_input = Some(90);
    request.usage.cache_read_input = Some(40);
    request
}

fn managed_turn() -> TurnRow {
    TurnRow {
        turn_id: "managed-turn".into(),
        activity_id: "managed-activity".into(),
        execution_id: "managed-execution".into(),
        conversation_id: "managed-conversation".into(),
        runtime_id: "remote-runtime".into(),
        runtime_name: "Remote Runtime".into(),
        runtime_kind: "codex".into(),
        execution_location: "ssh".into(),
        execution_kind: "userTurn".into(),
        model_source: "managed".into(),
        model_record_key: Some("model-key".into()),
        model_label: Some("Shared Model Label".into()),
        effort: Some("high".into()),
        permission_mode: Some("ask".into()),
        started_at_ms: 100,
        ended_at_ms: 200,
        wall_duration_ms: 100,
        human_wait_ms: 30,
        observed_tool_active_ms: Some(35),
        human_wait_intervals_json: "[[150,165],[135,160],[240,260]]".into(),
        tool_intervals_json: "[[145,175],[170,180]]".into(),
        outcome: "completed".into(),
        tool_call_count: 3,
        tool_failed_count: 1,
        compaction_count: 2,
        runtime_failure_count: 4,
        runtime_retry_count: 5,
        sub_agent_count: 6,
        background_task_count: 7,
        harness_input_tokens: Some(7),
        harness_output_tokens: Some(8),
        harness_cache_read_tokens: Some(2),
        harness_cache_write_tokens: None,
        harness_reasoning_tokens: None,
        harness_context_tokens: None,
        harness_context_window: None,
        harness_session_cost_micro_usd: None,
        gateway_correlation_gap: Some("shared_runner_background_work".into()),
        project_id: None,
    }
}

#[test]
fn cohub_analytics_filters_keep_current_and_historical_agent_records_separate() {
    use velune_application_api::{
        ObservedAnalyticsQuery, ObservedAnalyticsResult, ObservedSource, UsageGrouping,
    };
    let home = TempRoot::new("cohub-address-analytics");
    let mut app = open_application(&home);
    let addresses = [
        "cohub-account",
        "cohub-account#claude@rt-current",
        "unknown-analytics-agent",
        "cohub-account#claude@rt-old",
    ];
    for (index, address) in addresses
        .into_iter()
        .enumerate()
        .filter(|(index, _)| *index != 2)
    {
        let mut turn = managed_turn();
        turn.turn_id = format!("source-{index}");
        turn.activity_id = format!("activity-{index}");
        turn.execution_id = format!("execution-{index}");
        turn.runtime_id = address.into();
        turn.runtime_kind = "cohub".into();
        turn.harness_input_tokens = Some(index as u64 + 10);
        app.analytics.record_turn(TurnAnalyticsRecord {
            turn,
            activities: Vec::new(),
        });
    }
    app.analytics.barrier().unwrap();
    let view = crate::ClientViewId("cohub-analytics-addresses".into());
    for (index, address) in addresses.into_iter().enumerate() {
        let query = ExecutionAnalyticsQuery {
            from_ms: 0,
            to_ms: 1_000,
            runtime_id: Some(address.into()),
            model_source: None,
            model_label: None,
            effort: None,
            execution_location: None,
            outcome: None,
            turn_limit: 10,
        };
        let crate::Response::QueryExecutionAnalytics(report) = app
            .execute_command(
                crate::Command::QueryExecutionAnalytics { query },
                false,
                &view,
            )
            .unwrap()
        else {
            panic!("expected an execution analytics report");
        };
        let expected = usize::from(index != 2);
        assert_eq!(report.turns.len(), expected, "{address}");
        if let Some(turn) = report.turns.first() {
            assert_eq!(turn.turn_id, format!("source-{index}"));
        }
        let mut scope = observed_scope();
        scope.runtime_id = Some(address.into());
        let result = app
            .execute_command(
                crate::Command::ReadObservedAnalytics {
                    query: ObservedAnalyticsQuery::Usage {
                        scope,
                        source: ObservedSource::Harness,
                        grouping: UsageGrouping::Agent,
                    },
                },
                false,
                &view,
            )
            .unwrap();
        let crate::Response::ReadObservedAnalytics(ObservedAnalyticsResult::Usage(usage)) = result
        else {
            panic!("expected observed Harness usage");
        };
        assert_eq!(usage.totals.observations, expected as u64, "{address}");
        assert_eq!(
            usage.totals.input_tokens,
            (expected != 0).then_some(index as u64 + 10),
            "{address}"
        );
    }
}

#[test]
fn analytics_nearest_rank_percentiles() {
    assert_eq!(percentile_u64(&[], 0.50), None);
    for (samples, median, p95) in [
        (vec![9], 9, 9),
        (vec![9, 12], 9, 12),
        ((1..=20).collect(), 10, 19),
    ] {
        assert_eq!(percentile_u64(&samples, 0.50), Some(median));
        assert_eq!(percentile_u64(&samples, 0.95), Some(p95));
    }
}

fn record_turn(app: &Application, turn: TurnRow) {
    app.analytics.record_turn(TurnAnalyticsRecord {
        turn,
        activities: Vec::new(),
    });
}

fn context_turn(id: &str, conversation_id: &str, start: i64, tokens: Option<u64>) -> TurnRow {
    TurnRow {
        turn_id: id.into(),
        conversation_id: conversation_id.into(),
        started_at_ms: start,
        ended_at_ms: start + 100,
        outcome: "completed".into(),
        compaction_count: 0,
        harness_context_tokens: tokens,
        harness_context_window: Some(1_000),
        gateway_correlation_gap: None,
        project_id: None,
        ..managed_turn()
    }
}

fn harness_comparison(app: &Application) -> velune_application_api::HarnessComparison {
    use velune_application_api::*;
    let ObservedAnalyticsResult::Harnesses(report) = app
        .read_observed_analytics(ObservedAnalyticsQuery::Harnesses {
            scope: observed_scope(),
        })
        .unwrap()
    else {
        panic!("harness comparison")
    };
    report
}

#[test]
fn harness_report_distinguishes_requests_turns_and_unassigned_history() {
    let home = TempRoot::new("harness-comparison");
    let app = open_application(&home);
    record_turn(&app, context_turn("first", "session", 100, Some(900)));
    record_turn(
        &app,
        TurnRow {
            runtime_id: "native".into(),
            model_source: "native".into(),
            harness_context_window: Some(2000),
            ..context_turn("native-first", "native-session", 100, Some(1800))
        },
    );
    record_turn(
        &app,
        TurnRow {
            runtime_id: "native".into(),
            model_source: "native".into(),
            compaction_count: 1,
            ..context_turn("native-next", "native-session", 300, Some(500))
        },
    );
    for (id, time, input, cached) in [
        ("newest", 170, 500, Some(100)),
        ("largest", 140, 1000, None),
        ("initial", 110, 100, Some(80)),
    ] {
        let mut row = gateway_request(id, time, time + 10);
        row.runtime_id = Some("remote-runtime".into());
        row.turn_id = Some("first".into());
        row.usage.input = Some(input);
        row.usage.cache_read_input = cached;
        row.usage.cached_input = None;
        if id != "largest" {
            row.payload_bytes = Some(velune_gateway::analytics::ContextPayloadBytes {
                system_tools: 100,
                current_input: 20,
                history: input,
                tool_results: 400,
            });
        }
        app.analytics.record(row);
    }
    app.analytics.record(gateway_request("legacy", 800, 820));

    let comparison = harness_comparison(&app);
    assert_eq!(comparison.unassigned_requests, 1);
    let [managed, native] = comparison.profiles.as_slice() else {
        panic!("two separate IDs with the same name")
    };
    assert_eq!(managed.name, native.name);
    assert_eq!(
        (
            managed.sessions,
            managed.turns,
            managed.gateway.request_count
        ),
        (1, 1, 3)
    );
    assert_eq!(managed.gateway.cache_hit_ratio, Some(0.3));
    assert_eq!(managed.gateway.cache_hit_eligible_count, 2);
    assert_eq!(managed.request_input.typical, Some(500));
    assert_eq!(managed.request_input.start_p50, Some(100));
    assert_eq!(managed.request_input.change_samples, 2);
    assert_eq!(managed.request_input.peak, Some(1000));
    assert_eq!(managed.request_input.peak_id.as_deref(), Some("largest"));
    assert_eq!(managed.latest_request_id.as_deref(), Some("newest"));
    assert!(managed.prompts.as_ref().unwrap().score.is_none());
    assert_eq!(managed.payload_samples, 2);
    assert_eq!(managed.payload.history_bytes, 600);
    assert_eq!(managed.payload.tool_result_bytes, 800);
    assert_eq!(native.gateway.request_count, 0);
    assert_eq!(native.request_input.typical, None);
    assert_eq!(
        (native.window_min, native.window_max),
        (Some(1000), Some(2000))
    );
    assert_eq!(native.turn_context.start_p50, Some(1800));
    assert_eq!(native.turn_cache_ratio, Some(2.0 / 7.0));
    assert_eq!(native.turn_cache_samples, 2);
    assert_eq!(native.turn_context.change_p50, Some(-1300));
    assert_eq!(native.turn_context.peak_id.as_deref(), Some("native-first"));
    assert_eq!(
        (
            native.sessions,
            native.turns,
            native.tool_calls,
            native.compactions
        ),
        (1, 2, 6, 1)
    );
}

#[test]
fn harness_report_never_promotes_a_later_sample_to_start_or_bridges_gaps() {
    let home = TempRoot::new("harness-edges");
    let app = open_application(&home);
    record_turn(&app, context_turn("before", "old", -300, Some(99)));
    record_turn(&app, context_turn("continued", "old", 100, Some(900)));
    record_turn(&app, context_turn("fresh", "new", 300, None));
    for (index, (turn, model, input)) in [
        ("continued", "a", Some(4000)),
        ("fresh", "a", None),
        ("fresh", "a", Some(800)),
        ("fresh", "b", Some(500)),
        ("fresh", "b", Some(510)),
        ("fresh", "b", Some(520)),
        ("fresh", "b", Some(530)),
        ("fresh", "b", Some(100)),
    ]
    .into_iter()
    .enumerate()
    {
        let ms = if index == 0 {
            110
        } else {
            300 + index as i64 * 10
        };
        let mut row = gateway_request(&format!("r{index}"), ms, ms + 5);
        row.runtime_id = Some("remote-runtime".into());
        row.turn_id = Some(turn.into());
        row.provider_model_id = model.into();
        row.usage.input = input;
        if index == 4 {
            row.root_request_id = "r3".into();
            row.attempt_index = 2;
        }
        if index == 5 {
            row.correlation_gap = Some("shared_runner_background_work".into());
        }
        app.analytics.record(row);
    }
    let comparison = harness_comparison(&app);
    let profile = &comparison.profiles[0];
    assert_eq!(profile.sessions, 2);
    assert_eq!(profile.turn_context.start_p50, None);
    assert_eq!(profile.request_input.start_p50, None);
    assert_eq!(profile.request_input.change_samples, 1);
    assert_eq!(profile.request_input.change_p50, Some(-430));
    assert_eq!(profile.payload_samples, 0);
    assert_eq!(profile.gateway.logical_request_count, 7);
}

#[test]
fn magpie_profiles_use_final_attempts_positive_growth_and_tool_sessions() {
    use velune_application_api::*;
    use velune_gateway::analytics::{Measure, Piece, PromptMeasure};
    let home = TempRoot::new("prompt-comparison");
    let app = open_application(&home);
    let measure = |tokens| Measure {
        count: 1,
        tokens,
        largest: tokens,
    };
    let mut failed = gateway_request("bad", 2, 3);
    failed.runtime_id = Some("h".into());
    failed.root_request_id = "r0".into();
    failed.outcome = GatewayOutcome::Failed;
    app.analytics.record(failed);
    for (i, n) in [
        20_000, 12_000, 21_000, 900, 10_000, 11_000, 13_000, 14_000, 15_000, 16_000, 17_000, 90_000,
    ]
    .into_iter()
    .enumerate()
    {
        let mut r = gateway_request(&format!("r{i}"), 10 + i as i64 * 3, 12 + i as i64 * 3);
        r.runtime_id = Some("h".into());
        r.conversation_id = Some("s".into());
        if i == 0 {
            r.attempt_index = 2;
        }
        r.usage.input = Some(n);
        r.usage.cached_input = (i != 1).then_some(n);
        r.usage.cache_read_input = None;
        let mut prompt = PromptMeasure {
            window: Some(100_000),
            ..Default::default()
        };
        if i != 3 {
            prompt.pieces.insert(Piece::Mcp, measure(5000));
            prompt.pieces.insert(Piece::System, measure(2000));
            prompt.pieces.insert(Piece::User, measure(n - 7000));
        } else {
            prompt.pieces.insert(Piece::User, measure(n));
        }
        r.prompt = Some(prompt);
        app.analytics.record(r);
    }
    let report = harness_comparison(&app);
    let p = report.profiles[0].prompts.as_ref().unwrap();
    assert_eq!((p.calls, p.errors, p.requests, p.sessions), (12, 0, 11, 1));
    assert_eq!(
        (p.typical, p.p90, p.baseline, p.mcp),
        (15_000, 21_000, Some(7000), Some(5000))
    );
    assert_eq!((p.compacts, p.growth, p.growth_samples), (1, Some(1000), 8));
    assert_eq!((p.cache_ratio, p.cache_samples), (Some(1.), 10));
    assert_eq!(p.score.as_ref().unwrap().total, 98);
    assert_eq!(
        p.tags,
        ["cache-friendly", "mcp-heavy", "near-full", "compacts"]
    );
    assert_eq!(p.history[0].points[3].request_id, "r4");
    assert!(p.history[0].points[3].compact);
    let ObservedAnalyticsResult::Usage(usage) = app
        .read_observed_analytics(ObservedAnalyticsQuery::Usage {
            scope: observed_scope(),
            source: ObservedSource::Gateway,
            grouping: UsageGrouping::Provider,
        })
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(usage.ranking[0].key, "provider");
    assert_eq!(usage.totals.observations, 13);
    assert_eq!(usage.totals.cache_read_tokens, Some(227_940));
}

#[test]
fn prompt_calibration_distinguishes_held_upstream_and_missing_usage() {
    use velune_application_api::*;
    use velune_gateway::analytics::{Measure, Piece, PromptMeasure};
    let home = TempRoot::new("prompt-calibration");
    let app = open_application(&home);
    for (id, input, held, expected) in [
        ("normal", Some(150), false, vec![30, 120]),
        ("no-usage", None, false, vec![20, 80]),
        ("held", Some(800), true, vec![20, 80, 700]),
        ("extra", Some(1124), false, vec![20, 80, 1024]),
    ] {
        let mut r = gateway_request(id, 30, 40);
        r.runtime_id = Some(id.into());
        r.usage.input = input;
        r.usage.cache_read_input = None;
        r.usage.cached_input = None;
        let mut prompt = PromptMeasure {
            held,
            ..Default::default()
        };
        for (kind, tokens) in [(Piece::Developer, 20), (Piece::Assistant, 80)] {
            prompt.pieces.insert(
                kind,
                Measure {
                    count: 1,
                    tokens,
                    largest: tokens,
                },
            );
        }
        r.prompt = Some(prompt);
        app.analytics.record(r);
        let ObservedAnalyticsResult::Request(Some(detail)) = app
            .read_observed_analytics(ObservedAnalyticsQuery::Request {
                request_id: id.into(),
            })
            .unwrap()
        else {
            panic!()
        };
        let split = detail.prompt.unwrap();
        assert_eq!(
            split.parts.iter().map(|p| p.tokens).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(split.counted, input.is_some());
        assert!(split.assumed_window);
        if expected.len() > 2 {
            assert_eq!(split.parts[2].kind, if held { "held" } else { "upstream" });
        }
    }
    for profile in harness_comparison(&app).profiles {
        let p = profile.prompts.unwrap();
        assert_eq!(p.score.unwrap().cache, 18);
        assert_eq!(p.window, 200_000);
        assert_eq!(p.assumed_windows, 1);
    }
}

// Reproduce the public lean and heavy input series in yetone/magpie
// 3e5d6c0 internal/gui/context_test.go with Velune's own persisted rows.
#[test]
fn magpie_reference_profiles_match_lean_and_heavy_sessions() {
    use velune_gateway::analytics::{Measure, Piece, PromptMeasure};
    let home = TempRoot::new("magpie-reference-series");
    let app = open_application(&home);
    for (agent, window, base, chats) in [
        ("lean", 272_000, 12_000, vec![1000, 3000, 6000, 8000]),
        (
            "heavy",
            200_000,
            70_000,
            vec![10_000, 40_000, 100_000, 5000, 20_000, 30_000],
        ),
    ] {
        for (i, chat) in chats.into_iter().enumerate() {
            let mut row = gateway_request(
                &format!("{agent}-{i}"),
                i as i64 * 10 + 1,
                i as i64 * 10 + 8,
            );
            row.runtime_id = Some(agent.into());
            row.conversation_id = Some("session".into());
            row.usage.input = Some(base + chat);
            row.usage.cache_read_input = Some(if agent == "lean" {
                (base + chat) * 9 / 10
            } else {
                1000
            });
            let mut prompt = PromptMeasure {
                window: Some(window),
                ..Default::default()
            };
            for (kind, tokens) in [
                (Piece::System, base / 2),
                (Piece::Tool, base / 10),
                (Piece::Mcp, base * 2 / 5),
                (Piece::User, chat),
            ] {
                prompt.pieces.insert(
                    kind,
                    Measure {
                        tokens,
                        count: 1,
                        largest: tokens,
                    },
                );
            }
            row.prompt = Some(prompt);
            app.analytics.record(row);
        }
    }
    for i in 0..3 {
        let mut failed = gateway_request(&format!("error-{i}"), 92, 98);
        failed.runtime_id = Some("heavy".into());
        failed.outcome = GatewayOutcome::Failed;
        failed.status = Some(529);
        app.analytics.record(failed);
    }
    let report = harness_comparison(&app);
    let heavy = report.profiles[0].prompts.as_ref().unwrap();
    assert_eq!((heavy.calls, heavy.errors, heavy.compacts), (9, 3, 1));
    assert_eq!(heavy.score.as_ref().unwrap().total, 0);
    assert_eq!(
        heavy.tags,
        [
            "cache-misses",
            "heavy-start",
            "mcp-heavy",
            "fills-fast",
            "near-full",
            "compacts",
            "flaky"
        ]
    );
    let lean = report.profiles[1].prompts.as_ref().unwrap();
    assert_eq!(
        (
            lean.requests,
            lean.typical,
            lean.p90,
            lean.baseline,
            lean.growth
        ),
        (4, 18000, 20000, Some(12000), Some(2000))
    );
    assert_eq!(lean.score.as_ref().unwrap().total, 100);
    assert_eq!(lean.tags, ["cache-friendly", "lean"]);
}
