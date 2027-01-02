use super::*;
use crate::service::intent_tests::enqueue;

const CONVERSATION: &str = "cloud:space/long";

fn page(before: Option<String>, retain: bool) -> Command {
    Command::ReadConversationHistoryPage {
        runtime_id: "cloud".into(),
        conversation_id: CONVERSATION.into(),
        before,
        retain,
    }
}

pub(super) fn history_intent_fixture(root: &TempRoot) -> ApplicationService {
    fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/window_history.py"),
    )
    .unwrap();
    let app = open_cohub_agent_fixture(root);
    let browser = ClientViewId("history-browser".into());
    app.execute(browser.clone(), Command::UpsertRuntime {
        runtime: serde_json::from_value(serde_json::json!({
            "id":"cloud", "name":"Cohub", "enabled":true, "typeId":"cohub-10", "gatewayId":"default",
            "settings":{"binary":"/usr/bin/false", "nodeBinary":root.executable("cohub-python-node", velune_test_support::COHUB_PYTHON_NODE), "agentDir":root.to_path_buf()},
        })).unwrap(),
    }).unwrap();
    app
}

fn queued_older_pages(release_view: bool) {
    let root = TempRoot::new("cohub-history-intents");
    let app = history_intent_fixture(&root);
    let browser = ClientViewId("history-browser".into());
    let other = ClientViewId("other-view".into());
    let Response::ReadConversationHistoryPage(Some(initial)) =
        app.execute(browser.clone(), page(None, true)).unwrap()
    else {
        panic!("expected the retained head page");
    };
    let cursor = initial.snapshot.older_cursor.unwrap();
    let count = || {
        fs::read_to_string(root.join("history-calls"))
            .unwrap()
            .lines()
            .filter(|line| *line == "read_page space/long")
            .count()
    };
    let reads = count();
    fs::write(root.join("block-window"), "").unwrap();
    let head = enqueue(&app, &other, page(None, false));
    until(|| root.join("head-started").exists().then_some(()));
    let older = enqueue(&app, &browser, page(Some(cursor.clone()), true));
    let duplicate =
        (!release_view).then(|| enqueue(&app, &browser, page(Some(cursor.clone()), true)));
    if release_view {
        app.execute(browser, Command::ReleaseView).unwrap();
    } else {
        app.execute(other, Command::ReadComposerOwner).unwrap();
    }
    fs::write(root.join("release-head"), "").unwrap();

    head.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    let older = older.recv_timeout(Duration::from_secs(5)).unwrap();
    if let Some(duplicate) = duplicate {
        let Response::ReadConversationHistoryPage(Some(result)) = older.unwrap().response else {
            panic!("expected the older page");
        };
        assert!(
            result
                .snapshot
                .message_ids
                .iter()
                .any(|id| id == "cohub-user:396")
        );
        assert_ne!(
            result.snapshot.older_cursor.as_deref(),
            Some(cursor.as_str())
        );
        let Response::ReadConversationHistoryPage(Some(shared)) = duplicate
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap()
            .response
        else {
            panic!("expected the shared older page");
        };
        assert_eq!(shared.snapshot.message_ids, result.snapshot.message_ids);
        assert_eq!(count(), reads + 2, "one head and one older-page read");
    } else {
        let Err(failure) = older else {
            panic!("closed view received history");
        };
        assert_eq!(failure.class(), FailureClass::Stale);
        assert!(failure.message.contains("视图") && failure.message.contains("关闭"));
        assert_eq!(
            count(),
            reads + 1,
            "closed view must not load an older page"
        );
    }
    app.close(false).unwrap();
}

#[test]
fn older_history_intent_survives_an_in_flight_head_read() {
    queued_older_pages(false);
}

#[test]
fn older_history_intent_rejects_a_closed_view() {
    queued_older_pages(true);
}

#[test]
fn history_intent_foreground_capacity_delays_reads_without_rejecting() {
    let root = TempRoot::new("cohub-history-capacity");
    let app = history_intent_fixture(&root);
    fs::write(root.join("block-window"), "").unwrap();
    let readers = (0..12)
        .map(|index| {
            enqueue(
                &app,
                &ClientViewId(format!("reader-{index}")),
                Command::ReadConversationHistoryPage {
                    runtime_id: "cloud".into(),
                    conversation_id: format!("cloud:space/window-{index}"),
                    before: None,
                    retain: false,
                },
            )
        })
        .collect::<Vec<_>>();
    until(|| root.join("head-started").exists().then_some(()));
    app.execute(
        ClientViewId("owner-barrier".into()),
        Command::ReadComposerOwner,
    )
    .unwrap();
    fs::write(root.join("release-head"), "").unwrap();
    for read in readers {
        assert!(matches!(
            read.recv_timeout(Duration::from_secs(10))
                .unwrap()
                .unwrap()
                .response,
            Response::ReadConversationHistoryPage(Some(_))
        ));
    }
    app.close(false).unwrap();
}

#[test]
fn model_catalog_intents_wait_for_worker_capacity() {
    let root = TempRoot::new("cohub-model-intent-capacity");
    let app = history_intent_fixture(&root);
    let view = ClientViewId("model-browser".into());
    fs::write(root.join("block-models"), []).unwrap();
    let replies = (0..12)
        .map(|index| {
            enqueue(
                &app,
                &view,
                Command::ReadRuntimeModels {
                    runtime_id: "cloud".into(),
                    conversation_id: Some(format!("cloud:space-{index}/session")),
                    project: None,
                    model_id: None,
                    mode: Default::default(),
                },
            )
        })
        .collect::<Vec<_>>();
    until(|| root.join("models-started").exists().then_some(()));
    app.execute(view, Command::ReadComposerOwner).unwrap();
    fs::write(root.join("release-models"), []).unwrap();
    for reply in replies {
        assert!(matches!(
            reply.recv_timeout(Duration::from_secs(10)).unwrap().unwrap().response,
            Response::ReadRuntimeModels(models) if models.retained_models().unwrap_or_default().iter().any(|model| model.name == "Synthetic")
        ));
    }
    app.close(false).unwrap();
}
