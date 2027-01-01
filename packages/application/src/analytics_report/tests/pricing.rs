use super::*;

pub(super) fn observed_scope() -> velune_application_api::ObservedScope {
    velune_application_api::ObservedScope {
        from_ms: 0,
        to_ms: 100_000,
        day_boundaries_ms: vec![0, 50_000, 100_000],
        project_id: None,
        runtime_id: None,
        provider_id: None,
        model_key: None,
    }
}

#[test]
fn observed_ranks_are_full_range_and_session_peak_can_follow_turn_200() {
    use velune_application_api::*;
    let home = TempRoot::new("observed-full-range");
    let app = open_application(&home);
    let mut largest = context_turn("early-consumer", "largest-session", 100, Some(990));
    largest.harness_input_tokens = Some(9_999_999);
    record_turn(&app, largest);
    for index in 0..215 {
        record_turn(
            &app,
            context_turn(
                &format!("late-{index:03}"),
                "long-session",
                2_000 + index * 200,
                Some(if index == 214 { 980 } else { 240 }),
            ),
        );
        record_turn(
            &app,
            context_turn(
                &format!("other-{index:03}"),
                &format!("session-{index}"),
                55_000 + index * 150,
                Some(200),
            ),
        );
        if index % 30 == 0 {
            app.analytics.barrier().unwrap();
        }
    }
    let scope = observed_scope();
    let mut query = EvidenceQuery {
        scope: scope.clone(),
        kind: EvidenceKind::Session,
        filter: EvidenceFilter::default(),
        sort: EvidenceSort::InputTokens,
        cursor: None,
    };
    let ObservedAnalyticsResult::Evidence(first) = app
        .read_observed_analytics(ObservedAnalyticsQuery::Evidence {
            query: query.clone(),
        })
        .unwrap()
    else {
        panic!("evidence")
    };
    assert_eq!(first.sessions[0].conversation_id, "largest-session");
    assert_eq!(first.total, 217);
    assert_eq!(first.sessions.len(), 100);
    query.cursor = first.next_cursor.clone();
    let ObservedAnalyticsResult::Evidence(next) = app
        .read_observed_analytics(ObservedAnalyticsQuery::Evidence { query })
        .unwrap()
    else {
        panic!("evidence")
    };
    assert_eq!(next.sessions.len(), 100);
    assert!(!next.sessions.iter().any(|row| {
        first
            .sessions
            .iter()
            .any(|old| old.conversation_id == row.conversation_id)
    }));

    let ObservedAnalyticsResult::Session(Some(session)) = app
        .read_observed_analytics(ObservedAnalyticsQuery::Session {
            scope: scope.clone(),
            conversation_id: "long-session".into(),
            filter: EvidenceFilter::default(),
        })
        .unwrap()
    else {
        panic!("session")
    };
    assert_eq!(session.points.len(), 215);
    assert_eq!(session.rank.peak_turn_id.as_deref(), Some("late-214"));
    assert_eq!(session.rank.peak_ratio, Some(0.98));
    let ObservedAnalyticsResult::Context(context) = app
        .read_observed_analytics(ObservedAnalyticsQuery::Context { scope })
        .unwrap()
    else {
        panic!("context")
    };
    assert_eq!(context.turns, 431);
    assert_eq!(context.high_pressure, 2);
}

