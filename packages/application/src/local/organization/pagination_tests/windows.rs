use super::*;

#[test]
fn pagination_beyond_initial_budget_preserves_rows_and_client_windows_without_rescanning() {
    let fixture = Fixture::new(false);
    let app = fixture.open();
    let started = Instant::now();
    let first = Fixture::read(&app, "first");
    let scan_elapsed = started.elapsed();
    assert_eq!(
        first
            .conversation_groups
            .iter()
            .map(|g| g.loaded)
            .collect::<Vec<_>>(),
        [2, 2, 0, 0, 0, 0]
    );
    let original: BTreeSet<_> = first
        .conversations
        .iter()
        .map(|c| c.conversation.id.clone())
        .collect();
    let scans = fixture.scan_count();
    fs::write(fixture.0.join("fail"), "transient history outage").unwrap();
    let started = Instant::now();
    let next = Fixture::more(&app, "first", 4);
    let page_elapsed = started.elapsed();
    assert_eq!(
        next.conversation_groups
            .iter()
            .map(|g| g.loaded)
            .collect::<Vec<_>>(),
        [2, 2, 0, 0, 2, 0]
    );
    assert!(
        original.is_subset(
            &next
                .conversations
                .iter()
                .map(|c| c.conversation.id.clone())
                .collect()
        )
    );
    assert_eq!(
        fixture.scan_count(),
        scans,
        "paging must not scan an unrelated/native runtime again"
    );
    let last = Fixture::more(&app, "first", 5);
    assert_eq!(
        last.conversation_groups
            .iter()
            .map(|g| g.loaded)
            .collect::<Vec<_>>(),
        [2, 2, 0, 0, 2, 2]
    );
    let retry = Fixture::more(&app, "first", 4);
    assert_eq!(retry.conversation_groups[4].loaded, 4);
    fs::remove_file(fixture.0.join("fail")).unwrap();
    let other = Fixture::read(&app, "second");
    assert_eq!(other.conversation_groups[4].loaded, 0);
    let restored = Fixture::more(&app, "first", 3);
    assert_eq!(restored.conversation_groups[4].loaded, 4);
    assert_eq!(restored.conversation_groups[5].loaded, 2);
    eprintln!(
        "pagination benchmark: synthetic native scan={scan_elapsed:?}, indexed page={page_elapsed:?}, page rescans=0"
    );
    app.close(false).unwrap();
}

#[test]
fn pagination_respects_source_collapsed_state_until_explicitly_expanded() {
    let fixture = Fixture::new(true);
    let app = fixture.open();
    let initial = Fixture::read(&app, "view");
    assert!(initial.conversation_groups[4].collapsed);
    let next = Fixture::more(&app, "view", 4);
    assert_eq!(next.conversation_groups[4].loaded, 0);
    let mut preferences = next.conversation_browser_preferences;
    preferences.collapsed.retain(|key| *key != Fixture::key(4));
    let scans = fixture.scan_count();
    fs::write(fixture.0.join("fail"), "unrelated native outage").unwrap();
    app.execute(
        ClientViewId("view".into()),
        Command::SetConversationBrowserPreferences { preferences },
    )
    .unwrap();
    let expanded = Fixture::more(&app, "view", 4);
    assert_eq!(expanded.conversation_groups[4].loaded, 4);
    assert!(!expanded.conversation_groups[4].collapsed);
    assert!(expanded.conversation_groups[3].collapsed);
    assert_eq!(fixture.scan_count(), scans);
    assert_eq!(expanded.conversations.len(), 8);
    app.close(false).unwrap();
}

pub(super) fn cold_fixture(rows: usize) -> Fixture {
    let fixture = Fixture::new(false);
    let config_path = fixture.0.join("generic-config.json");
    let mut config: crate::repository::PersistedConfig =
        serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    let harness = &mut config.agent_harnesses[0];
    harness.type_id = RuntimeKind::ClaudeCode;
    let claude = fixture
        .0
        .executable("claude", "#!/bin/sh\nprintf '2.1.300\\n'\n");
    harness
        .settings
        .insert("binary".into(), claude.display().to_string());
    harness.settings.remove("nodeBinary");
    fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    for group in 0..6 {
        let folder = fixture.0.join(format!("state/projects/group-{group}"));
        fs::create_dir_all(&folder).unwrap();
        for row in 0..rows {
            let id = format!("00000000-0000-4000-8000-{group:06}{row:06}");
            let minute = 59 - group * 4 - row;
            let record = serde_json::json!({"type":"user", "uuid":format!("u-{group}-{row}"), "parentUuid":null,
                    "sessionId":id, "cwd":format!("/synthetic/project-{group}"), "timestamp":format!("2026-01-01T00:{minute:02}:00Z"),
                    "message":{"role":"user", "content":format!("Synthetic group {group} row {row}")}});
            fs::write(folder.join(format!("{id}.jsonl")), format!("{record}\n")).unwrap();
        }
    }
    fixture
}

