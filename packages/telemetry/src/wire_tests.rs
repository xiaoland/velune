use super::*;
use crate::test_receiver::Server;
fn assert_event_name(record: &opentelemetry_proto::tonic::logs::v1::LogRecord) {
    use opentelemetry_proto::tonic::common::v1::any_value::Value;
    assert!(matches!(
        record.event_name.as_str(),
        "velune.operation.completed" | "velune.operation.summary" | "velune.mcp.feedback"
    ));
    let value = record
        .attributes
        .iter()
        .find(|a| a.key == "velune.event.name")
        .and_then(|a| a.value.as_ref())
        .and_then(|v| v.value.as_ref());
    assert_eq!(value, Some(&Value::StringValue(record.event_name.clone())));
}

fn client(home: &Path) -> Arc<ClientTelemetry> {
    ClientTelemetry::open(
        home,
        TelemetryIdentity::new("test", "synthetic").unwrap(),
        false,
        None,
    )
    .unwrap()
}
fn activate(owner: &ClientTelemetry, server: &Server) {
    let p = owner
        .prepare(
            owner.snapshot().unwrap().revision,
            TelemetryPreference::On,
            Some(server.profile()),
        )
        .unwrap();
    owner.commit(&p.id).unwrap();
    owner.confirm_native(p.revision, true).unwrap();
}
fn operation_with_diagnostic_fixture(owner: &ClientTelemetry, name: &'static str) {
    let mut op = owner.operation(name, None);
    op.run(|| {
        tracing::info!(target: "velune_unapproved", path = "/synthetic/workspace", event = "diagnostic_fixture");
        tracing::info!(target: "velune_telemetry", option = "synthetic-choice", event = "diagnostic_fixture");
    });
    op.complete(Outcome::Failure);
}

#[test]
fn real_grpc_three_signals_revision_switch_and_retired_queue() {
    let first = Server::open(false);
    let second = Server::open(false);
    let home = tempfile::tempdir().unwrap();
    let owner = client(home.path());
    activate(&owner, &first);
    operation_with_diagnostic_fixture(&owner, "before");
    assert!(owner.flush());
    operation_with_diagnostic_fixture(&owner, "discard");
    let parent = owner.operation("old_parent", None);
    let carrier = parent.carrier();
    let mut in_flight = parent.run(|| owner.operation("old_in_flight", carrier.as_ref()));
    let original_carrier = in_flight.carrier().unwrap().traceparent;
    drop(parent);
    activate(&owner, &second);
    assert_eq!(in_flight.carrier().unwrap().traceparent, original_carrier);
    in_flight.complete(Outcome::Success);
    tracing::dispatcher::with_default(&owner.dispatch(), || drop(in_flight));
    operation_with_diagnostic_fixture(&owner, "after");
    assert!(owner.flush());
    owner.shutdown().unwrap();
    assert_eq!(first.operations(), ["before"]);
    assert_eq!(second.operations(), ["after"]);
    for server in [&first, &second] {
        let received = server.receiver.received.lock().unwrap();
        assert!(
            !received.traces.is_empty()
                && !received.logs.is_empty()
                && !received.metrics.is_empty()
        );
        for headers in &received.headers {
            assert_eq!(headers.get("x-velune-synthetic").unwrap(), "allowed");
            assert!(headers.get("x-probe-env").is_none());
        }
        let data = format!(
            "{:?}{:?}{:?}",
            received.traces, received.logs, received.metrics
        );
        assert!(data.contains("/synthetic/workspace") && data.contains("synthetic-choice"));
    }
}

