use super::*;

#[test]
fn a_cold_native_failure_stays_attention_when_opened_and_mark_read_survives_restarts() {
    use crate::config::ConversationStatusGroup;
    use std::io::Write;

    let fixture = cold_fixture(1);
    let config_path = fixture.0.join("generic-config.json");
    let mut config: crate::repository::PersistedConfig =
        serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    config.conversation_browser_preferences.grouping = ConversationBrowserGrouping::Status;
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let (repository, _) = crate::repository::Repository::open(&fixture.0).unwrap();
    repository
        .store_conversation_organization(&crate::config::ConversationOrganization {
            attention_baseline_unix_ms: Some(0),
            ..Default::default()
        })
        .unwrap();
    drop(repository);

    let native = "00000000-0000-4000-8000-000000000000";
    let id = format!("synthetic:{native}");
    let path = fixture
        .0
        .join(format!("state/projects/group-0/{native}.jsonl"));
    let error = serde_json::json!({
        "type":"assistant", "uuid":"failure", "parentUuid":"u-0-0", "sessionId":native,
        "cwd":"/synthetic/project-0", "timestamp":"2026-01-02T00:00:00Z", "isApiErrorMessage":true,
        "message":{"role":"assistant", "content":[{"type":"text","text":"Fixture error"}]}
    });
    writeln!(
        fs::OpenOptions::new().append(true).open(path).unwrap(),
        "{error}"
    )
    .unwrap();
    let attention = ConversationGroupKey::Status {
        status: ConversationStatusGroup::Attention,
    };
    let row = |app: &ApplicationService| {
        Fixture::read(app, "cold-failure")
            .conversations
            .into_iter()
            .find(|row| row.conversation.id == id)
    };
    let in_attention = |app: &ApplicationService| {
        row(app).is_some_and(|row| row.group.as_ref() == Some(&attention) && row.failed)
    };

    let app = fixture.open();
    assert!(
        in_attention(&app),
        "the cold native failure enters Attention"
    );
    let first = row(&app).unwrap();
    assert!(
        first
            .conversation
            .native_activity
            .as_ref()
            .and_then(|activity| activity.failure.as_ref())
            .is_some(),
        "this regression must use native summary evidence rather than a live observation"
    );
    let Response::OpenConversation(opened) = app
        .execute(
            ClientViewId("cold-failure".into()),
            Command::OpenConversation {
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
            },
        )
        .unwrap()
    else {
        panic!("the failed conversation should open")
    };
    assert!(opened.snapshot.is_some());
    assert!(
        in_attention(&app),
        "merely opening the failure must not settle it"
    );
    app.close(false).unwrap();

    let app = fixture.open();
    assert!(
        in_attention(&app),
        "the cold failure is still attention before any local observation"
    );
    let row = row(&app).unwrap();
    let displayed = row.conversation.updated_at_unix_ms;
    let Response::OrganizeConversations(receipt) = app
        .execute(
            ClientViewId("cold-failure".into()),
            Command::OrganizeConversations {
                conversations: vec![crate::ConversationReference {
                    runtime_id: "synthetic".into(),
                    conversation_id: id.clone(),
                    native_read_state: None,
                    displayed_activity_unix_ms: displayed,
                    displayed_content_version: None,
                }],
                change: ConversationOrganizationChange::MarkRead,
            },
        )
        .unwrap()
    else {
        panic!("organization response")
    };
    let listing = receipt.listing.into_snapshot().unwrap();
    assert!(
        listing
            .conversations
            .iter()
            .filter(|row| row.conversation.id == id)
            .all(|row| row.group.as_ref() != Some(&attention) && !row.failed),
        "MarkRead records the native failure id even without a live observation"
    );
    app.close(false).unwrap();

    let app = fixture.open();
    let reopened = Fixture::read(&app, "cold-failure");
    assert!(
        reopened
            .conversations
            .iter()
            .filter(|row| row.conversation.id == id)
            .all(|row| row.group.as_ref() != Some(&attention) && !row.failed),
        "the dismissal persists across another restart"
    );
    app.close(false).unwrap();
}
