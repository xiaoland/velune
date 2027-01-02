use super::history_intents::history_intent_fixture;
use super::*;
use crate::service::intent_tests::enqueue;
use velune_application_api::RuntimeModelReadMode;

fn read_models(runtime: &str) -> Command {
    Command::ReadRuntimeModels {
        runtime_id: runtime.into(),
        conversation_id: Some(format!("{runtime}:space/session")),
        project: None,
        model_id: None,
        mode: Default::default(),
    }
}

fn probes(root: &TempRoot) -> usize {
    fs::read_to_string(root.join("history-calls"))
        .unwrap_or_default()
        .lines()
        .filter(|line| line.starts_with("models "))
        .count()
}

fn names(response: Response) -> Vec<String> {
    let Response::ReadRuntimeModels(models) = response else {
        panic!("expected runtime models");
    };
    models
        .retained_models()
        .unwrap_or_default()
        .iter()
        .map(|model| model.name.clone())
        .collect()
}

/// Fails when each client asking for the same catalog starts its own probe.
#[test]
fn clients_asking_for_one_catalog_share_one_probe() {
    let root = TempRoot::new("cohub-model-shared-probe");
    let app = history_intent_fixture(&root);
    fs::write(root.join("block-models"), []).unwrap();
    let replies = (0..4)
        .map(|index| {
            enqueue(
                &app,
                &ClientViewId(format!("client-{index}")),
                read_models("cloud"),
            )
        })
        .collect::<Vec<_>>();
    until(|| root.join("models-started").exists().then_some(()));
    std::thread::sleep(Duration::from_millis(200));
    fs::write(root.join("release-models"), []).unwrap();
    for reply in replies {
        assert_eq!(
            names(
                reply
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .unwrap()
                    .response
            ),
            ["Synthetic"]
        );
    }
    assert_eq!(probes(&root), 1);
    app.close(false).unwrap();
}

/// Fails when an observation older than the freshness window makes the picker wait
/// for a new probe, or when the old one is never refreshed.
#[test]
fn an_old_observation_answers_at_once_and_refreshes_behind_it() {
    let root = TempRoot::new("cohub-model-stale-refresh");
    let app = history_intent_fixture(&root);
    let view = ClientViewId("picker".into());
    assert_eq!(
        names(app.execute(view.clone(), read_models("cloud")).unwrap()),
        ["Synthetic"]
    );
    assert_eq!(probes(&root), 1);
    std::thread::sleep(Duration::from_millis(600));
    fs::write(root.join("block-models"), []).unwrap();
    let reopened = enqueue(&app, &view, read_models("cloud"));
    let answer = reopened
        .recv_timeout(Duration::from_secs(5))
        .expect("the picker waited for the probe");
    assert_eq!(names(answer.unwrap().response), ["Synthetic"]);
    until(|| root.join("models-started").exists().then_some(()));
    let concurrent = enqueue(&app, &ClientViewId("second".into()), read_models("cloud"));
    assert_eq!(
        names(
            concurrent
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap()
                .response
        ),
        ["Synthetic"]
    );
    fs::write(root.join("release-models"), []).unwrap();
    until(|| (probes(&root) == 2).then_some(()));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        probes(&root),
        2,
        "the refresh is one probe, however many ask"
    );
    app.close(false).unwrap();
}

fn catalog(response: Response) -> velune_application_api::RuntimeModelCatalog {
    let Response::ReadRuntimeModels(catalog) = response else {
        panic!("expected runtime models");
    };
    catalog
}