#[test]
fn explicit_probe_reports_partial_rejection_without_enabling_collection() {
    let server = Server::open(true);
    let home = tempfile::tempdir().unwrap();
    let mut identity = TelemetryIdentity::new("test", "synthetic").unwrap();
    identity.run_id = Some("synthetic-test-run".into());
    let owner = ClientTelemetry::open(home.path(), identity, false, None).unwrap();
    let result = owner.send_test(&server.profile()).unwrap();
    assert_eq!(result.traces, "partially_rejected");
    assert_eq!(result.logs, "accepted");
    assert_eq!(result.metrics, "accepted");
    assert!(owner.snapshot().unwrap().rust_active_revision.is_none());
    assert!(!home.path().join("telemetry/config.json").exists());
    let received = server.receiver.received.lock().unwrap();
    let scope = &received.traces[0].resource_spans[0].scope_spans[0].scope;
    assert_eq!(scope.as_ref().unwrap().name, "velune.telemetry.test");
    assert!(
        format!("{:?}", received.traces[0].resource_spans[0].resource)
            .contains("synthetic-test-run")
    );
    assert!(
        format!("{:?}", received.logs[0].resource_logs[0].resource).contains("synthetic-test-run")
    );
    assert!(
        format!("{:?}", received.metrics[0].resource_metrics[0].resource)
            .contains("synthetic-test-run")
    );
}

#[test]
fn unsampled_failures_still_export_logs_and_metrics() {
    let server = Server::open(false);
    let home = tempfile::tempdir().unwrap();
    let owner = client(home.path());
    let mut profile = server.profile();
    profile.sample_ratio = 0.0;
    let p = owner
        .prepare(0, TelemetryPreference::On, Some(profile))
        .unwrap();
    owner.commit(&p.id).unwrap();
    owner.confirm_native(p.revision, true).unwrap();
    owner.operation("failure", None).complete(Outcome::Failure);
    assert!(owner.flush());
    owner.shutdown().unwrap();
    let received = server.receiver.received.lock().unwrap();
    assert!(received.traces.is_empty());
    let records = received
        .logs
        .iter()
        .flat_map(|r| &r.resource_logs)
        .flat_map(|r| &r.scope_logs)
        .flat_map(|s| &s.log_records)
        .collect::<Vec<_>>();
    assert!(!records.is_empty());
    for record in &records {
        assert_event_name(record);
    }
    use opentelemetry_proto::tonic::common::v1::any_value::Value;
    let failed = records
        .iter()
        .find(|r| {
            r.event_name == "velune.operation.completed"
                && r.attributes.iter().any(|a| {
                    a.key == "velune.operation"
                        && a.value.as_ref().and_then(|v| v.value.as_ref())
                            == Some(&Value::StringValue("failure".into()))
                })
        })
        .expect("unsampled failure must remain an individual log");
    assert_eq!(failed.trace_id.len(), 16);
    assert_eq!(failed.span_id.len(), 8);
    assert!(records.iter().all(|r| match r.event_name.as_str() {
        "velune.operation.completed" => r.trace_id.len() == 16 && r.span_id.len() == 8,
        "velune.operation.summary" => r.trace_id.is_empty() && r.span_id.is_empty(),
        _ => false,
    }));
    assert!(!received.metrics.is_empty());
}

