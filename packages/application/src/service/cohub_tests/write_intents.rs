use super::*;
use crate::service::intent_tests::enqueue;
use crate::{ConversationOrganizationChange, ConversationReference, FailureClass};
use velune_application_api::OrganizationItemStatus;

#[test]
fn cohub_management_intent_waits_for_other_writes_on_its_target() {
    let root = TempRoot::new("cohub-management-intent");
    fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("management".into());
    let closed = ClientViewId("closed-management".into());
    import_cohub_fixture_agent(&root, &app, &view);
    let id = "cohub-1:space/session";
    let rename = |title: &str| Command::RenameConversation {
        runtime_id: "cohub-1".into(),
        conversation_id: id.into(),
        title: title.into(),
    };
    let first = enqueue(&app, &view, rename("Hold first rename"));
    until(|| root.join("rename-in-flight").exists().then_some(()));
    let second = enqueue(&app, &view, rename("Second rename"));
    let archive = enqueue(
        &app,
        &view,
        Command::OrganizeConversations {
            conversations: vec![ConversationReference {
                runtime_id: "cohub-1".into(),
                conversation_id: id.into(),
                native_read_state: None,
                displayed_activity_unix_ms: None,
                displayed_content_version: None,
            }],
            change: ConversationOrganizationChange::Archive,
        },
    );
    let abandoned = enqueue(&app, &closed, rename("Closed view rename"));
    app.execute(closed, Command::ReleaseView).unwrap();
    fs::write(root.join("release-rename"), []).unwrap();
    first.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    second
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    let Response::OrganizeConversations(receipt) = archive
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap()
        .response
    else {
        panic!("archive receipt");
    };
    assert!(matches!(
        receipt.items[0].status,
        OrganizationItemStatus::Applied { .. }
    ));
    let failure = abandoned
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .err()
        .expect("closing the view must discard its queued rename");
    assert_eq!(failure.class(), FailureClass::Stale);
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("cohub-history-actions.json")).unwrap())
            .unwrap();
    assert_eq!(
        state,
        serde_json::json!({"title": "Second rename", "archived": true})
    );
    app.close(false).unwrap();
}
