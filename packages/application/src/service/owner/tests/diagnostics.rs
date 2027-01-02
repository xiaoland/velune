use super::*;

#[test]
fn slow_routed_history_step_keeps_the_target_and_item_count() {
    let root = TempRoot::new("owner-log-contract");
    let telemetry = velune_telemetry::ClientTelemetry::open(
        root.path(),
        velune_telemetry::TelemetryIdentity::new("test", "synthetic").unwrap(),
        true,
        None,
    )
    .unwrap();
    let application = Application::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let (send, _receive) = mpsc::channel();
    let owner = Owner::new(
        application,
        send.clone(),
        Default::default(),
        HistoryWorkers::start().unwrap(),
        CatalogWorker::start().unwrap(),
    );
    let (reply, _response) = mpsc::channel();
    let job = Job::Execute(CommandRequest {
        view: ClientView::Primary(ClientViewId("fixture".into())),
        context: None,
        command: Box::new(Command::ReadConversation {
            runtime_id: "fixture-runtime".into(),
            conversation_id: "fixture-session".into(),
        }),
        cancellation: None,
        queued_at: Instant::now(),
        history_completion: send,
        dispatch: telemetry.dispatch(),
        span: tracing::Span::none(),
        reply: reply.into(),
    });
    tracing::dispatcher::with_default(&telemetry.dispatch(), || {
        let mut step = OwnerStep::start(&job, &owner);
        step.started = Instant::now() - Duration::from_millis(60);
        drop(step);
    });
    assert!(telemetry.flush());
    let fields = std::fs::read_dir(root.join("logs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .flat_map(|path| {
            std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .collect::<Vec<_>>()
        })
        .find(|row| row["fields"]["event"] == "slow_owner_step")
        .unwrap();
    let fields = &fields["fields"];
    assert_eq!(fields["runtime_id"], "fixture-runtime");
    assert_eq!(
        fields["logical_conversation_id_sha256"],
        velune_telemetry::diagnostic_id("fixture-session")
    );
    assert_eq!(fields["phase"], "owner_execute");
    assert_eq!(fields["item_count"], 1);
    assert!(fields["elapsed_ms"].as_u64().unwrap() >= 50);
    telemetry.shutdown().unwrap();
}