/// Fails when the first open after a restart waits for a probe although the host has
/// seen the catalog before, or when the old list is not refreshed behind the answer.
#[test]
fn a_restart_keeps_the_last_observation_and_refreshes_behind_it() {
    let root = TempRoot::new("cohub-model-persisted");
    let app = history_intent_fixture(&root);
    let view = ClientViewId("picker".into());
    let first = catalog(app.execute(view.clone(), read_models("cloud")).unwrap());
    assert!(
        first
            .last_good
            .as_ref()
            .map(|known| known.observed_at_ms)
            .is_some()
            && !first.attempt.is_some()
    );
    app.close(false).unwrap();

    fs::write(root.join("block-models"), []).unwrap();
    let app = open_cohub_agent_fixture(&root);
    let reopened = catalog(
        enqueue(&app, &view, read_models("cloud"))
            .recv_timeout(Duration::from_secs(5))
            .expect("the picker waited for a probe after the restart")
            .unwrap()
            .response,
    );
    assert_eq!(
        reopened.retained_models().unwrap_or_default(),
        first.retained_models().unwrap_or_default()
    );
    assert_eq!(
        reopened
            .last_good
            .as_ref()
            .map(|known| known.observed_at_ms),
        first.last_good.as_ref().map(|known| known.observed_at_ms)
    );
    assert!(reopened.attempt.is_some());
    assert!(!reopened.last_good.as_ref().unwrap().fresh);
    assert_ne!(first.observation_epoch, reopened.observation_epoch);
    until(|| root.join("models-started").exists().then_some(()));
    fs::write(root.join("release-models"), []).unwrap();
    until(|| (probes(&root) == 2).then_some(()));
    app.close(false).unwrap();
}

fn watch_models(app: &ApplicationService, cursor: u64) -> Option<u64> {
    use velune_application_api::{DataCursor, DataTopic};
    let Response::AwaitChanges(notice) = app
        .execute(
            ClientViewId("watcher".into()),
            Command::AwaitChanges {
                list: None,
                composer: None,
                conversations: Vec::new(),
                topics: vec![DataCursor {
                    topic: DataTopic::RuntimeModels,
                    cursor,
                }],
                wait_ms: 2500,
            },
        )
        .unwrap()
    else {
        panic!("expected a change notice")
    };
    notice.topics.into_iter().next().map(|next| next.cursor)
}

/// Fails when a refresh that finds the same list stays silent: a client that was told
/// the list is refreshing would wait for it for good.
#[test]
fn a_refresh_that_finds_the_same_list_still_ends_with_an_announcement() {
    let root = TempRoot::new("cohub-model-refresh-ends");
    let app = history_intent_fixture(&root);
    let view = ClientViewId("picker".into());
    let cursor = watch_models(&app, 0).expect("initial cursor");
    assert!(
        !catalog(app.execute(view.clone(), read_models("cloud")).unwrap())
            .attempt
            .is_some()
    );
    let cursor = watch_models(&app, cursor).expect("initial settlement");
    std::thread::sleep(Duration::from_millis(600));
    assert!(
        catalog(app.execute(view.clone(), read_models("cloud")).unwrap())
            .attempt
            .is_some()
    );
    assert!(
        watch_models(&app, cursor).is_some(),
        "the refresh ended without telling the clients"
    );
    let settled = catalog(app.execute(view, read_models("cloud")).unwrap());
    assert!(!settled.attempt.is_some());
    assert_eq!(settled.failure, None);
    app.close(false).unwrap();
}

/// Fails when a refresh that finds a different list does not reach the clients that
/// were shown the old one.
#[test]
fn a_refresh_that_finds_a_different_list_is_pushed() {
    let root = TempRoot::new("cohub-model-pushed");
    let app = history_intent_fixture(&root);
    let view = ClientViewId("picker".into());
    let watch = |cursor| watch_models(&app, cursor);
    let cursor = watch(0).expect("initial cursor");
    assert_eq!(
        names(app.execute(view.clone(), read_models("cloud")).unwrap()),
        ["Synthetic"]
    );
    let cursor = watch(cursor).expect("initial settlement");
    std::thread::sleep(Duration::from_millis(600));
    fs::write(root.join("newer-models"), []).unwrap();
    assert_eq!(
        names(app.execute(view.clone(), read_models("cloud")).unwrap()),
        ["Synthetic"],
        "the old list answers first"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "the new list was not pushed"
        );
        if watch(cursor).is_some() {
            break;
        }
    }
    assert_eq!(
        names(app.execute(view, read_models("cloud")).unwrap()),
        ["Synthetic 2"]
    );
    app.close(false).unwrap();
}