#[test]
fn xurl_is_available_when_opening_a_claude_session_outside_the_cold_first_page() {
    let fixture = cold_fixture(4);
    let app = fixture.open();
    let view = "xurl-cold";
    let first = Fixture::read(&app, view);
    let first_row = first.conversations.first().expect("cold first page");
    assert_eq!(
        first_row.agents_uri,
        Some(format!("agents://claude/{}", first_row.native_id)),
        "the cold first page still exports a native Claude URI"
    );

    let native = "00000000-0000-4000-8000-000005000000";
    let id = format!("synthetic:{native}");
    let expected = format!("agents://claude/{native}");
    assert!(
        first
            .conversations
            .iter()
            .all(|row| row.conversation.id != id)
    );
    let Response::OpenConversation(crate::SnapshotResult {
        snapshot: Some(opened),
        ..
    }) = app
        .execute(
            ClientViewId(view.into()),
            Command::OpenConversation {
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
            },
        )
        .unwrap()
    else {
        panic!("the unlisted Claude session should open");
    };
    let later = Fixture::more(&app, view, 5);
    let listed = later
        .conversations
        .iter()
        .find(|row| row.conversation.id == id)
        .expect("the next window can list the opened session");
    assert_eq!(listed.agents_uri.as_deref(), Some(expected.as_str()));
    assert_eq!(
        serde_json::to_value(opened).unwrap()["agentsUri"],
        expected,
        "the first delivered snapshot must export the same address without a prior list row"
    );
    app.close(false).unwrap();
}

#[test]
fn pagination_cold_summaries_report_failure_and_retry_without_losing_loaded_groups() {
    let fixture = cold_fixture(4);
    let app = fixture.open();
    let initial = Fixture::read(&app, "view");
    Fixture::read(&app, "other-window");
    assert_eq!(initial.conversations.len(), 4);
    assert_eq!(initial.conversation_groups[4].loaded, 0);
    let original: BTreeSet<_> = initial
        .conversations
        .iter()
        .map(|c| c.conversation.id.clone())
        .collect();
    // Keep the directory snapshot, but make the requested files temporarily unavailable.
    let group = fixture.0.join("state/projects/group-4");
    let missing = fixture.0.join("unavailable");
    fs::rename(&group, &missing).unwrap();
    let failed = Fixture::more(&app, "view", 4);
    assert_eq!(
        failed.conversation_groups[4].total, 4,
        "a read failure must not erase the group"
    );
    assert_eq!(
        failed.conversation_groups[4].loaded, 0,
        "loaded must describe actual rows after a read failure"
    );
    let requested = Fixture::key(4);
    assert!(!failed.list_failures.is_empty());
    assert!(failed.list_failures.iter().all(|failure| {
        failure.group.as_ref() == Some(&requested) && failure.diagnostic.runtime_id == "synthetic"
    }));
    let Response::ReadIndexedConversationDirectory(other) = app
        .execute(
            ClientViewId("other-window".into()),
            Command::ReadIndexedConversationDirectory,
        )
        .unwrap()
    else {
        panic!("indexed directory response")
    };
    let other = match other {
        crate::IndexedDirectory::Complete { snapshot }
        | crate::IndexedDirectory::Partial { snapshot, .. } => snapshot,
        crate::IndexedDirectory::Unknown { .. } => panic!("directory was already installed"),
    };
    assert!(other.list_failures.is_empty());
    assert!(!other.history_failures.is_empty());
    assert!(
        original.is_subset(
            &failed
                .conversations
                .iter()
                .map(|c| c.conversation.id.clone())
                .collect()
        )
    );
    fs::rename(&missing, &group).unwrap();
    let retried = Fixture::more(&app, "view", 4);
    assert_eq!(retried.conversation_groups[4].loaded, 2);
    assert!(retried.list_failures.is_empty());
    assert!(retried.history_failures.is_empty());
    assert!(
        original.is_subset(
            &retried
                .conversations
                .iter()
                .map(|c| c.conversation.id.clone())
                .collect()
        )
    );
    assert!(
        retried
            .conversations
            .iter()
            .filter(|c| c.group.as_ref() == Some(&Fixture::key(4)))
            .all(|c| c
                .conversation
                .title
                .display_text()
                .starts_with("Synthetic group 4"))
    );
    app.close(false).unwrap();
}

