use super::*;

#[test]
fn configuration_intent_waits_for_environment_stop_and_respects_view_release() {
    use velune_application_api::{RuntimeEnvironmentSettings, RuntimeLifecycleAction};

    let root = TempRoot::new("configuration-intent-waits-for-stop");
    let application = Application::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let (sender, jobs) = mpsc::channel();
    let mut owner = Owner::new(
        application,
        sender.clone(),
        Default::default(),
        HistoryWorkers::start().unwrap(),
        CatalogWorker::start().unwrap(),
    );
    let submit = |owner: &mut Owner, view: &str, command| {
        let (reply, result) = mpsc::channel();
        owner.dispatch_command(CommandRequest {
            view: ClientView::Primary(ClientViewId(view.into())),
            context: None,
            command: Box::new(command),
            cancellation: None,
            queued_at: Instant::now(),
            history_completion: sender.clone(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::none(),
            reply: reply.into(),
        });
        result
    };
    let configure = |timezone: &str| Command::ConfigureAgentRuntime {
        runtime_id: "local".into(),
        settings: RuntimeEnvironmentSettings {
            timezone: Some(timezone.into()),
            ..Default::default()
        },
    };
    let stop = submit(
        &mut owner,
        "stay",
        Command::ControlAgentRuntime {
            runtime_id: "local".into(),
            action: RuntimeLifecycleAction::Stop,
        },
    );
    let update = submit(&mut owner, "stay", configure("UTC"));
    let abandoned = submit(&mut owner, "closed", configure("Asia/Tokyo"));
    assert!(matches!(update.try_recv(), Err(mpsc::TryRecvError::Empty)));
    assert!(matches!(
        abandoned.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    submit(&mut owner, "closed", Command::ReleaseView)
        .recv()
        .unwrap()
        .unwrap();

    loop {
        if let Job::ReaperContinuation(complete) =
            jobs.recv_timeout(Duration::from_secs(2)).unwrap()
        {
            complete(&mut owner);
            break;
        }
    }
    let Err(unsupported) = stop.recv_timeout(Duration::from_secs(2)).unwrap() else {
        panic!("the fixture local environment has no Stop operation");
    };
    assert!(unsupported.message.contains("生命周期能力"));
    assert!(matches!(
        update
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap()
            .response,
        Response::ConfigureAgentRuntime(_)
    ));
    let Err(error) = abandoned.recv_timeout(Duration::from_secs(2)).unwrap() else {
        panic!("closed view must not change configuration");
    };
    assert_eq!(error.code, "environment_view_closed");

    let read = submit(
        &mut owner,
        "stay",
        Command::ReadAgentRuntime {
            runtime_id: "local".into(),
        },
    );
    loop {
        if let Job::WorkspaceFinished(finished) = jobs.recv_timeout(Duration::from_secs(2)).unwrap()
        {
            owner.finish_workspace_work(*finished);
            break;
        }
    }
    let result = read.try_recv().unwrap().unwrap();
    let Response::ReadAgentRuntime(runtime) = result.response else {
        panic!("runtime configuration response");
    };
    assert_eq!(
        runtime.runtime.environment_settings.timezone.as_deref(),
        Some("UTC")
    );
}