/// Fails when a space that was never read answers with an empty list instead of the reason it cannot be read.
#[test]
fn cohub_space_never_read_reports_its_failure() {
    let root = TempRoot::new("cohub-space-never-read");
    root.write(
        "cohub_history.mjs",
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    );
    root.write(
        "cohub_rpc.mjs",
        include_str!("../../../../test-support/fixtures/cohub/address_rpc.py"),
    );
    let view = ClientViewId("cohub-space-never-read".into());
    let app = open_cohub_agent_fixture(&root);
    let agent = import_cohub_fixture_agent(&root, &app, &view);
    root.touch("unreadable-address-space");
    let response = app
        .execute(
            view,
            Command::ReadRuntimeModels {
                runtime_id: agent.id.clone(),
                conversation_id: Some("cohub-1:space/session".into()),
                project: None,
                model_id: None,
                mode: Default::default(),
            },
        )
        .unwrap();
    let observed = catalog(response);
    assert!(observed.last_good.is_none());
    let failure = observed.failure.unwrap().cause;
    assert_eq!(failure.class(), FailureClass::Unavailable);
    assert_eq!(failure.code, "cohub_capabilities_space_access_denied");
    assert_eq!(failure.phase, "cohub_space_runtime_read");
    assert!(failure.message.contains("访问权限"));
}

#[test]
fn first_model_read_settles_for_other_views() {
    let root = TempRoot::new("cohub-model-first-settlement");
    let app = history_intent_fixture(&root);
    let cursor = watch_models(&app, 0).expect("initial cursor");
    let response = app
        .execute(ClientViewId("reader".into()), read_models("cloud"))
        .unwrap();
    assert_eq!(names(response), ["Synthetic"]);
    assert!(
        watch_models(&app, cursor).is_some(),
        "first model read did not publish its settlement"
    );
    app.close(false).unwrap();
}

fn model_mode(mode: RuntimeModelReadMode, space: &str) -> Command {
    Command::ReadRuntimeModels {
        runtime_id: "cloud".into(),
        conversation_id: Some(format!("cloud:{space}/session")),
        project: None,
        model_id: None,
        mode,
    }
}

fn set_clock(app: &ApplicationService, at: Instant, at_ms: i64) {
    app.sender
        .send(Job::ExecutableContinuation(Box::new(move |owner| {
            owner.application.runtime.set_catalog_clock((at, at_ms));
        })))
        .unwrap();
}

