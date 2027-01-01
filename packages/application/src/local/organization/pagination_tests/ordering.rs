use super::*;
use windows::cold_fixture;

#[test]
fn creation_order_survives_updates_and_opening_history() {
    use std::io::Write;

    let fixture = cold_fixture(1);
    let config_path = fixture.0.join("generic-config.json");
    let mut config: crate::repository::PersistedConfig =
        serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    config.conversation_browser_preferences.group_sort = ConversationGroupSort::Activity;
    config.conversation_browser_preferences.group_order.clear();
    config.conversation_browser_group_limit = 100;
    config.conversation_browser_total_limit = 100;
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let app = fixture.open();
    let order = |page: &crate::ConfigurationSnapshot| {
        (
            page.conversations
                .iter()
                .map(|row| row.conversation.id.clone())
                .collect::<Vec<_>>(),
            page.conversation_groups
                .iter()
                .map(|group| group.key.clone())
                .collect::<Vec<_>>(),
        )
    };
    let initial = Fixture::read(&app, "creation-order");
    let initial_order = order(&initial);
    let bumped_native = "00000000-0000-4000-8000-000005000000";
    let bumped_id = format!("synthetic:{bumped_native}");
    assert_eq!(
        initial.conversations[0].conversation.id,
        "synthetic:00000000-0000-4000-8000-000000000000"
    );
    assert_eq!(initial.conversation_groups[0].key, Fixture::key(0));
    let initial_updated = initial
        .conversations
        .iter()
        .find(|row| row.conversation.id == bumped_id)
        .unwrap()
        .conversation
        .updated_at_unix_ms;

    let bumped_path = fixture
        .0
        .join(format!("state/projects/group-5/{bumped_native}.jsonl"));
    let answer = serde_json::json!({
        "type":"assistant", "uuid":"late-answer", "parentUuid":"u-5-0", "sessionId":bumped_native,
        "cwd":"/synthetic/project-5", "timestamp":"2026-01-02T00:00:00Z",
        "message":{"role":"assistant", "content":[{"type":"text","text":"A later answer"}]}
    });
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(&bumped_path)
            .unwrap(),
        "{answer}"
    )
    .unwrap();
    let updated = Fixture::read(&app, "creation-order");
    let bumped = updated
        .conversations
        .iter()
        .find(|row| row.conversation.id == bumped_id)
        .unwrap();
    assert!(
        bumped.conversation.updated_at_unix_ms > initial_updated,
        "the fixture must prove that a later message/update was observed"
    );
    assert_eq!(
        order(&updated),
        initial_order,
        "a later message or background update must not reorder rows or groups"
    );

    let Response::OpenConversation(opened) = app
        .execute(
            ClientViewId("creation-order".into()),
            Command::OpenConversation {
                runtime_id: "synthetic".into(),
                conversation_id: bumped_id.clone(),
            },
        )
        .unwrap()
    else {
        panic!("the updated conversation should open")
    };
    assert!(opened.snapshot.is_some());
    let reopened = Fixture::read(&app, "creation-order");
    assert_eq!(
        order(&reopened),
        initial_order,
        "opening history must not reorder rows or groups"
    );

    let new_native = "00000000-0000-4000-8000-000001000099";
    let new_record = serde_json::json!({"type":"user", "uuid":"u-1-99", "parentUuid":null,
        "sessionId":new_native, "cwd":"/synthetic/project-1", "timestamp":"2026-01-03T00:00:00Z",
        "message":{"role":"user", "content":"Newly created conversation"}});
    fs::write(
        fixture
            .0
            .join(format!("state/projects/group-1/{new_native}.jsonl")),
        format!("{new_record}\n"),
    )
    .unwrap();
    let with_new = Fixture::read(&app, "creation-order");
    let (rows, groups) = order(&with_new);
    assert_eq!(groups[0], Fixture::key(1));
    assert_eq!(
        rows[0],
        format!("synthetic:{new_native}"),
        "the newest creation leads the list"
    );
    assert_eq!(
        groups,
        vec![
            Fixture::key(1),
            Fixture::key(0),
            Fixture::key(2),
            Fixture::key(3),
            Fixture::key(4),
            Fixture::key(5),
        ],
        "the group containing the newest creation moves ahead without touching other groups"
    );
    let project_one = rows
        .iter()
        .filter(|id| id.contains("000001"))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(
        project_one,
        vec![
            format!("synthetic:{new_native}"),
            "synthetic:00000000-0000-4000-8000-000001000000".to_string(),
        ],
        "the new row leads its group while the existing row keeps its place"
    );
    app.close(false).unwrap();
}
