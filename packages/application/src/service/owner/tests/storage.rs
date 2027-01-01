use super::{requests::test_request, *};
use crate::config::UsageDisplay::{Remaining, Used};
use velune_application_api::{ComposerContextKey, ComposerInputOperation, ComposerInputState};

fn open(root: &TempRoot) -> crate::service::ApplicationService {
    crate::service::ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap()
}

fn hold_storage(service: &crate::service::ApplicationService) -> mpsc::Sender<()> {
    let (release, held) = mpsc::channel();
    let (entered, ready) = mpsc::channel();
    service
        .sender
        .send(Job::McpContinuation(Box::new(move |owner| {
            owner.schedule_storage(
                move || {
                    entered.send(()).unwrap();
                    let _ = held.recv_timeout(Duration::from_secs(30));
                    Ok(())
                },
                |_, _| {},
            );
        })))
        .unwrap();
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
    release
}

#[tokio::test]
async fn shutdown_wait_reports_completed_write_and_ignores_reads() {
    let root = TempRoot::new("shutdown-wait-storage");
    let app = open(&root);
    let view = ClientViewId("shutdown-wait".into());
    let release = hold_storage(&app);
    let (request, committed) = test_request(
        &app,
        view.clone(),
        Command::SetUsageDisplay { display: Remaining },
    );
    app.sender.send(Job::Execute(request)).unwrap();

    let blocked = app.shutdown_impact().unwrap();
    assert!(blocked.blocking_failure.is_some());
    let wait = app
        .wait_for_shutdown_impact_change(blocked.clone())
        .unwrap();
    let cancelled = app
        .wait_for_shutdown_impact_change(blocked.clone())
        .unwrap();
    cancelled.cancel();
    let limit = Duration::from_secs(10);
    assert_eq!(
        tokio::time::timeout(limit, cancelled.next())
            .await
            .unwrap()
            .unwrap(),
        None
    );

    app.execute(view, Command::ReadConfiguration).unwrap();
    assert_eq!(app.shutdown_impact().unwrap(), blocked);
    let notification = wait.next();
    tokio::pin!(notification);
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(notification.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;

    release.send(()).unwrap();
    committed.recv_timeout(limit).unwrap().unwrap();
    let ready = tokio::time::timeout(limit, notification)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(ready.blocking_failure.is_none());

    // Work can finish before the caller gets to register its wait.
    let late = app.wait_for_shutdown_impact_change(blocked).unwrap();
    assert_eq!(
        tokio::time::timeout(limit, late.next())
            .await
            .unwrap()
            .unwrap(),
        Some(ready)
    );
    app.close(false).unwrap();
}

#[test]
fn global_preferences_commit_off_owner_and_preserve_other_views_defaults() {
    let root = TempRoot::new("global-preferences-storage");
    let app = open(&root);
    let first = ClientViewId("first".into());
    let second = ClientViewId("second".into());
    let display = |app: &crate::service::ApplicationService, view| {
        let Response::ReadConfiguration(snapshot) =
            app.execute(view, Command::ReadConfiguration).unwrap()
        else {
            panic!("expected configuration");
        };
        (snapshot.usage_display, snapshot.context_usage_display)
    };
    assert_eq!(display(&app, second.clone()), (Used, Used));
    let release = hold_storage(&app);
    let (request, committed_first) =
        test_request(&app, first, Command::SetUsageDisplay { display: Remaining });
    app.sender.send(Job::Execute(request)).unwrap();
    let (request, committed_second) = test_request(
        &app,
        second.clone(),
        Command::SetContextUsageDisplay { display: Remaining },
    );
    app.sender.send(Job::Execute(request)).unwrap();
    let (request, read) = test_request(&app, second.clone(), Command::ReadConfiguration);
    app.sender.send(Job::Execute(request)).unwrap();
    let Response::ReadConfiguration(before) = read
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap()
        .response
    else {
        panic!("expected configuration while storage was held");
    };
    assert_eq!(
        (before.usage_display, before.context_usage_display),
        (Used, Used)
    );
    assert!(committed_first.try_recv().is_err());
    assert!(committed_second.try_recv().is_err());
    release.send(()).unwrap();
    committed_first
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    committed_second
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert_eq!(display(&app, second), (Used, Remaining));
    assert_eq!(
        display(&app, ClientViewId("fresh".into())),
        (Remaining, Remaining)
    );
    app.close(false).unwrap();

    let reopened = open(&root);
    assert_eq!(
        display(&reopened, ClientViewId("fresh".into())),
        (Remaining, Remaining)
    );
    let blocked = crate::repository::commit_failure_path(&root.join("presentation-defaults.json"));
    std::fs::create_dir(&blocked).unwrap();
    assert!(
        reopened
            .execute(
                ClientViewId("fresh".into()),
                Command::SetUsageDisplay { display: Used }
            )
            .is_err()
    );
    assert_eq!(
        display(&reopened, ClientViewId("fresh".into())),
        (Remaining, Remaining)
    );
    std::fs::remove_dir(blocked).unwrap();
    reopened.close(false).unwrap();
}

fn composer(operation: ComposerInputOperation) -> Command {
    Command::ManageComposerInputs { operation }
}

#[tokio::test]
async fn mcp_preference_save_waits_for_storage_without_blocking_reads() {
    use velune_mcp::{
        Code, ConfigurationEdit, Configure, Object, Reference, Request, SectionValue,
    };

    let root = TempRoot::new("device-preferences-storage");
    let app = open(&root);
    let device = "preferences-fixture";
    app.bind_mcp_device(device.into()).unwrap();
    let (request, read) = test_request(
        &app,
        ClientViewId("existing".into()),
        Command::ReadConfiguration,
    );
    app.sender.send(Job::Execute(request)).unwrap();
    let before = read.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    let update = || {
        Request::Configure(Configure::Update {
            reference: Reference::new(device, Object::Config("usage_display".into())).to_string(),
            value: ConfigurationEdit::Section {
                value: SectionValue::UsageDisplay(velune_mcp::UsageDisplay::Remaining),
            },
            if_revision: before.revision.0.to_string(),
        })
    };
    let release = hold_storage(&app);
    let (reply, mut saved) = tokio::sync::oneshot::channel();
    app.sender
        .send(Job::Mcp {
            caller: crate::local::McpCaller::external(),
            operation: Box::new(crate::local::collaboration::Operation::Core(Box::new(
                update(),
            ))),
            reply,
        })
        .unwrap();
    let (request, read) = test_request(
        &app,
        ClientViewId("during".into()),
        Command::ReadConfiguration,
    );
    app.sender.send(Job::Execute(request)).unwrap();
    let Response::ReadConfiguration(during) = read
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap()
        .response
    else {
        panic!("expected configuration while device preference was being saved");
    };
    assert_eq!(during.usage_display, Used);
    assert!(matches!(
        saved.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Empty)
    ));
    release.send(()).unwrap();
    let receipt = tokio::time::timeout(Duration::from_secs(10), saved)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(receipt["saved"], true);
    assert_ne!(receipt["revision"], before.revision.0.to_string());
    let Response::ReadConfiguration(after) = app
        .execute(ClientViewId("after".into()), Command::ReadConfiguration)
        .unwrap()
    else {
        panic!("expected committed configuration");
    };
    assert_eq!(after.usage_display, Remaining);
    assert_eq!(
        app.call_mcp(crate::local::McpCaller::external(), update())
            .await
            .unwrap_err()
            .code,
        Code::RevisionConflict
    );
    app.close(false).unwrap();
}

