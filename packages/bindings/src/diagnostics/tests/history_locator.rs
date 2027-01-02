use super::*;

#[test]
fn history_failure_preserves_session_locator_in_log_and_problem() {
    let root = TempRoot::new("diagnostic-history-locator");
    let app = open(&root);
    let runtime = "fixture-runtime";
    let session = "fixture-history-session";
    let error = app
        .read_conversation(runtime.into(), session.into())
        .unwrap_err();
    let operation_id = operation_id(error);
    let log = logs(&root, &app);
    let event = failure(&log, &operation_id);
    let hash = velune_telemetry::diagnostic_id(session);
    assert_eq!(event["fields"]["logical_conversation_id_sha256"], hash);
    assert_eq!(event["fields"]["runtime_id"], runtime);
    assert!(
        event["span"]
            .get("logical_conversation_id_sha256")
            .is_none()
    );
    let problem = app
        .diagnostics
        .telemetry
        .problems("test")
        .unwrap()
        .into_iter()
        .find(|problem| problem.operation_id.as_deref() == Some(operation_id.as_str()))
        .unwrap();
    assert_eq!(problem.runtime_id.as_deref(), Some(runtime));
    assert_eq!(
        problem.logical_conversation_id_sha256.as_deref(),
        Some(hash.as_str())
    );
}