#[test]
fn observation_d02_summary_failures_preserve_candidate_ids_and_recover() {
    let fixture = cold_fixture(4);
    let app = fixture.open();
    Fixture::read(&app, "search");
    // Keep the directory snapshot, but make the requested files temporarily unavailable.
    let group = fixture.0.join("state/projects/group-4");
    let missing = fixture.0.join("unavailable");
    fs::rename(&group, &missing).unwrap();
    let search = || {
        let Response::SearchConversations(value) = app
            .execute(
                ClientViewId("search".into()),
                Command::SearchConversations {
                    text: "Synthetic group 4".into(),
                },
            )
            .unwrap()
        else {
            panic!("search response")
        };
        serde_json::to_value(value).unwrap()
    };
    let failed = search();
    assert_eq!(failed["coverage"]["kind"], "partial");
    assert!(
        failed["coverage"]["failures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|failure| {
                failure["stage"] == "summary" && failure["conversationId"].is_string()
            })
    );
    fs::rename(&missing, &group).unwrap();
    let retried = search();
    assert_eq!(retried["coverage"]["kind"], "complete");
    assert_eq!(retried["conversations"].as_array().unwrap().len(), 4);
    app.close(false).unwrap();
}

#[test]
fn pagination_large_cold_group_makes_progress_with_stale_file_times() {
    let fixture = cold_fixture(30);
    let app = fixture.open();
    let initial = Fixture::read(&app, "view");
    let original: BTreeSet<_> = initial
        .conversations
        .iter()
        .map(|c| c.conversation.id.clone())
        .collect();
    let loaded = Fixture::more(&app, "view", 4);
    assert_eq!(loaded.conversation_groups[4].total, 30);
    assert!(
        original.is_subset(
            &loaded
                .conversations
                .iter()
                .map(|c| c.conversation.id.clone())
                .collect()
        )
    );
    assert!(
        loaded.conversation_groups[4].loaded > 0,
        "a completed page must make visible progress even when native dates precede file times"
    );
    app.close(false).unwrap();
}