#[test]
fn model_observation_distinguishes_never_pending_empty_and_failed() {
    let root = TempRoot::new("cohub-model-observation");
    let app = history_intent_fixture(&root);
    let read = |view: &str, mode| {
        catalog(
            app.execute(ClientViewId(view.into()), model_mode(mode, "space"))
                .unwrap(),
        )
    };
    let cursor = watch_models(&app, 0).unwrap();
    let start = Instant::now();
    set_clock(&app, start, 1000);
    let never = read("one", RuntimeModelReadMode::Observe);
    assert!(never.last_good.is_none() && never.attempt.is_none() && never.failure.is_none());
    assert_eq!(probes(&root), 0);
    root.touch("block-models");
    root.touch("fail-models");
    let pending = read("one", RuntimeModelReadMode::Refresh);
    assert!(pending.last_good.is_none() && pending.attempt.is_some() && pending.failure.is_none());
    assert_eq!(read("two", RuntimeModelReadMode::Observe), pending);
    let joined = enqueue(
        &app,
        &ClientViewId("two".into()),
        model_mode(RuntimeModelReadMode::Automatic, "space"),
    );
    assert_eq!(
        catalog(
            joined
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .unwrap()
                .response
        ),
        pending
    );
    root.touch("release-models");
    let cursor = watch_models(&app, cursor).unwrap();
    let failed = read("two", RuntimeModelReadMode::Automatic);
    assert!(failed.last_good.is_none() && failed.attempt.is_none() && failed.failure.is_some());
    assert!(failed.version > pending.version);
    assert_eq!(probes(&root), 1);
    set_clock(&app, start + Duration::from_secs(1), 2000);
    assert_eq!(read("two", RuntimeModelReadMode::Observe), failed);
    fs::remove_file(root.join("fail-models")).unwrap();
    let _ = read("one", RuntimeModelReadMode::Refresh);
    let cursor = watch_models(&app, cursor).unwrap();
    let good = read("two", RuntimeModelReadMode::Observe);
    assert!(good.last_good.as_ref().unwrap().fresh);
    assert_eq!(
        good.last_good.as_ref().map(|known| known.observed_at_ms),
        Some(2000)
    );
    set_clock(&app, start + Duration::from_secs(2), 3000);
    root.touch("fail-models");
    let refreshing = read("one", RuntimeModelReadMode::Automatic);
    assert!(refreshing.attempt.is_some() && !refreshing.last_good.as_ref().unwrap().fresh);
    let next = watch_models(&app, cursor).unwrap();
    assert_eq!(next, cursor.wrapping_add(1));
    let stale = read("two", RuntimeModelReadMode::Automatic);
    assert_eq!(
        stale.retained_models().unwrap_or_default(),
        good.retained_models().unwrap_or_default()
    );
    assert_eq!(
        stale.last_good.as_ref().map(|known| known.observed_at_ms),
        good.last_good.as_ref().map(|known| known.observed_at_ms)
    );
    assert!(!stale.last_good.as_ref().unwrap().fresh && stale.fresh_models().is_none());
    assert_eq!(stale.failure.as_ref().unwrap().at_ms, 3000);
    assert!(stale.attempt.is_none());
    assert_eq!(probes(&root), 3, "cooldown must suppress automatic retries");
    set_clock(&app, start + Duration::from_secs(3), 4000);
    assert_eq!(read("two", RuntimeModelReadMode::Observe), stale);
    fs::remove_file(root.join("fail-models")).unwrap();
    root.touch("empty-models");
    let _ = read("one", RuntimeModelReadMode::Refresh);
    let cursor = watch_models(&app, next).unwrap();
    assert_eq!(cursor, next.wrapping_add(1));
    let empty = read("two", RuntimeModelReadMode::Observe);
    assert!(
        empty
            .last_good
            .as_ref()
            .is_some_and(|known| known.fresh && known.models.is_empty())
    );
    assert!(empty.failure.is_none() && empty.attempt.is_none());
    app.close(false).unwrap();
}

#[test]
fn model_queue_failure_settles_with_and_without_waiters() {
    let root = TempRoot::new("cohub-model-queue-failure");
    let app = history_intent_fixture(&root);
    let view = ClientViewId("reader".into());
    let cursor = watch_models(&app, 0).unwrap();
    let good = catalog(app.execute(view.clone(), read_models("cloud")).unwrap());
    let cursor = watch_models(&app, cursor).unwrap();
    app.sender
        .send(Job::ExecutableContinuation(Box::new(|owner| {
            owner.catalogs.stop_for_test()
        })))
        .unwrap();
    let pending = catalog(
        app.execute(
            view.clone(),
            model_mode(RuntimeModelReadMode::Refresh, "space"),
        )
        .unwrap(),
    );
    assert!(pending.attempt.is_some());
    let next = watch_models(&app, cursor).unwrap();
    assert_eq!(next, cursor.wrapping_add(1));
    let stale = catalog(
        app.execute(
            view.clone(),
            model_mode(RuntimeModelReadMode::Observe, "space"),
        )
        .unwrap(),
    );
    assert_eq!(
        stale.retained_models().unwrap_or_default(),
        good.retained_models().unwrap_or_default()
    );
    assert_eq!(
        stale.last_good.as_ref().map(|known| known.observed_at_ms),
        good.last_good.as_ref().map(|known| known.observed_at_ms)
    );
    assert!(stale.attempt.is_none());
    assert_eq!(
        stale.failure.unwrap().cause.code,
        "model_catalog_worker_stopped"
    );
    let failed = catalog(
        app.execute(view, model_mode(RuntimeModelReadMode::Automatic, "another"))
            .unwrap(),
    );
    assert!(failed.last_good.is_none() && failed.attempt.is_none());
    assert_eq!(
        failed.failure.unwrap().cause.code,
        "model_catalog_worker_stopped"
    );
    assert_eq!(watch_models(&app, next), Some(next.wrapping_add(1)));
    app.close(false).unwrap();
}
