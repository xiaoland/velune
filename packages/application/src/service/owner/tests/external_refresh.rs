use super::*;

#[test]
fn unchanged_claude_history_preserves_pages_and_external_writes_refresh_them() {
    use crate::config::{ConversationMarks, ConversationOrganization};

    let root = TempRoot::new("unchanged-claude-history");
    let fixture = SyntheticClaude::new(&root);
    fixture.write_history(0, 5);
    let (repository, _) = crate::repository::Repository::open(&root).unwrap();
    let id = |index| format!("claude:{}", synthetic_id(index));
    repository
        .store_conversation_organization(&ConversationOrganization {
            read_baseline_unix_ms: crate::local::unix_ms_now(),
            conversations: vec![
                ConversationMarks {
                    conversation_id: id(0),
                    archived_at_unix_ms: Some(1),
                    marked_unread: true,
                    ..Default::default()
                },
                ConversationMarks {
                    conversation_id: id(1),
                    pinned_at_unix_ms: Some(1),
                    marked_unread: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .unwrap();
    drop(repository);

    let app = fixture.open(&root);
    let view = ClientViewId("archive-semantics".into());
    let list = |archived| {
        let Response::ShowArchivedConversations(snapshot) = app
            .execute(
                view.clone(),
                Command::ShowArchivedConversations { archived },
            )
            .unwrap()
        else {
            panic!("expected browser snapshot");
        };
        snapshot
    };
    let snapshot = |page: &crate::ConfigurationSnapshot| {
        serde_json::json!({
            "conversations": page.conversations,
            "groups": page.conversation_groups,
            "projects": page.conversation_projects,
            "directoryProjects": page.working_directory_projects,
            "archived": page.shows_archived,
            "failures": page.history_failures,
        })
    };

    let active = list(false);
    assert_eq!(active.conversations.len(), 4);
    assert!(
        active
            .conversations
            .iter()
            .any(|row| row.pinned && row.unread)
    );
    let archived = list(true);
    assert_eq!(archived.conversations.len(), 1);
    assert!(archived.conversations[0].archived && !archived.conversations[0].unread);
    assert_eq!(snapshot(&active), snapshot(&list(false)));
    assert_eq!(snapshot(&archived), snapshot(&list(true)));

    std::fs::remove_file(fixture.history.join(format!("{}.jsonl", synthetic_id(0)))).unwrap();
    fixture.write_history(5, 6);
    let native_id = synthetic_id(1);
    let record = serde_json::json!({
        "uuid": native_id, "sessionId": native_id, "cwd": fixture.workspace,
        "type": "user", "timestamp": "2026-01-01T00:00:00Z",
        "message": { "role": "user", "content": "updated by the native runtime" },
    });
    std::fs::write(
        fixture.history.join(format!("{native_id}.jsonl")),
        format!("{record}\n"),
    )
    .unwrap();

    assert!(list(true).conversations.is_empty());
    let refreshed = list(false);
    assert!(
        refreshed
            .conversations
            .iter()
            .any(|row| row.conversation.id == id(5))
    );
    let Response::SearchConversations(search) = app
        .execute(
            view,
            Command::SearchConversations {
                text: "updated by the native runtime".into(),
            },
        )
        .unwrap()
    else {
        panic!("expected search results");
    };
    assert_eq!(search.conversations.len(), 1);
    assert_eq!(search.conversations[0].conversation.id, id(1));
    assert!(search.conversations[0].pinned);
    app.close(true).unwrap();
}