#[test]
fn official_sdk_drop_summaries_keep_the_retired_revision_without_private_messages() {
    let server = Server::with_stall(false, true);
    let home = tempfile::tempdir().unwrap();
    let owner = client(home.path());
    activate(&owner, &server);
    let revision = owner.active_revision().unwrap();
    for _ in 0..3000 {
        owner
            .operation("saturated", None)
            .complete(Outcome::Failure);
    }
    let off = owner
        .prepare(revision, TelemetryPreference::Off, None)
        .unwrap();
    owner.commit(&off.id).unwrap();
    owner.confirm_native(off.revision, true).unwrap();
    let path = home.path().join("telemetry/sdk-diagnostics.json");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Ok(text) = std::fs::read_to_string(&path) {
            let data: serde_json::Value = serde_json::from_str(&text).unwrap();
            let records = data["records"].as_array().unwrap();
            if records.len() == 2 {
                for record in records {
                    assert_eq!(record["revision"], revision);
                    assert_eq!(record["scope"], "rust");
                    assert!(record["droppedRecords"].as_u64().unwrap() > 0);
                }
                assert!(!text.contains("CANARY"));
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "SDK did not report the old generation's drops"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(owner.snapshot().unwrap().rust_active_revision.is_none());
    owner.shutdown().unwrap();
}

#[test]
fn execution_gauge_keeps_the_authoritative_count_across_sdk_generations() {
    use opentelemetry_proto::tonic::metrics::v1::{metric::Data, number_data_point::Value};
    fn values(server: &Server, name: &str) -> Vec<i64> {
        server
            .receiver
            .received
            .lock()
            .unwrap()
            .metrics
            .iter()
            .flat_map(|request| &request.resource_metrics)
            .flat_map(|resource| &resource.scope_metrics)
            .flat_map(|scope| &scope.metrics)
            .filter(|metric| metric.name == name)
            .filter_map(|metric| match &metric.data {
                Some(Data::Gauge(gauge)) => Some(gauge),
                _ => None,
            })
            .flat_map(|gauge| &gauge.data_points)
            .filter_map(|point| match point.value {
                Some(Value::AsInt(value)) => Some(value),
                _ => None,
            })
            .collect()
    }
    let first = Server::open(false);
    let second = Server::open(false);
    let home = tempfile::tempdir().unwrap();
    let owner = client(home.path());
    assert!(owner.snapshot().unwrap().execution.is_none());
    owner.observe_execution(2);
    activate(&owner, &first);
    assert!(owner.flush());
    activate(&owner, &second);
    assert!(owner.flush());
    assert_eq!(values(&first, "velune.execution.active_turns"), [2]);
    assert_eq!(values(&second, "velune.execution.active_turns"), [2]);
    owner.observe_execution(0);
    assert!(owner.flush());
    assert_eq!(values(&second, "velune.execution.active_turns"), [2, 0]);
    owner.execution_owner_unavailable();
    assert!(owner.flush());
    assert!(!owner.snapshot().unwrap().execution.unwrap().owner_available);
    assert_eq!(
        values(&second, "velune.execution.owner_available").last(),
        Some(&0)
    );
    owner.shutdown().unwrap();
}

#[test]
fn semantic_names_kinds_and_single_correlated_terminal_survive_export() {
    let server = Server::open(false);
    let home = tempfile::tempdir().unwrap();
    let owner = client(home.path());
    activate(&owner, &server);
    let mut admission = owner.operation_with_kind(
        "remote.submit",
        SpanKind::Server,
        crate::TraceParent::Remote(None),
    );
    let mut turn = owner.operation("execution.turn", admission.carrier().as_ref());
    turn.execution_started();
    let _retained_diagnostic_span = turn.run(tracing::Span::current);
    admission.complete(Outcome::Success);
    turn.execution_finished(Outcome::Failure);
    turn.complete(Outcome::Failure);
    assert!(owner.flush());
    let received = server.receiver.received.lock().unwrap();
    let spans = received
        .traces
        .iter()
        .flat_map(|r| &r.resource_spans)
        .flat_map(|r| &r.scope_spans)
        .flat_map(|s| &s.spans)
        .collect::<Vec<_>>();
    let admission = spans.iter().find(|s| s.name == "remote.submit").unwrap();
    let turn = spans.iter().find(|s| s.name == "execution.turn").unwrap();
    assert_eq!(admission.kind, 2);
    assert_eq!(turn.kind, 1);
    assert_eq!(turn.parent_span_id, admission.span_id);
    assert!(spans.iter().all(|s| s.events.is_empty()));
    let logs = received
        .logs
        .iter()
        .flat_map(|r| &r.resource_logs)
        .flat_map(|r| &r.scope_logs)
        .flat_map(|s| &s.log_records)
        .filter(|r| r.span_id == turn.span_id)
        .collect::<Vec<_>>();
    assert_eq!(logs.len(), 2);
    assert!(
        logs.iter()
            .any(|r| r.event_name == "velune.execution.turn.started")
    );
    assert!(
        logs.iter().any(
            |r| r.event_name == "velune.execution.turn.finished" && r.trace_id == turn.trace_id
        )
    );
}

#[test]
fn mcp_wire_is_correlated_bounded_and_obeys_sampling_and_revocation() {
    use opentelemetry_proto::tonic::metrics::v1::metric::Data;
    for ratio in [1.0, 0.0] {
        let server = Server::open(false);
        let home = tempfile::tempdir().unwrap();
        let mut profile = server.profile();
        profile.sample_ratio = ratio;
        let owner = ClientTelemetry::open_service(
            home.path(),
            TelemetryIdentity::new("host", "fixture").unwrap(),
            Some(profile),
        )
        .unwrap();
        let _guard = tracing::dispatcher::set_default(&tracing::Dispatch::none());
        for i in 0..8 {
            let mut op = owner.mcp_call(
                McpEntrypoint::RemoteRelay,
                McpToolName::SendFeedback,
                McpIntentStatus::Present,
            );
            if i == 0 {
                op.mcp_recording_failures()
                    .unwrap()
                    .report(McpRecordingFailureReason::QueueFull);
            }
            op.run(|| {
                tracing::info!(target:"rmcp::transport","PRIVATE-CANARY");
            });
            op.complete_mcp(
                Outcome::Success,
                None,
                Some(McpFeedback {
                    category: McpFeedbackCategory::Bug,
                    severity: McpFeedbackSeverity::Friction,
                    tool: McpToolName::Unknown,
                    recorded: true,
                }),
            );
        }
        assert!(owner.flush());
        owner.shutdown().unwrap();
        for file in crate::local_log::ordered_logs(&home.path().join("logs")).unwrap() {
            assert!(
                !std::fs::read_to_string(file)
                    .unwrap()
                    .contains("PRIVATE-CANARY")
            );
        }
        let received = server.receiver.received.lock().unwrap();
        assert!(
            !format!(
                "{:?}{:?}{:?}",
                received.traces, received.logs, received.metrics
            )
            .contains("PRIVATE-CANARY")
        );
        let spans = received
            .traces
            .iter()
            .flat_map(|r| &r.resource_spans)
            .flat_map(|r| &r.scope_spans)
            .flat_map(|s| &s.spans)
            .filter(|s| s.name == "mcp.tool.call")
            .collect::<Vec<_>>();
        assert_eq!(spans.len(), if ratio == 0.0 { 0 } else { 8 });
        for span in &spans {
            assert_eq!(span.kind, 2);
            assert!(span.events.is_empty());
            assert_eq!(span.dropped_attributes_count, 0);
            assert!(span.attributes.len() <= 24);
            assert!(
                span.attributes
                    .iter()
                    .any(|a| a.key == "velune.mcp.feedback.recorded")
            );
        }
        let logs = received
            .logs
            .iter()
            .flat_map(|r| &r.resource_logs)
            .flat_map(|r| &r.scope_logs)
            .flat_map(|s| &s.log_records)
            .collect::<Vec<_>>();
        for record in &logs {
            assert_event_name(record);
        }
        let feedback = logs
            .iter()
            .filter(|r| r.event_name == "velune.mcp.feedback")
            .collect::<Vec<_>>();
        assert_eq!(feedback.len(), 8);
        for f in feedback {
            assert_eq!((f.trace_id.len(), f.span_id.len()), (16, 8));
            assert_eq!(f.dropped_attributes_count, 0);
            // Querying the invoked tool is independent of the subject of feedback.
            for name in ["velune.mcp.tool", "velune.mcp.feedback.tool"] {
                assert!(f.attributes.iter().any(|a| a.key == name));
            }
            if ratio > 0.0 {
                assert!(
                    spans
                        .iter()
                        .any(|s| s.span_id == f.span_id && s.trace_id == f.trace_id)
                );
            }
            let completed = logs
                .iter()
                .filter(|r| {
                    r.event_name == "velune.operation.completed"
                        && r.trace_id == f.trace_id
                        && r.span_id == f.span_id
                })
                .collect::<Vec<_>>();
            assert_eq!(completed.len(), 1);
            let id = f
                .attributes
                .iter()
                .find(|a| a.key == "velune.operation.id")
                .unwrap();
            assert!(completed[0].attributes.contains(id));
        }
        let metrics = received
            .metrics
            .iter()
            .flat_map(|r| &r.resource_metrics)
            .flat_map(|r| &r.scope_metrics)
            .flat_map(|s| &s.metrics)
            .collect::<Vec<_>>();
        for name in [
            "velune.client.operations",
            "velune.client.operation.duration",
            "velune.mcp.intent",
            "velune.mcp.feedback",
            "velune.mcp.recording.failures",
        ] {
            let metric = metrics.iter().find(|m| m.name == name).unwrap();
            let points = match metric.data.as_ref().unwrap() {
                Data::Sum(s) => s
                    .data_points
                    .iter()
                    .map(|p| &p.attributes)
                    .collect::<Vec<_>>(),
                Data::Histogram(s) => s.data_points.iter().map(|p| &p.attributes).collect(),
                _ => panic!("unexpected instrument"),
            };
            let mcp = points
                .iter()
                .filter(|attrs| attrs.iter().any(|a| a.key == "velune.mcp.entrypoint"))
                .collect::<Vec<_>>();
            assert_eq!(mcp.len(), 1, "{name}");
            assert!(mcp[0].iter().all(|a| matches!(
                a.key.as_str(),
                "velune.operation"
                    | "velune.outcome"
                    | "velune.mcp.tool"
                    | "velune.mcp.entrypoint"
                    | "velune.mcp.intent.status"
                    | "velune.mcp.feedback.category"
                    | "velune.mcp.feedback.severity"
                    | "velune.mcp.feedback.recorded"
                    | "velune.mcp.recording.reason"
            )));
        }
    }
}

#[test]
fn mcp_disabled_generation_never_exports_late_calls() {
    let server = Server::open(false);
    let home = tempfile::tempdir().unwrap();
    let owner = client(home.path());
    activate(&owner, &server);
    let begin = || {
        owner.mcp_call(
            McpEntrypoint::LocalIpc,
            McpToolName::Read,
            McpIntentStatus::Missing,
        )
    };
    begin().complete(Outcome::Success);
    assert!(owner.flush());
    let mut pending = begin();
    let off = owner
        .prepare(
            owner.snapshot().unwrap().revision,
            TelemetryPreference::Off,
            None,
        )
        .unwrap();
    let revision = owner.commit(&off.id).unwrap();
    owner.confirm_native(revision, true).unwrap();
    pending.complete(Outcome::Success);
    begin().complete(Outcome::Success);
    owner.shutdown().unwrap();
    assert_eq!(server.operations(), ["mcp.tool.call"]);
}

#[test]
fn diagnostic_application_and_failure_events_export_full_fields() {
    use opentelemetry_proto::tonic::common::v1::any_value::Value;

    let server = Server::open(false);
    let home = tempfile::tempdir().unwrap();
    let owner = client(home.path());
    activate(&owner, &server);
    let mut op = owner.operation("bindings.fixture", None);
    op.run(|| {
        let span = tracing::info_span!(target: "velune_application", "diagnostic.work", runtime_id = "synthetic-runtime");
        let _guard = span.enter();
        tracing::event!(name: "application.fixture", target: "velune_application", tracing::Level::INFO,
            runtime_id = "synthetic-runtime", attempt = 7_i64);
        tracing::event!(name: "operation_failed", target: "velune_bindings", tracing::Level::ERROR,
            event = "operation_failed", code = "invalid", phase = "application", error.type = "defect",
            detail = "synthetic failure", code.file.path = "application/src/fixture.rs", code.line.number = 42_i64,
            error.chain = r#"[{"message":"synthetic failure"}]"#,
            operation.input = r#"{"runtime_id":"synthetic-runtime"}"#,
            velune.operation.id = op.operation_id.as_str());
        tracing::debug!(target: "velune_application", "debug-not-exported");
        tracing::error!(target: "opentelemetry_sdk", "exporter-not-exported");
    });
    op.complete(Outcome::Failure);
    assert!(owner.flush());
    let received = server.receiver.received.lock().unwrap();
    let records: Vec<_> = received
        .logs
        .iter()
        .flat_map(|batch| &batch.resource_logs)
        .flat_map(|resource| &resource.scope_logs)
        .flat_map(|scope| &scope.log_records)
        .collect();
    let missing: Vec<_> = ["application.fixture", "operation_failed"]
        .into_iter()
        .filter(|name| !records.iter().any(|record| record.event_name == *name))
        .collect();
    assert!(missing.is_empty(), "missing OTLP events {missing:?}");
    let attribute = |name: &str, key: &str| {
        records
            .iter()
            .find(|record| record.event_name == name)
            .unwrap_or_else(|| panic!("missing OTLP event {name}"))
            .attributes
            .iter()
            .find(|attr| attr.key == key)
            .and_then(|attr| attr.value.as_ref()?.value.clone())
    };
    let string = |value: &str| Some(Value::StringValue(value.into()));
    assert_eq!(
        attribute("application.fixture", "runtime_id"),
        string("synthetic-runtime")
    );
    assert_eq!(
        attribute("application.fixture", "attempt"),
        Some(Value::IntValue(7))
    );
    for (key, value) in [
        ("event", "operation_failed"),
        ("code", "invalid"),
        ("phase", "application"),
        ("error.type", "defect"),
        ("detail", "synthetic failure"),
        ("code.file.path", "application/src/fixture.rs"),
        ("error.chain", r#"[{"message":"synthetic failure"}]"#),
        ("operation.input", r#"{"runtime_id":"synthetic-runtime"}"#),
        ("velune.operation.id", op.operation_id.as_str()),
    ] {
        assert_eq!(attribute("operation_failed", key), string(value), "{key}");
    }
    assert_eq!(
        attribute("operation_failed", "code.line.number"),
        Some(Value::IntValue(42))
    );
    let traces = format!("{:?}", received.traces);
    assert!(traces.contains("diagnostic.work") && traces.contains("synthetic-runtime"));
    let signals = format!("{records:?}");
    assert!(!signals.contains("debug-not-exported") && !signals.contains("exporter-not-exported"));
    assert!(!format!("{:?}", received.metrics).contains("synthetic-runtime"));
}

#[test]
fn unknown_outcome_keeps_only_the_supplied_error_type_on_the_wire() {
    use opentelemetry_proto::tonic::{
        common::v1::{KeyValue, any_value::Value},
        metrics::v1::{metric::Data, number_data_point},
    };

    let server = Server::open(false);
    let home = tempfile::tempdir().unwrap();
    let owner = client(home.path());
    activate(&owner, &server);
    let cases = [
        (
            "bindings.fixture.unknown",
            "unknown",
            Some("outcome_unknown"),
        ),
        ("mcp.tool.call", "unknown", Some("outcome_unknown")),
        ("fixture.success", "success", None),
        ("fixture.cancelled", "cancelled", None),
        ("fixture.drop", "unknown", None),
        ("fixture.invalid", "failure", Some("rejected_input")),
    ];
    let mut binding = owner.operation(cases[0].0, None);
    binding.failure_class(FailureClass::OutcomeUnknown);
    binding.complete(Outcome::Unknown);
    binding.complete(Outcome::Failure);
    let mut mcp = owner.mcp_call(
        McpEntrypoint::LocalIpc,
        McpToolName::SendFeedback,
        McpIntentStatus::Present,
    );
    mcp.complete_mcp(
        Outcome::Unknown,
        Some((McpErrorStage::Persistence, McpErrorCode::OutcomeUnknown)),
        None,
    );
    for (index, outcome) in [(2, Outcome::Success), (3, Outcome::Cancelled)] {
        let mut op = owner.operation(cases[index].0, None);
        op.failure_class(FailureClass::OutcomeUnknown);
        op.complete(outcome);
    }
    drop(owner.operation(cases[4].0, None));
    let mut invalid = owner.operation(cases[5].0, None);
    invalid.failure_class(FailureClass::RejectedInput);
    invalid.complete(Outcome::Failure);

    assert!(owner.flush());
    let received = server.receiver.received.lock().unwrap();
    fn attribute<'a>(attrs: &'a [KeyValue], key: &str) -> Option<&'a str> {
        let attr = attrs.iter().find(|attr| attr.key == key)?;
        match attr.value.as_ref()?.value.as_ref()? {
            Value::StringValue(value) => Some(value),
            _ => None,
        }
    }
    let logs = received
        .logs
        .iter()
        .flat_map(|batch| &batch.resource_logs)
        .flat_map(|resource| &resource.scope_logs)
        .flat_map(|scope| &scope.log_records);
    let spans = received
        .traces
        .iter()
        .flat_map(|batch| &batch.resource_spans)
        .flat_map(|resource| &resource.scope_spans)
        .flat_map(|scope| &scope.spans);
    let metrics = received
        .metrics
        .iter()
        .flat_map(|batch| &batch.resource_metrics)
        .flat_map(|resource| &resource.scope_metrics)
        .flat_map(|scope| &scope.metrics);
    for (name, outcome, error) in cases {
        let belongs = |attrs: &[KeyValue]| attribute(attrs, "velune.operation") == Some(name);
        let assert_result = |attrs: &[KeyValue]| {
            assert_eq!(attribute(attrs, "velune.outcome"), Some(outcome), "{name}");
            assert_eq!(attribute(attrs, "error.type"), error, "{name}");
        };
        let records: Vec<_> = logs
            .clone()
            .filter(|log| {
                (log.event_name == "velune.operation.completed"
                    || (outcome == "success" && log.event_name == "velune.operation.summary"))
                    && belongs(&log.attributes)
            })
            .collect();
        assert_eq!(records.len(), 1, "{name}");
        assert_result(&records[0].attributes);
        let recorded: Vec<_> = spans
            .clone()
            .filter(|span| belongs(&span.attributes))
            .collect();
        assert_eq!(recorded.len(), 1, "{name}");
        assert_result(&recorded[0].attributes);
        assert_eq!(
            recorded[0]
                .status
                .as_ref()
                .is_some_and(|status| status.code == 2),
            error.is_some(),
            "{name}"
        );

        let counts = metrics
            .clone()
            .filter(|metric| metric.name == "velune.client.operations")
            .find_map(|metric| {
                let Some(Data::Sum(sum)) = &metric.data else {
                    return None;
                };
                let points: Vec<_> = sum
                    .data_points
                    .iter()
                    .filter(|point| belongs(&point.attributes))
                    .collect();
                (!points.is_empty()).then_some(points)
            })
            .unwrap();
        assert_eq!(counts.len(), 1, "{name}");
        assert_result(&counts[0].attributes);
        assert_eq!(
            counts[0].value,
            Some(number_data_point::Value::AsInt(1)),
            "{name}"
        );
        let durations = metrics
            .clone()
            .filter(|metric| metric.name == "velune.client.operation.duration")
            .find_map(|metric| {
                let Some(Data::Histogram(histogram)) = &metric.data else {
                    return None;
                };
                let points: Vec<_> = histogram
                    .data_points
                    .iter()
                    .filter(|point| belongs(&point.attributes))
                    .collect();
                (!points.is_empty()).then_some(points)
            })
            .unwrap();
        assert_eq!(durations.len(), 1, "{name}");
        assert_result(&durations[0].attributes);
        assert_eq!(durations[0].count, 1, "{name}");
    }
}

mod diagnostic_contract;
