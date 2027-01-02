use super::*;

#[test]
fn a_migrated_project_survives_removal_of_its_only_evidence_row() {
    let fixture = Fixture::new(false);
    let (repository, _) = crate::repository::Repository::open(&fixture.0).unwrap();
    repository
        .store_conversation_organization(&crate::config::ConversationOrganization {
            conversations: vec![ConversationMarks {
                conversation_id: "synthetic:0-0".into(),
                pinned_at_unix_ms: Some(1),
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    drop(repository);
    let config = fixture.0.join("generic-config.json");
    let settings: crate::repository::PersistedConfig =
        serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    fs::write(config, serde_json::to_vec(&settings).unwrap()).unwrap();
    let read = |service: &ApplicationService| {
        let Response::ReadConfiguration(page) = service
            .execute(
                ClientViewId("migrated-project".into()),
                Command::ReadConfiguration,
            )
            .unwrap()
        else {
            panic!("expected the list")
        };
        page.conversations
            .iter()
            .map(|row| row.conversation.id.clone())
            .collect::<Vec<_>>()
    };
    let app = fixture.open();
    assert!(read(&app).iter().any(|id| id == "synthetic:0-0"));
    app.close(true).unwrap();

    let history = fixture.0.join("huihua_sessions.mts");
    let source = fs::read_to_string(&history).unwrap();
    let deleted = source.replace(
        "for row in range(4)]",
        "for row in range(4) if (group,row)!=(0,0)]",
    );
    assert_ne!(deleted, source);
    fs::write(history, deleted).unwrap();
    let reopened = fixture.open();
    let ids = read(&reopened);
    assert!(!ids.iter().any(|id| id == "synthetic:0-0"));
    assert!(
        ids.iter().any(|id| id == "synthetic:0-1"),
        "the sibling stays in My Projects"
    );
    reopened.close(true).unwrap();
}

#[test]
fn status_groups_keep_independent_pages_and_filter_initiators_before_counting() {
    use crate::config::{ConversationInitiatorFilter, ConversationStatusGroup};
    use velune_conversation::{ConversationInitiator, ConversationTitle};

    let fixture = Fixture::new(false);
    let mut app = crate::Application::open(Options {
        home_directory: fixture.0.to_path_buf(),
        resources_directory: fixture.0.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    let make = |id: &str, at, initiator| ListedSource {
        summary: ConversationSummary {
            id: format!("synthetic:{id}"),
            title: ConversationTitle::Native(id.into()),
            updated_at_unix_ms: Some(at),
            created_at_unix_ms: Some(at),
            runtime_id: "synthetic".into(),
            cwd: None,
            native_activity: None,
            content_version: None,
            can_rename: true,
            can_delete: true,
            parent_conversation_id: None,
            native_read_state: None,
            fork_parent_id: None,
            initiator,
        }
        .into(),
        archived_natively: false,
        provisional: false,
    };
    let idle = ConversationGroupKey::Status {
        status: ConversationStatusGroup::Idle,
    };
    let review = ConversationGroupKey::Status {
        status: ConversationStatusGroup::Review,
    };
    core.conversation_browser_preferences.grouping = ConversationBrowserGrouping::Status;
    core.conversation_browser_preferences.group_order = vec![idle.clone(), review.clone()];
    core.conversation_browser_preferences.initiator = None;
    core.conversation_browser_limits.page = 2;
    core.conversation_browser_limits.total = 1;
    core.organization.read_baseline_unix_ms = 100;
    core.organization.conversations.push(ConversationMarks {
        conversation_id: "synthetic:pinned".into(),
        pinned_at_unix_ms: Some(1),
        ..Default::default()
    });
    core.marks_index.take();
    core.record_conversation_initiator("synthetic:automated", ConversationInitiator::Automation)
        .unwrap();
    let sources = vec![
        make("old-1", 1, Some(ConversationInitiator::Human)),
        make("old-2", 2, Some(ConversationInitiator::Human)),
        make("old-3", 3, Some(ConversationInitiator::Human)),
        make("review", 110, Some(ConversationInitiator::Human)),
        make("pinned", 4, Some(ConversationInitiator::Human)),
        make("agent", 120, Some(ConversationInitiator::Agent)),
        make("automated", 130, None),
    ];
    let page = core.browse_window(sources.clone(), None, true, false);
    assert_eq!(
        page.groups
            .iter()
            .map(|group| (&group.key, group.loaded, group.total))
            .collect::<Vec<_>>(),
        [
            (&ConversationGroupKey::Pinned, 1, 1),
            (&review, 1, 1),
            (&idle, 2, 3)
        ]
    );
    core.browser_window.load_more(idle.clone());
    let page = core.browse_window(sources.clone(), None, true, false);
    assert_eq!(page.groups.last().unwrap().loaded, 3);

    for (filter, expected) in [
        (ConversationInitiatorFilter::Agent, Some("synthetic:agent")),
        (
            ConversationInitiatorFilter::Automation,
            Some("synthetic:automated"),
        ),
        (ConversationInitiatorFilter::All, None),
    ] {
        core.conversation_browser_preferences.initiator = Some(filter);
        let page = core.browse_window(sources.clone(), None, true, false);
        if let Some(expected) = expected {
            assert_eq!(
                page.conversations
                    .iter()
                    .map(|row| row.conversation.id.as_str())
                    .collect::<Vec<_>>(),
                [expected],
                "initiator filtering applies to pinned and ordinary rows"
            );
            assert!(page.conversations[0].conversation.initiator.is_some());
        } else {
            assert_eq!(page.groups[1].total, 3);
        }
    }
    core.conversation_browser_preferences.runtime_id = Some("different-agent".into());
    let page = core.browse_window(sources.clone(), None, true, false);
    assert!(
        page.conversations.is_empty(),
        "the agent filter applies to pins"
    );
    core.conversation_browser_preferences.runtime_id = None;
    core.conversation_browser_preferences.project =
        crate::config::ConversationBrowserProject::Path {
            path: "/another-project".into(),
        };
    let page = core.browse_window(sources.clone(), None, true, false);
    assert_eq!(page.conversations.len(), 1);
    assert_eq!(
        page.conversations[0].group,
        Some(ConversationGroupKey::Pinned)
    );
    let page = core.browse_window(sources.clone(), Some("nonexistent"), true, false);
    assert!(
        page.conversations.is_empty(),
        "search must still filter pins"
    );
    let mut archived = sources;
    archived
        .iter_mut()
        .find(|row| row.summary.id == "synthetic:pinned")
        .unwrap()
        .archived_natively = true;
    let page = core.browse_window(archived, None, true, false);
    assert!(
        page.conversations.is_empty(),
        "an archived pin must stay out of the active list"
    );
}

#[test]
fn a_pre_upgrade_failure_is_not_attention_in_the_host_or_client_facts() {
    use velune_conversation::{
        ConversationTitle, NativeConversationActivity, NativeFailureActivity,
    };

    let fixture = Fixture::new(false);
    let mut app = crate::Application::open(Options {
        home_directory: fixture.0.to_path_buf(),
        resources_directory: fixture.0.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.conversation_browser_preferences.grouping = ConversationBrowserGrouping::Status;
    core.organization.read_baseline_unix_ms = 200;
    core.organization.attention_baseline_unix_ms = Some(200);
    let source = ListedSource {
        summary: ConversationSummary {
            id: "synthetic:old-failure".into(),
            title: ConversationTitle::Native("old failure".into()),
            updated_at_unix_ms: Some(100),
            created_at_unix_ms: Some(100),
            runtime_id: "synthetic".into(),
            cwd: None,
            content_version: None,
            native_activity: Some(NativeConversationActivity {
                content_at_unix_ms: Some(100),
                failure: Some(NativeFailureActivity {
                    event_id: "failure-1".into(),
                    occurred_at_unix_ms: Some(100),
                }),
            }),
            can_rename: true,
            can_delete: true,
            parent_conversation_id: None,
            native_read_state: None,
            fork_parent_id: None,
            initiator: None,
        }
        .into(),
        archived_natively: false,
        provisional: false,
    };
    assert!(core.failure_pre_read(&source.summary));
    assert!(!core.failure_unhandled(&source.summary));
    let page = core.browse_window(vec![source], None, true, false);
    assert_eq!(page.conversations.len(), 1);
    let row = &page.conversations[0];
    assert!(
        !row.failed,
        "the rendered row carries the settled failure state"
    );
    assert!(
        row.group
            != Some(ConversationGroupKey::Status {
                status: crate::config::ConversationStatusGroup::Attention,
            }),
        "host pagination and client-side projection receive the same non-attention state"
    );
    app.close().unwrap();
}

#[test]
fn cached_rows_follow_their_summary_and_the_organization() {
    use velune_conversation::ConversationTitle;

    let fixture = Fixture::new(false);
    let mut app = crate::Application::open(Options {
        home_directory: fixture.0.to_path_buf(),
        resources_directory: fixture.0.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    let make = |id: &str, title: &str| ListedSource {
        summary: ConversationSummary {
            id: format!("synthetic:{id}"),
            title: ConversationTitle::Native(title.into()),
            updated_at_unix_ms: Some(5),
            created_at_unix_ms: Some(5),
            runtime_id: "synthetic".into(),
            cwd: None,
            native_activity: None,
            content_version: None,
            can_rename: true,
            can_delete: true,
            parent_conversation_id: None,
            native_read_state: None,
            fork_parent_id: None,
            initiator: None,
        }
        .into(),
        archived_natively: false,
        provisional: false,
    };
    let titles = |page: &Page| {
        page.conversations
            .iter()
            .map(|item| {
                (
                    item.conversation.title.display_text().to_owned(),
                    item.pinned,
                )
            })
            .collect::<Vec<_>>()
    };
    let sources = vec![make("a", "alpha"), make("b", "beta")];
    let first = core.browse_window(sources.clone(), None, true, false);
    let again = core.browse_window(sources.clone(), None, true, false);
    assert_eq!(titles(&first), titles(&again));
    // The same listing is found again by the row cache, in either direction.
    let found = core.browse_window(sources.clone(), Some("ALP"), true, false);
    assert_eq!(titles(&found), [("alpha".to_owned(), false)]);

    // A new summary of the same conversation replaces its row.
    let renamed = vec![make("a", "gamma"), sources[1].clone()];
    let page = core.browse_window(renamed.clone(), Some("gamma"), true, false);
    assert_eq!(titles(&page), [("gamma".to_owned(), false)]);
    assert!(
        core.browse_window(renamed.clone(), Some("alpha"), true, false)
            .conversations
            .is_empty()
    );

    // Replacing the organization invalidates the rows it marks.
    let mut next = core.organization.clone();
    next.conversations.push(ConversationMarks {
        conversation_id: "synthetic:b".into(),
        pinned_at_unix_ms: Some(1),
        ..Default::default()
    });
    core.replace_organization(next);
    let page = core.browse_window(renamed, None, true, false);
    assert!(titles(&page).contains(&("beta".to_owned(), true)));
}

#[test]
fn legacy_organization_without_initiator_retains_existing_marks() {
    let root = TempRoot::new("legacy-organization-initiator");
    fs::write(root.join("conversation-organization.json"), br#"{
        "schemaVersion":3,
        "organization":{"readBaselineUnixMs":100,"conversations":[
            {"conversationID":"synthetic:old","pinnedAtUnixMs":15,"markedUnread":true,"project":"/synthetic/project"}
        ],"projects":[]}
    }"#).unwrap();
    let (repository, _) = crate::repository::Repository::open(&root).unwrap();
    let organization = repository.load_conversation_organization().unwrap();
    let old = &organization.conversations[0];
    assert_eq!(old.initiator, None);
    assert_eq!(old.pinned_at_unix_ms, Some(15));
    assert!(old.marked_unread);
    assert_eq!(old.project.as_deref(), Some("/synthetic/project"));
    assert!(
        !serde_json::to_value(old)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("initiator")
    );
}

#[test]
fn attention_precedes_pins_and_survives_a_folded_project() {
    use crate::config::{ConversationBrowserProject, ConversationStatusGroup};
    use std::io::Write;

    let fixture = cold_fixture(4);
    let (repository, _) = crate::repository::Repository::open(&fixture.0).unwrap();
    repository
        .store_conversation_organization(&crate::config::ConversationOrganization {
            attention_baseline_unix_ms: Some(0),
            ..Default::default()
        })
        .unwrap();
    drop(repository);
    let failed = "00000000-0000-4000-8000-000004000003";
    let path = fixture
        .0
        .join(format!("state/projects/group-4/{failed}.jsonl"));
    let error = serde_json::json!({
        "type":"assistant", "uuid":"failure", "parentUuid":"u-4-3", "sessionId":failed,
        "cwd":"/synthetic/project-4", "timestamp":"2026-01-02T00:00:00Z", "isApiErrorMessage":true,
        "message":{"role":"assistant", "content":[{"type":"text","text":"Fixture error"}]}
    });
    writeln!(
        fs::OpenOptions::new().append(true).open(path).unwrap(),
        "{error}"
    )
    .unwrap();
    let app = fixture.open();
    let initial = Fixture::read(&app, "view");
    // Read the failed row before folding its project. The list does not scan every
    // cold transcript just in case it ends in a failure; once observed, the state
    // must survive collapsing the source group.
    Fixture::more(&app, "view", 4);
    Fixture::more(&app, "view", 4);
    let ordinary = initial.conversations[0].conversation.clone();
    let id = format!("synthetic:{failed}");
    let reference = |summary: &ConversationSummary, observed| crate::ConversationReference {
        runtime_id: summary.runtime_id.clone(),
        conversation_id: summary.id.clone(),
        native_read_state: None,
        displayed_activity_unix_ms: observed,
        displayed_content_version: None,
    };
    let organize = |target, change| {
        app.execute(
            ClientViewId("view".into()),
            Command::OrganizeConversations {
                conversations: vec![target],
                change,
            },
        )
    };
    organize(
        reference(&ordinary, None),
        ConversationOrganizationChange::Pin,
    )
    .unwrap();
    let mut preferences = initial.conversation_browser_preferences;
    preferences.attention_first = true;
    preferences.collapsed.push(Fixture::key(4));
    let apply = |preferences| {
        let Response::SetConversationBrowserPreferences(snapshot) = app
            .execute(
                ClientViewId("view".into()),
                Command::SetConversationBrowserPreferences { preferences },
            )
            .unwrap()
        else {
            panic!("preference response")
        };
        snapshot
    };
    let snapshot = Fixture::settled(
        &app,
        "view",
        || apply(preferences.clone()),
        |snapshot| {
            snapshot.conversation_groups.first().map(|group| &group.key)
                == Some(&ConversationGroupKey::Status {
                    status: ConversationStatusGroup::Attention,
                })
        },
    );
    let attention = ConversationGroupKey::Status {
        status: ConversationStatusGroup::Attention,
    };
    assert_eq!(snapshot.conversation_groups[0].key, attention);
    assert_eq!(
        snapshot.conversation_groups[1].key,
        ConversationGroupKey::Pinned
    );
    let row = snapshot
        .conversations
        .iter()
        .find(|row| row.conversation.id == id)
        .unwrap();
    assert_eq!(row.group.as_ref(), Some(&attention));
    assert!(row.unread && row.failed);
    assert!(
        snapshot
            .conversation_groups
            .iter()
            .any(|group| group.key == Fixture::key(4) && group.collapsed)
    );

    preferences.project = ConversationBrowserProject::Path {
        path: "project-4".into(),
    };
    preferences.runtime_id = Some("unselected-agent".into());
    let unselected = apply(preferences.clone());
    assert!(
        unselected.conversations.is_empty(),
        "the agent filter applies to pins"
    );
    assert_eq!(unselected.browser_runtime_ids.unwrap(), ["synthetic"]);
    preferences.runtime_id = None;
    let filtered = apply(preferences.clone());
    assert!(
        filtered
            .conversation_groups
            .iter()
            .any(|group| group.key == ConversationGroupKey::Pinned),
        "the project filter leaves pins visible"
    );
    preferences.runtime_id = Some("synthetic".into());
    assert_eq!(apply(preferences).conversation_groups[0].key, attention);

    let at = row.conversation.updated_at_unix_ms.unwrap();
    assert!(
        organize(
            reference(&row.conversation, Some(at - 1)),
            ConversationOrganizationChange::MarkRead
        )
        .is_ok()
    );
    let Response::OrganizeConversations(displayed) = organize(
        reference(&row.conversation, Some(at)),
        ConversationOrganizationChange::NoteDisplayed { viewing_ms: 0 },
    )
    .unwrap() else {
        panic!("organization response")
    };
    assert!(
        displayed
            .listing
            .into_snapshot()
            .unwrap()
            .conversation_groups
            .iter()
            .any(|group| group.key == attention),
        "merely displaying a failed result does not settle the failure"
    );
    let Response::OrganizeConversations(marked) = organize(
        reference(&row.conversation, Some(at)),
        ConversationOrganizationChange::MarkRead,
    )
    .unwrap() else {
        panic!("organization response")
    };
    assert!(
        marked
            .listing
            .into_snapshot()
            .unwrap()
            .conversation_groups
            .iter()
            .all(|group| group.key != attention)
    );

    let unread_after = |activity, change| {
        organize(reference(&row.conversation, activity), change).unwrap();
        // The folded project hides the row, so ask for the conversation itself.
        let Response::FindConversation(Some(found)) = app
            .execute(
                ClientViewId("view".into()),
                Command::FindConversation {
                    conversation_id: id.clone(),
                },
            )
            .unwrap()
        else {
            panic!("conversation response")
        };
        found.unread
    };
    let displayed = |viewing_ms| ConversationOrganizationChange::NoteDisplayed { viewing_ms };
    assert!(
        unread_after(Some(at - 1), ConversationOrganizationChange::MarkUnread),
        "a newer reply cannot stop the user from marking unread"
    );
    assert!(
        unread_after(Some(at), displayed(60_000)),
        "the visit it was marked from does not turn it read"
    );
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert!(
        !unread_after(Some(at), displayed(0)),
        "opening it again does"
    );

    organize(
        reference(&ordinary, None),
        ConversationOrganizationChange::Archive,
    )
    .unwrap();
    organize(
        reference(&ordinary, None),
        ConversationOrganizationChange::Unarchive,
    )
    .unwrap();
    let Response::FindConversation(Some(restored)) = app
        .execute(
            ClientViewId("view".into()),
            Command::FindConversation {
                conversation_id: ordinary.id,
            },
        )
        .unwrap()
    else {
        panic!("restored conversation response")
    };
    assert!(restored.pinned && !restored.archived);

    app.close(false).unwrap();
    let app = fixture.open();
    let Response::OpenConversation(opened) = app
        .execute(
            ClientViewId("view".into()),
            Command::OpenConversation {
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
            },
        )
        .unwrap()
    else {
        panic!("the failed conversation should reopen")
    };
    assert!(opened.snapshot.is_some());
    let reopened = Fixture::read(&app, "view");
    assert!(
        reopened
            .conversation_groups
            .iter()
            .all(|group| group.key != attention),
        "a persisted failure dismissal stays settled after restart"
    );
    let Response::FindConversation(Some(found)) = app
        .execute(
            ClientViewId("view".into()),
            Command::FindConversation {
                conversation_id: id.clone(),
            },
        )
        .unwrap()
    else {
        panic!("the failed conversation should still be found")
    };
    assert!(
        !found.failed,
        "the row exposed to local client projection uses the same settled state"
    );

    app.close(false).unwrap();
}

#[test]
fn an_open_read_conversation_keeps_its_status_group_until_the_user_switches_away() {
    let fixture = cold_fixture(1);
    let config_path = fixture.0.join("generic-config.json");
    let mut config: crate::repository::PersistedConfig =
        serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    config.conversation_browser_preferences.grouping = ConversationBrowserGrouping::Status;
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let native = "00000000-0000-4000-8000-000000000000";
    let other_native = "00000000-0000-4000-8000-000001000000";
    let id = format!("synthetic:{native}");
    let other = format!("synthetic:{other_native}");
    let (repository, _) = crate::repository::Repository::open(&fixture.0).unwrap();
    repository
        .store_conversation_organization(&crate::config::ConversationOrganization {
            read_baseline_unix_ms: 0,
            attention_baseline_unix_ms: Some(0),
            conversations: vec![ConversationMarks {
                conversation_id: id.clone(),
                marked_unread: true,
                ..Default::default()
            }],
            ..Default::default()
        })
        .unwrap();
    drop(repository);

    let app = fixture.open();
    let view = "retention";
    let open = |conversation_id: String| {
        let Response::OpenConversation(crate::SnapshotResult {
            snapshot: Some(snapshot),
            ..
        }) = app
            .execute(
                ClientViewId(view.into()),
                Command::OpenConversation {
                    runtime_id: "synthetic".into(),
                    conversation_id,
                },
            )
            .unwrap()
        else {
            panic!("conversation should open")
        };
        snapshot
    };
    let opened = open(id.clone());
    let before = Fixture::read(&app, view);
    let review = ConversationGroupKey::Status {
        status: crate::config::ConversationStatusGroup::Review,
    };
    let idle = ConversationGroupKey::Status {
        status: crate::config::ConversationStatusGroup::Idle,
    };
    assert!(
        before.conversations.iter().any(|row| {
            row.conversation.id == id && row.group.as_ref() == Some(&review) && row.unread
        }),
        "the unread row is captured in Review before the read acknowledgement"
    );

    let Response::OrganizeConversations(receipt) = app
        .execute(
            ClientViewId(view.into()),
            Command::OrganizeConversations {
                conversations: vec![crate::ConversationReference {
                    runtime_id: "synthetic".into(),
                    conversation_id: id.clone(),
                    native_read_state: None,
                    displayed_activity_unix_ms: opened.conversation.updated_at_unix_ms,
                    displayed_content_version: None,
                }],
                change: ConversationOrganizationChange::NoteDisplayed { viewing_ms: 0 },
            },
        )
        .unwrap()
    else {
        panic!("organization response")
    };
    let retained = receipt.listing.into_snapshot().unwrap();
    assert!(
        retained.conversations.iter().any(|row| {
            row.conversation.id == id && row.group.as_ref() == Some(&review) && !row.unread
        }),
        "the open row stays in Review after it becomes read"
    );
    assert!(
        retained
            .conversations
            .iter()
            .filter(|row| row.conversation.id == id)
            .all(|row| row.status == crate::ConversationActivityStatus::Read)
    );

    open(other);
    let moved = Fixture::read(&app, view);
    assert!(
        moved.conversations.iter().any(|row| {
            row.conversation.id == id && row.group.as_ref() == Some(&idle) && !row.unread
        }),
        "after switching away the same read row moves to Idle"
    );
    assert!(
        !moved
            .conversations
            .iter()
            .any(|row| { row.conversation.id == id && row.group.as_ref() == Some(&review) })
    );
    app.close(false).unwrap();
}
