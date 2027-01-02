use super::*;

#[test]
fn summary_and_failure_have_the_same_diagnostic_fields_on_both_sinks() {
    use opentelemetry_proto::tonic::common::v1::any_value::Value;
    let server = Server::open(false);
    let home = tempfile::tempdir().unwrap();
    let owner = ClientTelemetry::open(
        home.path(),
        TelemetryIdentity::new("test", "synthetic").unwrap(),
        true,
        None,
    )
    .unwrap();
    activate(&owner, &server);
    for _ in 0..3 {
        owner
            .operation("bindings.await_changes", None)
            .complete(Outcome::Success);
    }
    let mut failure = owner.operation("fixture.history", None);
    failure.session_identity(Some("fixture-session"), Some("fixture-runtime"));
    failure.complete(Outcome::Failure);
    assert!(owner.flush());
    owner.shutdown().unwrap();
    let entries: Vec<serde_json::Value> = crate::local_log::ordered_logs(&home.path().join("logs"))
        .unwrap()
        .iter()
        .flat_map(|path| {
            std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect::<Vec<_>>()
        })
        .collect();
    let summary = entries
        .iter()
        .find(|entry| entry["fields"]["velune.event.name"] == "velune.operation.summary")
        .unwrap();
    assert_eq!(summary["fields"]["count"], 3);
    assert!(summary.get("span").is_none());
    let failed = entries
        .iter()
        .find(|entry| {
            entry["fields"]["velune.operation"] == "fixture.history"
                && entry["fields"]["velune.outcome"] == "failure"
        })
        .unwrap();
    assert_eq!(
        failed["fields"]["logical_conversation_id_sha256"],
        crate::diagnostic_id("fixture-session")
    );
    assert_eq!(failed["fields"]["runtime_id"], "fixture-runtime");
    let received = server.receiver.received.lock().unwrap();
    let logs = received
        .logs
        .iter()
        .flat_map(|batch| &batch.resource_logs)
        .flat_map(|resource| &resource.scope_logs)
        .flat_map(|scope| &scope.log_records)
        .collect::<Vec<_>>();
    let wire_summary = logs
        .iter()
        .find(|log| log.event_name == "velune.operation.summary")
        .unwrap();
    let attr = |record: &opentelemetry_proto::tonic::logs::v1::LogRecord, name: &str| {
        record
            .attributes
            .iter()
            .find(|a| a.key == name)
            .and_then(|a| a.value.as_ref())
            .and_then(|v| v.value.clone())
    };
    assert_eq!(attr(wire_summary, "count"), Some(Value::IntValue(3)));
    assert_eq!(
        attr(wire_summary, "histogram"),
        Some(Value::StringValue(
            summary["fields"]["histogram"].as_str().unwrap().into()
        ))
    );
    let wire_failure = logs
        .iter()
        .find(|log| {
            attr(log, "velune.operation") == Some(Value::StringValue("fixture.history".into()))
        })
        .unwrap();
    assert_eq!(
        attr(wire_failure, "logical_conversation_id_sha256"),
        Some(Value::StringValue(crate::diagnostic_id("fixture-session")))
    );
    assert_eq!(
        attr(wire_failure, "runtime_id"),
        Some(Value::StringValue("fixture-runtime".into()))
    );
}