#[test]
fn observed_pricing_project_and_retry_payload_are_recorded_with_coverage() {
    use velune_application_api::*;
    let home = TempRoot::new("observed-cost");
    std::fs::write(
        home.dir("state").join("analytics-rates.json"),
        r#"{"rates":[
        {"providerId":"provider","modelRecordKey":"model-key","currency":"USD","version":"r1",
         "input":1000000,"output":2000000,"cacheRead":500000,"cacheCreation":3000000}
    ]}"#,
    )
    .unwrap();
    let app = open_application(&home);
    let t = TurnRow {
        project_id: Some("project:recorded".into()),
        ..managed_turn()
    };
    app.analytics.record_turn(TurnAnalyticsRecord {
        turn: t.clone(),
        activities: vec![TurnActivityRecord {
            seq: 1,
            kind: "tool".into(),
            label: "Read".into(),
            status: "completed".into(),
            started_at_ms: 120,
            ended_at_ms: Some(130),
            duration_ms: Some(10),
            reference_id: Some("stable-call-id".into()),
            output_bytes: Some("结果".len() as u64),
        }],
    });
    let mut retry = gateway_request("rate-limited/2", 120, 150);
    retry.root_request_id = "rate-limited".into();
    retry.attempt_index = 2;
    retry.first_output_ms = Some(5);
    retry.turn_id = Some(t.turn_id.clone());
    retry.conversation_id = Some(t.conversation_id);
    retry.payload_bytes = Some(velune_gateway::analytics::ContextPayloadBytes {
        system_tools: 21,
        current_input: 12,
        history: 300,
        tool_results: 6,
    });
    let mut limited = gateway_request("rate-limited", 65, 110);
    limited.status = Some(429);
    limited.outcome = GatewayOutcome::Failed;
    limited.usage_complete = false;
    let mut timeout = gateway_request("timeout", 66, 111);
    timeout.timed_out = Some(true);
    timeout.status = None;
    timeout.outcome = GatewayOutcome::Failed;
    timeout.usage_complete = false;
    for row in [limited, retry, timeout] {
        app.analytics.record(row);
    }
    let scope = observed_scope();
    let ObservedAnalyticsResult::Usage(usage) = app
        .read_observed_analytics(ObservedAnalyticsQuery::Usage {
            scope: scope.clone(),
            source: ObservedSource::Gateway,
            grouping: UsageGrouping::Project,
        })
        .unwrap()
    else {
        panic!("usage")
    };
    assert_eq!(usage.totals.observations, 3);
    assert_eq!(usage.totals.priced, 1);
    assert_eq!(usage.totals.costs[0].amount_micros, 100);
    assert_eq!(usage.totals.costs[0].rate_version, "r1");
    assert_eq!(
        usage
            .ranking
            .iter()
            .find(|r| r.key == "project:recorded")
            .unwrap()
            .totals
            .priced,
        1
    );
    assert_eq!(
        usage
            .ranking
            .iter()
            .find(|r| r.key.is_empty())
            .unwrap()
            .label,
        "项目未知"
    );

    let ObservedAnalyticsResult::Quality(quality) = app
        .read_observed_analytics(ObservedAnalyticsQuery::Quality {
            scope: scope.clone(),
            provider_model_id: Some("upstream".into()),
        })
        .unwrap()
    else {
        panic!("quality")
    };
    assert_eq!(
        (
            quality[0].rate_limited,
            quality[0].timeouts,
            quality[0].totals.completed_count
        ),
        (1, 1, 1)
    );
    assert_eq!(quality[0].generation_p50, Some(400.0));
    let filter = EvidenceFilter {
        issue: Some(RequestIssue::RateLimited),
        ..Default::default()
    };
    let ObservedAnalyticsResult::Evidence(requests) = app
        .read_observed_analytics(ObservedAnalyticsQuery::Evidence {
            query: EvidenceQuery {
                scope,
                kind: EvidenceKind::Request,
                filter,
                sort: EvidenceSort::Latency,
                cursor: None,
            },
        })
        .unwrap()
    else {
        panic!("requests")
    };
    assert_eq!(requests.total, 1);
    let ObservedAnalyticsResult::Request(Some(detail)) = app
        .read_observed_analytics(ObservedAnalyticsQuery::Request {
            request_id: requests.requests[0].value.request_id.clone(),
        })
        .unwrap()
    else {
        panic!("request")
    };
    assert!(detail.linked_turn_id.is_none());
    assert_eq!(
        detail
            .retry_chain
            .iter()
            .map(|row| row.value.status)
            .collect::<Vec<_>>(),
        vec![Some(429), Some(200)]
    );
    assert_eq!(
        detail.retry_chain[1]
            .payload
            .as_ref()
            .unwrap()
            .tool_result_bytes,
        6
    );

    let ObservedAnalyticsResult::Turn(Some(detail)) = app
        .read_observed_analytics(ObservedAnalyticsQuery::Turn { turn_id: t.turn_id })
        .unwrap()
    else {
        panic!("turn")
    };
    assert_eq!(detail.activities[0].output_bytes, Some(6));
    assert_eq!(
        detail.activities[0].event.reference_id.as_deref(),
        Some("stable-call-id")
    );
    assert_eq!(detail.requests[0].cache_read_ratio, Some(0.4));
}
