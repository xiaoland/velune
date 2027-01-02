use super::*;

#[test]
fn native_notification_retry_and_process_lifecycle_have_correlated_diagnostics() {
    let logs = TempRoot::new("native-diagnostic-contract");
    let path = logs.join("events.jsonl");
    let subscriber = tracing_subscriber::fmt()
        .json()
        .with_ansi(false)
        .with_writer(std::sync::Mutex::new(std::fs::File::create(&path).unwrap()))
        .finish();
    tracing::subscriber::with_default(subscriber, || {
        let mut f = Fixture::with_version("2.1.327");
        f.session.claude.bound_session_id = f.session.native_id.clone();
        f.session.settle(RunState::Idle);
        f.event(json!({"type":"system","subtype":"task_started","task_id":"shell","run_id":"task","task_type":"local_bash","is_backgrounded":true}));
        f.event(json!({"type":"system","subtype":"task_notification","task_id":"shell","run_id":"task","status":"completed","summary":"PRIVATE-CANARY"}));
        f.event(json!({"type":"system","subtype":"api_retry","attempt":1,"max_retries":3,"retry_delay_ms":500,"error_status":429}));
        f.event(json!({"type":"result","subtype":"success","origin":{"kind":"task-notification","runId":"task"}}));
    });
    let text = std::fs::read_to_string(path).unwrap();
    assert!(!text.contains("PRIVATE-CANARY"));
    let rows: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let find = |event: &str, phase: &str| {
        &rows
            .iter()
            .find(|row| row["fields"]["event"] == event && row["fields"]["phase"] == phase)
            .unwrap()["fields"]
    };
    let delivered = find("reminder_delivery", "delivered");
    let response = find("reminder_response", "observed");
    let retry = find("native_retry", "waiting");
    let start = find("native_process_lifecycle", "started");
    let stop = find("native_process_lifecycle", "stop_requested");
    for row in [delivered, response, retry, start, stop] {
        assert_eq!(row["process_id"], start["process_id"]);
        assert_eq!(row["source_id"], start["source_id"]);
        assert_eq!(row["item_count"], 1);
        assert!(row["reason"].is_string());
    }
    assert_eq!(delivered["reminder_id"], response["reminder_id"]);
    assert_eq!(
        delivered["logical_conversation_id_sha256"],
        response["logical_conversation_id_sha256"]
    );
    assert_eq!(
        retry["logical_conversation_id_sha256"],
        delivered["logical_conversation_id_sha256"]
    );
    assert_eq!(retry["http_status"], 429);
    let exit = &rows
        .iter()
        .find(|row| {
            row["fields"]["event"] == "native_process_exit"
                && row["fields"]["reason"] == "requested_stop"
        })
        .unwrap()["fields"];
    assert_eq!(exit["process_id"], start["process_id"]);
    assert!(matches!(
        exit["phase"].as_str(),
        Some("exited" | "exit_unconfirmed")
    ));
}