fn composer_state(response: Response) -> ComposerInputState {
    let Response::ManageComposerInputs(update) = response else {
        panic!("expected composer state")
    };
    update.state.unwrap()
}

#[test]
fn composer_cleanup_keeps_owner_responsive_and_orders_concurrent_edits() {
    use ComposerInputOperation::{Ensure, Forget, Read};
    let root = TempRoot::new("composer-cleanup-storage");
    let app = open(&root);
    let view = ClientViewId("composer".into());
    let Response::ReadComposerOwner(owner_id) = app
        .execute(view.clone(), Command::ReadComposerOwner)
        .unwrap()
    else {
        panic!("expected composer owner")
    };
    let clean = ComposerContextKey::Conversation {
        owner_id: owner_id.clone(),
        conversation_id: "to-clean".into(),
    };
    let retain = ComposerContextKey::Conversation {
        owner_id,
        conversation_id: "to-retain".into(),
    };
    let ensure = |context: ComposerContextKey, name: &str| {
        composer(Ensure {
            context,
            input_id: name.into(),
            seed: Default::default(),
        })
    };
    let read = || {
        composer(Read {
            since_revision: None,
        })
    };
    app.execute(
        view.clone(),
        ensure(clean.clone(), "10000000-0000-4000-8000-000000000000"),
    )
    .unwrap();
    let release = hold_storage(&app);
    let (request, cleaned) = test_request(
        &app,
        view.clone(),
        composer(Forget {
            context: clean.clone(),
        }),
    );
    app.sender.send(Job::Execute(request)).unwrap();
    let (request, edited) = test_request(
        &app,
        view.clone(),
        ensure(retain.clone(), "20000000-0000-4000-8000-000000000000"),
    );
    app.sender.send(Job::Execute(request)).unwrap();
    let (request, before) = test_request(&app, view.clone(), read());
    app.sender.send(Job::Execute(request)).unwrap();
    let state = composer_state(
        before
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap()
            .response,
    );
    assert!(
        state
            .bindings
            .iter()
            .any(|binding| binding.context == clean)
    );
    assert!(
        !state
            .bindings
            .iter()
            .any(|binding| binding.context == retain)
    );
    assert!(cleaned.try_recv().is_err());
    assert!(edited.try_recv().is_err());
    release.send(()).unwrap();
    cleaned
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    edited
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    app.close(false).unwrap();

    let reopened = open(&root);
    let state = composer_state(reopened.execute(view, read()).unwrap());
    assert!(
        !state
            .bindings
            .iter()
            .any(|binding| binding.context == clean)
    );
    assert!(
        state
            .bindings
            .iter()
            .any(|binding| binding.context == retain)
    );
    reopened.close(false).unwrap();
}