#[test]
fn pagination_activity_order_preserves_seen_rows_and_target_progress() {
    let fixture = cold_fixture(30);
    let config_path = fixture.0.join("generic-config.json");
    let mut config: crate::repository::PersistedConfig =
        serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    config.conversation_browser_preferences.group_sort = Default::default();
    config.conversation_browser_preferences.group_order.clear();
    fs::write(config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let app = fixture.open();
    let initial = Fixture::read(&app, "view");
    let mut seen: BTreeSet<_> = initial
        .conversations
        .iter()
        .map(|item| item.conversation.id.clone())
        .collect();
    let targets: Vec<_> = initial
        .conversation_groups
        .iter()
        .map(|group| group.key.clone())
        .collect();
    for key in targets {
        let mut before = initial
            .conversation_groups
            .iter()
            .find(|group| group.key == key)
            .unwrap()
            .loaded;
        for _ in 0..20 {
            let Response::LoadMoreConversations(next) = app
                .execute(
                    ClientViewId("view".into()),
                    Command::LoadMoreConversations { group: key.clone() },
                )
                .unwrap()
            else {
                panic!("pagination response")
            };
            let current = next
                .conversation_groups
                .iter()
                .find(|group| group.key == key)
                .unwrap();
            let visible: BTreeSet<_> = next
                .conversations
                .iter()
                .map(|item| item.conversation.id.clone())
                .collect();
            eprintln!(
                "activity pagination {key:?}: before={before}, after={}, total={}, visible={}",
                current.loaded,
                current.total,
                visible.len()
            );
            assert!(
                seen.is_subset(&visible),
                "paging {key:?} lost previously seen rows: {:?}",
                seen.difference(&visible).collect::<Vec<_>>()
            );
            assert!(
                current.loaded > before || before == current.total,
                "paging {key:?} did not advance from {before}"
            );
            seen.extend(visible);
            before = current.loaded;
            if current.loaded == current.total {
                break;
            }
        }
    }
    let folder = fixture.0.join("state/projects/new-project");
    fs::create_dir(&folder).unwrap();
    let record = serde_json::json!({"type":"user", "uuid":"new-user", "parentUuid":null,
            "sessionId":"00000000-0000-4000-8000-000006000000", "cwd":"/synthetic/project-6",
            "timestamp":"2026-11-16T00:00:00Z", "message":{"role":"user", "content":"New project"}});
    fs::write(
        folder.join("00000000-0000-4000-8000-000006000000.jsonl"),
        format!("{record}\n"),
    )
    .unwrap();
    let refreshed = Fixture::read(&app, "view");
    assert!(
        refreshed
            .conversation_groups
            .iter()
            .any(|group| group.key == ConversationGroupKey::Project { path: None }),
        "a directory the user never added lands in the unassigned group"
    );
    assert!(
        refreshed
            .conversation_groups
            .iter()
            .all(|group| group.key != Fixture::key(6)),
        "and does not become a project"
    );
    app.close(false).unwrap();
}

#[test]
fn pagination_collapsing_a_group_releases_only_its_initial_capacity() {
    let fixture = Fixture::new(false);
    let app = fixture.open();
    let initial = Fixture::read(&app, "view");
    assert_eq!(
        initial
            .conversation_groups
            .iter()
            .map(|g| g.loaded)
            .collect::<Vec<_>>(),
        [2, 2, 0, 0, 0, 0]
    );
    let kept: BTreeSet<_> = initial
        .conversations
        .iter()
        .filter(|item| item.group.as_ref() == Some(&Fixture::key(1)))
        .map(|item| item.conversation.id.clone())
        .collect();
    let mut preferences = initial.conversation_browser_preferences;
    preferences.collapsed.push(Fixture::key(0));
    let scans = fixture.scan_count();
    let Response::SetConversationBrowserPreferences(folded) = app
        .execute(
            ClientViewId("view".into()),
            Command::SetConversationBrowserPreferences { preferences },
        )
        .unwrap()
    else {
        panic!("preference response")
    };
    assert_eq!(
        folded
            .conversation_groups
            .iter()
            .map(|g| g.loaded)
            .collect::<Vec<_>>(),
        [0, 2, 2, 0, 0, 0]
    );
    assert!(
        kept.is_subset(
            &folded
                .conversations
                .iter()
                .map(|item| item.conversation.id.clone())
                .collect()
        )
    );
    assert_eq!(fixture.scan_count(), scans);
    app.close(false).unwrap();
}

#[test]
fn pagination_expanding_first_source_group_does_not_take_other_groups_capacity() {
    let fixture = Fixture::new(false);
    let config_path = fixture.0.join("generic-config.json");
    let mut config: crate::repository::PersistedConfig =
        serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    config
        .conversation_browser_preferences
        .collapsed
        .push(Fixture::key(0));
    fs::write(config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    let app = fixture.open();
    let initial = Fixture::read(&app, "view");
    assert_eq!(
        initial
            .conversation_groups
            .iter()
            .map(|g| g.loaded)
            .collect::<Vec<_>>(),
        [0, 2, 2, 0, 0, 0]
    );
    let kept: BTreeSet<_> = initial
        .conversations
        .iter()
        .map(|item| item.conversation.id.clone())
        .collect();
    let mut preferences = initial.conversation_browser_preferences;
    preferences.collapsed.retain(|key| *key != Fixture::key(0));
    let scans = fixture.scan_count();
    let Response::SetConversationBrowserPreferences(expanded) = app
        .execute(
            ClientViewId("view".into()),
            Command::SetConversationBrowserPreferences { preferences },
        )
        .unwrap()
    else {
        panic!("preference response")
    };
    assert_eq!(
        expanded
            .conversation_groups
            .iter()
            .map(|g| g.loaded)
            .collect::<Vec<_>>(),
        [0, 2, 2, 0, 0, 0]
    );
    assert!(
        kept.is_subset(
            &expanded
                .conversations
                .iter()
                .map(|item| item.conversation.id.clone())
                .collect()
        )
    );
    let paged = Fixture::more(&app, "view", 0);
    assert_eq!(
        paged
            .conversation_groups
            .iter()
            .map(|g| g.loaded)
            .collect::<Vec<_>>(),
        [2, 2, 2, 0, 0, 0]
    );
    assert!(
        kept.is_subset(
            &paged
                .conversations
                .iter()
                .map(|item| item.conversation.id.clone())
                .collect()
        )
    );
    assert_eq!(fixture.scan_count(), scans);
    app.close(false).unwrap();
}

/// A cold Claude session has not been read, and its newest file may carry no cwd at all.
/// The project folder name still names the directory, so the row is in its project's
/// group before any transcript is read, not in the unassigned group until it is.
#[test]
fn a_cold_session_without_a_cwd_is_already_in_its_project_group() {
    let fixture = cold_fixture(4);
    for group in 0..6 {
        let from = fixture.0.join(format!("state/projects/group-{group}"));
        let to = fixture
            .0
            .join(format!("state/projects/-synthetic-project-{group}"));
        fs::rename(&from, &to).unwrap();
        for file in fs::read_dir(&to).unwrap() {
            let path = file.unwrap().path();
            let text = fs::read_to_string(&path).unwrap();
            fs::write(
                &path,
                text.replace(
                    "\"cwd\":\"/synthetic/project-",
                    "\"folder\":\"/synthetic/project-",
                ),
            )
            .unwrap();
        }
    }
    let app = fixture.open();
    let initial = Fixture::read(&app, "view");
    let unassigned = ConversationGroupKey::Project { path: None };
    assert!(
        initial
            .conversation_groups
            .iter()
            .all(|g| g.key != unassigned),
        "no cold row may wait in the unassigned group: {:?}",
        initial
            .conversation_groups
            .iter()
            .map(|g| (&g.key, g.total))
            .collect::<Vec<_>>()
    );
    let group = |index: usize| {
        initial
            .conversation_groups
            .iter()
            .find(|g| g.key == Fixture::key(index))
            .unwrap_or_else(|| panic!("project {index} has no group"))
    };
    assert_eq!((group(4).total, group(4).loaded), (4, 0));
    assert_eq!((group(0).total, group(0).loaded), (4, 2));
}

#[test]
fn conversation_order_moves_a_later_row_onto_another_clients_first_page() {
    use velune_application_api::{
        ConversationOrderItem, DataCursor, DataTopic, ProjectLibraryOperation,
        ProjectSessionAddress,
    };
    let fixture = Fixture::new(false);
    let app = fixture.open();
    let first = Fixture::read(&app, "mac");
    let before = Fixture::read(&app, "ipad");
    let next = Fixture::more(&app, "mac", 0);
    let rows = |list: &crate::ConfigurationSnapshot| {
        list.conversations
            .iter()
            .filter(|c| c.group == Some(Fixture::key(0)))
            .map(|c| c.conversation.id.clone())
            .collect::<Vec<_>>()
    };
    let mut ids = rows(&next);
    assert_eq!(ids.len(), 4);
    assert_eq!(rows(&before), rows(&first));
    ids.rotate_right(1);
    let set = |ordered| {
        app.execute(
            ClientViewId("mac".into()),
            Command::ManageProjectLibrary {
                operation: ProjectLibraryOperation::SetConversationOrder {
                    group: Fixture::key(0),
                    ordered,
                },
            },
        )
        .unwrap();
    };
    let runtime = &next
        .conversations
        .iter()
        .find(|c| c.group == Some(Fixture::key(0)))
        .unwrap()
        .conversation
        .runtime_id;
    let notice = |list, cursor| {
        let Response::AwaitChanges(notice) = app
            .execute(
                ClientViewId("ipad".into()),
                Command::AwaitChanges {
                    list: Some(list),
                    composer: None,
                    conversations: vec![],
                    topics: vec![DataCursor {
                        topic: DataTopic::ProjectLibrary,
                        cursor,
                    }],
                    wait_ms: 2_000,
                },
            )
            .unwrap()
        else {
            panic!("expected a list change");
        };
        notice
    };
    let previous = notice(0, 0);
    let cursor = previous.topics.first().map_or(0, |item| item.cursor);
    set(ids
        .iter()
        .map(|id| ConversationOrderItem {
            session: ProjectSessionAddress {
                host_id: crate::local::project_library::UNBOUND_HOST.into(),
                runtime_id: runtime.clone(),
                conversation_id: id.clone(),
            },
            previous_position: None,
        })
        .collect());
    let changed = notice(previous.list, cursor);
    assert_ne!(
        changed.list, previous.list,
        "a connected reader must refresh without a pull gesture"
    );
    assert!(
        changed
            .topics
            .iter()
            .any(|item| item.topic == DataTopic::ProjectLibrary && item.cursor != cursor),
        "a connected host must receive the order to relay it"
    );
    let after = Fixture::read(&app, "ipad");
    assert_eq!(rows(&after), &ids[..2]);
    assert_eq!(rows(&Fixture::more(&app, "ipad", 0)), ids);
    set(vec![]);
    assert_eq!(rows(&Fixture::read(&app, "phone")), rows(&first));
}
