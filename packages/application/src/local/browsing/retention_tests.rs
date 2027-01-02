use super::*;
use std::os::unix::fs::PermissionsExt;

#[path = "retention_tests/workspace_effects.rs"]
mod workspace_effects;

fn known_directory(core: &CoreRuntime) -> crate::ConfigurationSnapshot {
    match core.indexed_conversation_directory() {
        crate::IndexedDirectory::Complete { snapshot }
        | crate::IndexedDirectory::Partial { snapshot, .. } => snapshot,
        crate::IndexedDirectory::Unknown { .. } => {
            panic!("expected an available indexed directory")
        }
    }
}

fn loaded_rpc_history(core: &mut CoreRuntime, root: &Path) -> LoadedHistory {
    let binary = root.join("synthetic-codex");
    fs::write(
        &binary,
        include_str!("../../../../agent-runtime/src/creation/cold_history_fixture.py"),
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let mut instance = runtime(RuntimeKind::Codex166);
    instance
        .settings
        .insert("binary".into(), binary.to_string_lossy().into_owned());
    core.runtime_instances.push(instance.clone());
    let source = core.runtime_source_key(&instance).unwrap();
    let config = history::HistoryConfig {
        kind: RuntimeKind::Codex166,
        execution: velune_agent_runtime::execution::ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: Some(root.to_owned()),
        binary,
        node_binary: PathBuf::new(),
        resources_directory: root.to_owned(),
        root: root.to_owned(),
        home: root.to_owned(),
    };
    let read = history::read_codex_with_summary(&config, "synthetic", "synthetic").unwrap();
    let snapshot = read.map(|(summary, read)| {
        let mut snapshot: ConversationSnapshot = serde_json::from_value(json!({
            "revision":1, "contextRuntimeId":"synthetic", "conversation": summary,
            "resourceId":null, "modelRecordKey":null, "runState":"idle", "messages":[],
            "transcriptTurns":[], "transcriptItems":[], "transcriptOutline":[],
            "transcriptMessageIdentities":[],
            "actions":{"canSend":true,"canCancel":false,"canSwitch":true}
        }))
        .unwrap();
        snapshot.messages = read.messages;
        snapshot.executions = read.executions;
        snapshot
    });
    LoadedHistory::from_fixture(source, HistorySnapshot::from_retained(snapshot))
}

struct SaturatedCredit {
    probe: DataRetention,
    _reservations: Vec<DataRetention>,
}
impl SaturatedCredit {
    fn from_history(history: &HistorySnapshot) -> Self {
        Self::from_retention(&history.retention)
    }

    fn from_retention(retention: &DataRetention) -> Self {
        let probe = retention.try_clone().unwrap();
        let mut reservations = Vec::new();
        for _ in 0..100_000 {
            match probe.try_clone() {
                Ok(reservation) => reservations.push(reservation),
                Err(_) => {
                    return Self {
                        probe,
                        _reservations: reservations,
                    };
                }
            }
        }
        panic!("RPC history must retain nonzero, finite data credit; an empty guard never refuses");
    }
    fn assert_still_owned(&self) {
        assert!(self.probe.try_clone().is_err());
    }
    fn assert_returned(&self) {
        assert!(self.probe.try_clone().is_ok());
    }
}

#[test]
fn loaded_history_credit_moves_through_session_and_parked_cache_until_eviction() {
    let (mut app, root) = open();
    let core = &mut app.runtime;
    let loaded = loaded_rpc_history(core, &root);
    let credit = SaturatedCredit::from_history(&loaded.snapshot);
    let snapshot = core.finish_history_read(loaded).unwrap();
    core.present_history(snapshot, None);
    credit.assert_still_owned();
    core.focus_new();
    credit.assert_still_owned();
    assert_eq!(core.parked.len(), 1);
    core.parked[0].history_cache_weight = Some((1, 2, usize::MAX));
    session::trim_history_sessions(&mut core.parked, &mut vec![false], &Default::default());
    assert!(core.parked.is_empty());
    credit.assert_returned();
    drop(credit);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn replacing_history_returns_old_credit_not_only_its_temporary_loaded_wrapper() {
    let (mut app, root) = open();
    let core = &mut app.runtime;
    let loaded = loaded_rpc_history(core, &root);
    let credit = SaturatedCredit::from_history(&loaded.snapshot);
    let snapshot = core.finish_history_read(loaded).unwrap();
    core.present_history(snapshot, None);
    credit.assert_still_owned();
    core.session.active_state = ActiveState::Empty;
    credit.assert_returned();
    drop(credit);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unused_loaded_history_returns_transient_credit_without_a_permanent_cache_permit() {
    let (mut app, root) = open();
    let loaded = loaded_rpc_history(&mut app.runtime, &root);
    let credit = SaturatedCredit::from_history(&loaded.snapshot);
    credit.assert_still_owned();
    drop(loaded);
    credit.assert_returned();
    drop(credit);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn accepted_read_receipt_updates_open_history_when_summary_credit_is_exhausted() {
    let (mut app, root) = open();
    let core = &mut app.runtime;
    let mut loaded = loaded_rpc_history(core, &root);
    let id = loaded.snapshot.conversation.id.clone();
    let before = velune_conversation::NativeReadState {
        conversation_id: id.clone(),
        revision: "before".into(),
        unread: true,
    };
    loaded.snapshot.snapshot.conversation.native_read_state = Some(before.clone());
    let credit = SaturatedCredit::from_history(&loaded.snapshot);
    let (snapshot, retention) = loaded.snapshot.into_retained().into_parts();
    let (history_charge, summary_charge) = retention.split();
    let summary = SharedSummary::retained(Retained::from_parts(
        snapshot.conversation.clone(),
        summary_charge,
    ));
    core.history_listings.borrow_mut().insert(
        "synthetic".into(),
        HistoryListing {
            pins: Default::default(),
            source: loaded.source,
            coverage: HistoryIndexCoverage::KnownEntries,
            claude_stamp: None,
            positions: None,
            entries: vec![IndexedConversation {
                id: id.clone(),
                identity: "synthetic".into(),
                hint: ConversationHint::default(),
                state: EntryState::Read(summary),
            }],
        },
    );
    core.present_history(
        HistorySnapshot {
            snapshot: Box::new(snapshot),
            retention: history_charge,
            read_state_receipt: None,
            details_pending: false,
            legacy_codex: false,
            cohub_resume: None,
            source_revision: None,
        },
        None,
    );
    let generation = core.history_index_generation.get();
    let committed = Arc::new(Retained::from_parts(
        velune_conversation::NativeReadState {
            revision: "committed".into(),
            unread: false,
            ..before.clone()
        },
        DataRetention::default(),
    ));
    core.keep_native_read_state(&committed);
    assert_eq!(
        core.session
            .projected()
            .unwrap()
            .conversation
            .native_read_state
            .as_ref(),
        Some(committed.as_ref().as_ref())
    );
    assert_ne!(core.history_index_generation.get(), generation);
    let listing = core.history_listings.borrow();
    let EntryState::Read(cached) = &listing["synthetic"].entries[0].state else {
        panic!("summary still retained with its original credit");
    };
    assert_eq!(cached.read_state(), Some(committed.as_ref().as_ref()));
    drop(listing);
    core.conversation_browser_preferences.grouping =
        crate::config::ConversationBrowserGrouping::Status;
    let listed = core.cached_list();
    let item = listed
        .conversations
        .iter()
        .find(|item| item.conversation.id == id)
        .expect("the conversation stays listed");
    assert!(!item.unread);
    assert_eq!(
        item.group,
        Some(crate::config::ConversationGroupKey::Status {
            status: crate::config::ConversationStatusGroup::Idle
        })
    );
    let charged = {
        let listing = core.history_listings.borrow();
        let EntryState::Read(summary) = &listing["synthetic"].entries[0].state else {
            unreachable!()
        };
        summary.clone()
    };
    let segment = |native: &str| crate::config::ConversationSegmentReference {
        runtime_instance_id: charged.runtime_id.clone(),
        runtime_type_id: RuntimeKind::Codex166,
        native_conversation_id: native.into(),
        cwd: None,
        cutoff: None,
        handoff: None,
        imported: None,
        excluded_message_ids: Vec::new(),
        message_origins: Default::default(),
        deleted: false,
    };
    let tail: SharedSummary = ConversationSummary {
        id: "tail".into(),
        ..charged.projected()
    }
    .into();
    core.conversation_links
        .push(crate::config::ConversationLink {
            id: "linked".into(),
            segments: vec![segment(&id), segment("tail")],
        });
    let listed = core.linked_summaries(vec![charged, tail]);
    assert_eq!(
        listed
            .iter()
            .map(|summary| summary.id.as_str())
            .collect::<Vec<_>>(),
        ["linked"]
    );
    drop(listed);
    credit.assert_still_owned();
    drop(credit);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

const READ_STATE_ID: &str = "synthetic:thread-0";

fn read_state_app() -> (crate::Application, PathBuf) {
    let (mut app, root) = open();
    let binary = root.join("read-state-codex");
    fs::write(
        &binary,
        include_str!("../../../../test-support/fixtures/codex/read_state_rpc.py"),
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let mut instance = runtime(RuntimeKind::Codex166);
    instance
        .settings
        .insert("binary".into(), binary.to_str().unwrap().into());
    instance
        .settings
        .insert("agentDir".into(), root.to_str().unwrap().into());
    app.runtime.runtime_instances = vec![instance.clone()];
    app.runtime.index_history(&instance).unwrap();
    (app, root)
}

fn indexed_summary(core: &CoreRuntime, id: &str) -> SharedSummary {
    let index = core.history_listings.borrow();
    let indexed = index["synthetic"]
        .entries
        .iter()
        .find(|entry| entry.id == id)
        .unwrap();
    let EntryState::Read(summary) = &indexed.state else {
        panic!("synthetic summary must be loaded")
    };
    summary.clone()
}

fn listed_row(list: &crate::ConfigurationSnapshot) -> &crate::ListedConversation {
    list.conversations
        .iter()
        .find(|item| item.conversation.id == READ_STATE_ID)
        .unwrap()
}

fn organize_read_state(
    core: &mut CoreRuntime,
    listed: &crate::ListedConversation,
    read: bool,
) -> Result<crate::ConfigurationSnapshot, RuntimeError> {
    let change = if read {
        crate::ConversationOrganizationChange::MarkRead
    } else {
        crate::ConversationOrganizationChange::MarkUnread
    };
    change_read_state(core, listed, change)
}

fn change_read_state(
    core: &mut CoreRuntime,
    listed: &crate::ListedConversation,
    change: crate::ConversationOrganizationChange,
) -> Result<crate::ConfigurationSnapshot, RuntimeError> {
    core.organize_conversations(
        vec![crate::ConversationReference {
            runtime_id: "synthetic".into(),
            conversation_id: READ_STATE_ID.into(),
            native_read_state: listed.conversation.native_read_state.clone(),
            displayed_activity_unix_ms: listed.conversation.updated_at_unix_ms,
            displayed_content_version: None,
        }],
        change,
    )
    .and_then(|receipt| {
        use velune_application_api::OrganizationItemStatus;
        match &receipt.items[0].status {
            OrganizationItemStatus::Rejected { failure } => Err(failure.clone().into()),
            OrganizationItemStatus::Applied { .. } => {
                Ok(receipt.listing.into_snapshot().expect("read listing"))
            }
            status => panic!("unexpected read state: {status:?}"),
        }
    })
}

#[test]
fn read_state_cache_e1_new_reads_use_the_committed_receipt_under_pressure() {
    let (mut app, root) = read_state_app();
    let core = &mut app.runtime;
    let summary = indexed_summary(core, READ_STATE_ID);
    core.conversation_browser_preferences.grouping =
        crate::config::ConversationBrowserGrouping::Status;
    core.open_conversation("synthetic", READ_STATE_ID).unwrap();
    let pressure = SaturatedCredit::from_retention(summary.source.test_retention());
    let before = core.cached_list();
    let updated = organize_read_state(core, listed_row(&before), true).unwrap();
    let cached = core.cached_list();
    let directory = known_directory(core);
    let snapshot = core
        .snapshot("synthetic", READ_STATE_ID)
        .unwrap()
        .snapshot
        .unwrap();
    let revision = |summary: &ConversationSummary| {
        summary.native_read_state.as_ref().unwrap().revision.clone()
    };
    eprintln!(
        "E1 revisions write={} list={} directory={} snapshot={}",
        revision(&listed_row(&updated).conversation),
        revision(&listed_row(&cached).conversation),
        revision(&listed_row(&directory).conversation),
        revision(&snapshot.conversation)
    );
    assert!(listed_row(&before).unread);
    assert!(!listed_row(&updated).unread);
    assert_eq!(
        (
            revision(&listed_row(&cached).conversation),
            revision(&listed_row(&directory).conversation),
            revision(&snapshot.conversation)
        ),
        ("0001".into(), "0001".into(), "0001".into())
    );
    assert_eq!(listed_row(&cached).group, listed_row(&updated).group);
    drop(pressure);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn read_state_cache_e2_followup_uses_fresh_cas_but_external_changes_conflict() {
    let (mut app, root) = read_state_app();
    let core = &mut app.runtime;
    let summary = indexed_summary(core, READ_STATE_ID);
    let _pressure = SaturatedCredit::from_retention(summary.source.test_retention());
    let before = core.cached_list();
    organize_read_state(core, listed_row(&before), true).unwrap();
    let directory = known_directory(core);
    let row = listed_row(&directory);
    let sent_revision = &row
        .conversation
        .native_read_state
        .as_ref()
        .unwrap()
        .revision;
    let updated = organize_read_state(core, row, false).unwrap_or_else(|error| {
        let failure = crate::Failure::from(error);
        panic!(
            "E2 followup expected_revision={sent_revision} result={}",
            failure.code
        );
    });
    eprintln!("E2 followup expected_revision={sent_revision} result=ok");
    assert!(listed_row(&updated).unread);
    fs::write(
        root.join("synthetic-read-state.json"),
        r#"{"thread-0":[3,false]}"#,
    )
    .unwrap();
    let directory = known_directory(core);
    let conflict = organize_read_state(core, listed_row(&directory), true).unwrap_err();
    assert_eq!(crate::Failure::from(conflict).code, "read_state_conflict");
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_unread_survives_the_visit_it_was_marked_from() {
    use crate::ConversationOrganizationChange::NoteDisplayed;
    let (mut app, _root) = read_state_app();
    let core = &mut app.runtime;
    let before = core.cached_list();
    let read = organize_read_state(core, listed_row(&before), true).unwrap();
    let unread = organize_read_state(core, listed_row(&read), false).unwrap();
    assert!(listed_row(&unread).unread);
    let same_visit = NoteDisplayed { viewing_ms: 60_000 };
    let kept = change_read_state(core, listed_row(&unread), same_visit).unwrap();
    assert!(listed_row(&kept).unread);

    std::thread::sleep(std::time::Duration::from_millis(5));
    let reopened = NoteDisplayed { viewing_ms: 0 };
    let seen = change_read_state(core, listed_row(&kept), reopened).unwrap();
    assert!(!listed_row(&seen).unread);
}

#[test]
fn read_state_cache_e1_parked_archive_view_reads_the_committed_revision() {
    let (mut app, root) = read_state_app();
    let core = &mut app.runtime;
    let id = "synthetic:thread-archive";
    let receipt = |list: &crate::ConfigurationSnapshot| {
        list.conversations
            .iter()
            .find(|row| row.conversation.id == id)
            .unwrap()
            .conversation
            .native_read_state
            .clone()
            .unwrap()
    };
    let mut other = core.client_state();
    core.enter_client_state(&mut other, true);
    let old = receipt(&core.show_archived_conversations(true).unwrap());
    assert_eq!(old.revision, "0000");
    core.leave_client_state(&mut other);

    core.show_archived_conversations(true).unwrap();
    let written = core
        .organize_conversations(
            vec![crate::ConversationReference {
                runtime_id: "synthetic".into(),
                conversation_id: id.into(),
                native_read_state: Some(old),
                displayed_activity_unix_ms: None,
                displayed_content_version: None,
            }],
            crate::ConversationOrganizationChange::MarkRead,
        )
        .unwrap()
        .listing
        .into_snapshot()
        .unwrap();
    assert_eq!(receipt(&written).revision, "0001");

    core.enter_client_state(&mut other, true);
    assert_eq!(receipt(&core.cached_list()).revision, "0001");
    core.leave_client_state(&mut other);
    drop(other);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn read_state_cache_e1_linked_tail_found_by_address_keeps_the_committed_revision() {
    let (mut app, root) = read_state_app();
    let core = &mut app.runtime;
    let tail = "synthetic:thread-outside-index";
    let snapshot = core
        .open_conversation("synthetic", tail)
        .unwrap()
        .snapshot
        .unwrap();
    let segment = |native: &str| crate::config::ConversationSegmentReference {
        runtime_instance_id: "synthetic".into(),
        runtime_type_id: RuntimeKind::Codex166,
        native_conversation_id: native.into(),
        cwd: None,
        cutoff: None,
        handoff: None,
        imported: None,
        excluded_message_ids: Default::default(),
        message_origins: Default::default(),
        deleted: false,
    };
    core.conversation_links
        .push(crate::config::ConversationLink {
            id: "linked".into(),
            segments: vec![segment(READ_STATE_ID), segment(tail)],
        });
    let read_linked = |list: crate::ConfigurationSnapshot| {
        list.conversations
            .into_iter()
            .find(|row| row.conversation.id == "linked")
            .unwrap()
    };
    assert!(
        read_linked(core.cached_list())
            .conversation
            .native_read_state
            .is_none()
    );
    let updated = core
        .organize_conversations(
            vec![crate::ConversationReference {
                runtime_id: "synthetic".into(),
                conversation_id: "linked".into(),
                native_read_state: snapshot.conversation.native_read_state,
                displayed_activity_unix_ms: None,
                displayed_content_version: None,
            }],
            crate::ConversationOrganizationChange::MarkRead,
        )
        .unwrap()
        .listing
        .into_snapshot()
        .unwrap();
    for listed in [updated, known_directory(core)] {
        let row = read_linked(listed);
        let receipt = row.conversation.native_read_state.unwrap();
        assert_eq!(receipt.conversation_id, tail);
        assert_eq!(receipt.revision, "0001");
        assert!(!row.unread);
    }
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn read_state_cache_e3_list_rows_share_the_batch_charge() {
    let (mut app, root) = read_state_app();
    let core = &mut app.runtime;
    let summary = indexed_summary(core, READ_STATE_ID);
    let base = DataRetention::test_usage([summary.source.test_retention()]);
    let before = core.last_listed.borrow().entries.len();
    core.cached_list();
    let listed = core.last_listed.borrow();
    let usage = DataRetention::test_usage(
        std::iter::once(summary.source.test_retention()).chain(
            listed
                .entries
                .values()
                .map(|source| source.summary.source.test_retention()),
        ),
    );
    eprintln!(
        "E3 list C_bytes={} C_leases={} K={} total_bytes={} total_leases={}",
        base.0,
        base.1,
        listed.entries.len(),
        usage.0,
        usage.1
    );
    assert_eq!(before, 0);
    assert_eq!(listed.entries.len(), 6);
    assert_eq!(usage, base);
    drop(listed);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn read_state_cache_e3_idle_history_replaces_previous_receipt_charge() {
    let (mut app, root) = read_state_app();
    let core = &mut app.runtime;
    core.open_conversation("synthetic", READ_STATE_ID).unwrap();
    let usage = |core: &CoreRuntime| {
        let ActiveState::History(history) = &core.session.active_state else {
            panic!("expected an idle history")
        };
        DataRetention::test_usage(
            std::iter::once(&history.retention).chain(
                history
                    .read_state_receipt
                    .as_deref()
                    .map(Retained::test_retention),
            ),
        )
    };
    let base = usage(core);
    let before = core.cached_list();
    let started = std::time::Instant::now();
    let mut listed = organize_read_state(core, listed_row(&before), true).unwrap();
    let mut timings = vec![started.elapsed().as_micros()];
    let first = usage(core);
    for n in 0..8 {
        let started = std::time::Instant::now();
        listed = organize_read_state(core, listed_row(&listed), n % 2 != 0).unwrap();
        timings.push(started.elapsed().as_micros());
        known_directory(core);
    }
    timings.sort_unstable();
    let idle = usage(core);
    core.close_active().unwrap();
    let closed = match &core.session.active_state {
        ActiveState::History(_) => usage(core),
        _ => (0, 0),
    };
    eprintln!("E3 history base={base:?} first={first:?} idle_after_9={idle:?} closed={closed:?}");
    eprintln!(
        "E4 organize_us samples={} min={} median={} max={}",
        timings.len(),
        timings[0],
        timings[4],
        timings[8]
    );
    assert_eq!(idle, first);
    assert!(closed.0 <= first.0);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn read_state_cache_e3_repeated_open_and_close_returns_history_credit() {
    let (mut app, root) = read_state_app();
    let core = &mut app.runtime;
    let mut samples = Vec::new();
    for _ in 0..3 {
        let list = core.list().unwrap();
        core.open_conversation("synthetic", READ_STATE_ID).unwrap();
        organize_read_state(core, listed_row(&list), true).unwrap();
        let ActiveState::History(snapshot) = &core.session.active_state else {
            panic!("expected loaded history")
        };
        samples.push(DataRetention::test_usage(
            std::iter::once(&snapshot.retention).chain(
                snapshot
                    .read_state_receipt
                    .as_deref()
                    .map(Retained::test_retention),
            ),
        ));
        core.close_active().unwrap();
        assert!(core.session.projected().is_none());
    }
    eprintln!("E3 open_update_close charged_history={samples:?} closed_history=(0, 0)");
    assert_eq!(samples[1], samples[2]);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn read_state_cache_e3_direct_lookup_budget_observation() {
    let (mut app, root) = read_state_app();
    let core = &mut app.runtime;
    let instance = core.runtime_instances[0].clone();
    for (cycle, ids) in [0..8, 0..8, 8..16].into_iter().enumerate() {
        let expected_entries = if cycle < 2 { 8 } else { 16 };
        for index in ids {
            core.reach(&instance, &format!("synthetic:direct-{index}"))
                .unwrap()
                .unwrap();
        }
        let reached = core.reached.borrow();
        let usage = DataRetention::test_usage(
            reached
                .values()
                .map(|entry| entry.value.summary.source.test_retention()),
        );
        eprintln!(
            "E3 reached cycle={cycle} entries={} bytes={} leases={}",
            reached.len(),
            usage.0,
            usage.1
        );
        assert_eq!(reached.len(), expected_entries);
    }
    let listed = core.cached_list();
    assert!(!listed_row(&organize_read_state(core, listed_row(&listed), true).unwrap()).unread);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}
