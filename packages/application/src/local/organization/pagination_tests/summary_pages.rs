use super::*;

fn configure(fixture: &Fixture, edit: impl FnOnce(&mut crate::repository::PersistedConfig)) {
    let path = fixture.0.join("generic-config.json");
    let mut config = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    edit(&mut config);
    fs::write(path, serde_json::to_vec(&config).unwrap()).unwrap();
}

fn read_ids(fixture: &Fixture) -> Vec<String> {
    fs::read_to_string(fixture.0.join("reads"))
        .unwrap_or_default()
        .lines()
        .flat_map(|row| serde_json::from_str::<Vec<String>>(row).unwrap())
        .collect()
}

fn ungrouped(fixture: &Fixture) {
    configure(fixture, |config| {
        config.conversation_browser_preferences.grouping = ConversationBrowserGrouping::None;
        config.conversation_browser_total_limit = 200;
    });
}

#[test]
fn pagination_ungrouped_hydrates_one_shared_page_then_only_missing_rows() {
    let fixture = Fixture::new(false);
    ungrouped(&fixture);
    configure(&fixture, |config| {
        let mut second = config.agent_harnesses[0].clone();
        second.id = "other".into();
        second.name = "Other".into();
        second.settings.insert(
            "agentDir".into(),
            fixture.0.join("other").display().to_string(),
        );
        config.agent_harnesses.push(second);
    });
    let app = fixture.open();
    let first = Fixture::read(&app, "mobile");
    assert_eq!(first.conversation_groups[0].total, 48);
    assert_eq!(first.conversations.len(), 2);
    assert_eq!(read_ids(&fixture).len(), 2);
    let view = ClientViewId("mobile".into());
    let indexed_counts = || {
        let Response::ReadIndexedConversationDirectory(crate::IndexedDirectory::Partial {
            snapshot,
            ..
        }) = app
            .execute(view.clone(), Command::ReadIndexedConversationDirectory)
            .unwrap()
        else {
            panic!("a page is available with more native summaries off-screen");
        };
        let group = &snapshot.conversation_groups[0];
        (group.loaded, group.total, snapshot.conversations.len())
    };
    assert_eq!(
        indexed_counts(),
        (2, 48, 2),
        "a feed update must preserve pagination without publishing placeholders"
    );
    let Response::LoadMoreConversations(next) = app
        .execute(
            view.clone(),
            Command::LoadMoreConversations {
                group: ConversationGroupKey::All,
            },
        )
        .unwrap()
    else {
        panic!("next page")
    };
    assert_eq!(next.conversations.len(), 4);
    assert_eq!(indexed_counts(), (4, 48, 4));
    assert_eq!(read_ids(&fixture).len(), 4);
    assert_eq!(fixture.scan_count(), 2);
    let read_batches = || {
        fs::read_to_string(fixture.0.join("reads"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Vec<String>>(line).unwrap().len())
            .collect::<Vec<_>>()
    };
    let page_batches = read_batches();
    assert!(page_batches.iter().all(|&size| size <= 2));
    let Response::SearchConversations(found) = app
        .execute(
            view,
            Command::SearchConversations {
                text: "Group 5 row 3".into(),
            },
        )
        .unwrap()
    else {
        panic!("search")
    };
    assert_eq!(
        found.conversations.len(),
        2,
        "both sources must be searchable beyond the loaded page"
    );
    assert_eq!(read_ids(&fixture).len(), 48);
    assert_eq!(
        read_batches().len() - page_batches.len(),
        2,
        "a search across two sources should batch unread rows independently of the visible page"
    );
    app.close(false).unwrap();
}

#[test]
fn pagination_restart_reuses_only_current_files_in_the_same_history_root() {
    let fixture = Fixture::new(false);
    ungrouped(&fixture);
    let read = || {
        let app = fixture.open();
        let page = Fixture::read(&app, "mobile");
        app.close(false).unwrap();
        assert!(
            page.history_failures.is_empty(),
            "{:?}",
            page.history_failures
        );
        assert_eq!(page.conversations.len(), 2);
        page
    };
    read();
    assert_eq!(read_ids(&fixture).len(), 2);
    read();
    assert_eq!(
        read_ids(&fixture).len(),
        2,
        "unchanged files should survive a host restart"
    );
    fs::write(fixture.0.join("changed"), "").unwrap();
    let changed = read();
    assert_eq!(read_ids(&fixture)[2..], ["0-0"]);
    assert!(
        changed
            .conversations
            .iter()
            .any(|item| item.conversation.title.display() == "renamed")
    );
    configure(&fixture, |config| {
        config.agent_harnesses[0].settings.insert(
            "agentDir".into(),
            fixture.0.join("another-account").display().to_string(),
        );
    });
    read();
    assert_eq!(
        read_ids(&fixture).len(),
        5,
        "matching IDs and revisions cannot cross account roots"
    );
}

#[test]
fn pagination_damaged_index_does_not_hide_native_history() {
    let fixture = Fixture::new(false);
    ungrouped(&fixture);
    let app = fixture.open();
    Fixture::read(&app, "mobile");
    app.close(false).unwrap();
    for path in fs::read_dir(fixture.0.join("summary-index-v2")).unwrap() {
        fs::write(path.unwrap().path(), "invalid index").unwrap();
    }
    let app = fixture.open();
    let page = Fixture::read(&app, "mobile");
    assert_eq!(page.conversations.len(), 2);
    assert!(page.history_failures.is_empty());
    assert_eq!(read_ids(&fixture).len(), 4);
    app.close(false).unwrap();
    let app = fixture.open();
    assert_eq!(Fixture::read(&app, "mobile").conversations.len(), 2);
    assert_eq!(
        read_ids(&fixture).len(),
        4,
        "a rebuilt index must work again"
    );
    app.close(false).unwrap();
}

#[test]
fn pagination_claude_pages_use_the_scanned_directory_and_refresh_detects_ambiguity() {
    let fixture = cold_fixture(4);
    let app = fixture.open();
    let first = Fixture::read(&app, "mobile");
    assert!(first.history_failures.is_empty());
    let duplicate = fixture.0.join("state/projects/duplicate");
    fs::create_dir(&duplicate).unwrap();
    fs::write(
        duplicate.join("00000000-0000-4000-8000-000000000000.jsonl"),
        "{}\n",
    )
    .unwrap();
    let next = Fixture::more(&app, "mobile", 4);
    assert_eq!(next.conversation_groups[4].loaded, 2);
    assert!(
        next.history_failures.is_empty(),
        "an unrelated file cannot break a known page"
    );
    let refreshed = Fixture::read(&app, "mobile");
    assert!(
        refreshed
            .history_failures
            .iter()
            .any(|failure| failure.runtime_id == "synthetic"
                && failure.stage == crate::HistoryReadStage::Index),
        "a fresh directory must still reject duplicate IDs"
    );
    app.close(false).unwrap();
}

#[test]
fn pagination_claude_append_after_restart_updates_the_title_without_caching_message_bodies() {
    use std::io::Write;
    let fixture = cold_fixture(1);
    let app = fixture.open();
    let first = Fixture::read(&app, "mobile");
    let native = first
        .conversations
        .iter()
        .find(|row| row.group.as_ref() == Some(&Fixture::key(0)))
        .unwrap()
        .native_id
        .clone();
    app.close(false).unwrap();
    let path = fixture
        .0
        .join(format!("state/projects/group-0/{native}.jsonl"));
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    for record in [
        serde_json::json!({"type":"assistant", "uuid":"answer", "parentUuid":"u-0-0","message":{"role":"assistant","content":"private-history-body"}}),
        serde_json::json!({"type":"custom-title","customTitle":"new name"}),
    ] {
        writeln!(&mut file, "{record}").unwrap();
    }
    drop(file);
    let app = fixture.open();
    let after = Fixture::read(&app, "mobile");
    assert!(after.history_failures.is_empty());
    assert!(
        after
            .conversations
            .iter()
            .any(|row| row.native_id == native
                && row.conversation.title.display_text() == "new name")
    );
    app.close(false).unwrap();
    let index = fs::read_dir(fixture.0.join("summary-index-v2"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let bytes = fs::read(index).unwrap();
    assert!(
        !bytes
            .windows(b"private-history-body".len())
            .any(|window| window == b"private-history-body")
    );
}

#[test]
fn failing_summary_is_tried_once_per_refresh_and_does_not_discard_cache_hits() {
    let fixture = Fixture::new(false);
    let app = fixture.open();
    let original = Fixture::read(&app, "mobile");
    assert_eq!(original.conversations.len(), 4);
    app.close(false).unwrap();

    fs::write(fixture.0.join("changed"), "").unwrap();
    let failure = fixture.0.join("reject-changed");
    fs::write(&failure, "").unwrap();
    let attempts = || read_ids(&fixture).iter().filter(|id| *id == "0-0").count();
    let before = attempts();
    let app = fixture.open();
    let failed = Fixture::read(&app, "mobile");
    assert_eq!(
        attempts(),
        before + 1,
        "merging the directory must not repeat a failed source read"
    );
    assert_eq!(
        failed.history_failures.len(),
        1,
        "{:?}",
        failed.history_failures
    );
    let unavailable = failed.history_failures[0].conversation_id.as_ref().unwrap();
    assert!(unavailable.ends_with(":0-0"));
    for prior in original.conversations {
        let present = failed
            .conversations
            .iter()
            .any(|row| row.conversation.id == prior.conversation.id);
        assert_eq!(
            present,
            &prior.conversation.id != unavailable,
            "a failed refresh must retain current rows but never serve the stale revision"
        );
    }
    fs::remove_file(failure).unwrap();
    let recovered = Fixture::read(&app, "mobile");
    assert_eq!(
        attempts(),
        before + 2,
        "a new refresh must retry the failed revision"
    );
    assert!(recovered.history_failures.is_empty());
    assert!(
        recovered
            .conversations
            .iter()
            .any(|row| row.conversation.title.display() == "renamed")
    );
    app.close(false).unwrap();
}
