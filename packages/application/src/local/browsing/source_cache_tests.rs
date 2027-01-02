use super::*;
use crate::config::NewConversationChoice;
use crate::{HistoryGap, IndexedDirectory};
use velune_agent_runtime::projects::{
    NativeProject, NativeProjectKind, ProjectListing, ProjectRoot,
};

#[test]
fn history_diagnostic_identity_is_stable_and_does_not_expose_native_path() {
    let native_path = "/private/native/session.jsonl";
    let digest = identity_digest(native_path);
    assert_eq!(
        digest,
        "72f621c3abd0f85a9f384abd742599ce44ab7bd33b0a3b11d91c8ca00cf24aa3"
    );
    assert_eq!(digest.len(), 64);
    assert!(!digest.contains(native_path));
}

#[test]
fn history_diagnostic_session_identity_keeps_only_recognized_native_uuids() {
    let uuid = "dec68bcd-1f99-4d0e-a82d-0f04e86d4ea7";
    let pi_path = format!("/private/sessions/2026-11-16T11-26-02-240Z_{uuid}.jsonl");
    let pi = diagnostic_session_identity(RuntimeKind::Pi, &pi_path, &pi_path);
    assert_eq!(pi.logical_session_id, uuid);
    assert_eq!(pi.native_session_id, uuid);
    assert!(!pi.native_session_id.contains("/private"));

    let claude = diagnostic_session_identity(RuntimeKind::ClaudeCode, uuid, uuid);
    assert_eq!(claude.logical_session_id, uuid);
    assert_eq!(claude.native_session_id, uuid);

    let logical_from_pi_link = diagnostic_session_identity(
        RuntimeKind::Pi,
        "model_record_18e43e8e5109d8d0_4:0d7a90df-259e-4886-ab34-713bf04ba6f9",
        &pi_path,
    );
    assert_eq!(
        logical_from_pi_link.logical_session_id,
        "0d7a90df-259e-4886-ab34-713bf04ba6f9"
    );
    assert_eq!(logical_from_pi_link.native_session_id, uuid);

    let unknown_path = "/private/sessions/not-a-standard-name.jsonl";
    let unknown = diagnostic_session_identity(RuntimeKind::Pi, unknown_path, unknown_path);
    assert!(unknown.logical_session_id.starts_with("sha256:"));
    assert!(unknown.native_session_id.starts_with("sha256:"));
    assert!(!unknown.native_session_id.contains("/private"));
}

fn runtime(kind: RuntimeKind) -> RuntimeInstance {
    RuntimeInstance {
        enabled: true,
        id: "synthetic".into(),
        name: "Synthetic".into(),
        type_id: kind,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), "/synthetic/agent".into()),
            ("nodeBinary".into(), "/synthetic/node".into()),
            ("agentDir".into(), "/synthetic/state".into()),
        ]),
    }
}

fn summary(id: &str) -> ConversationSummary {
    ConversationSummary {
        id: id.into(),
        runtime_id: "synthetic".into(),
        title: velune_conversation::ConversationTitle::Untitled,
        updated_at_unix_ms: None,
        created_at_unix_ms: None,
        cwd: Some("/synthetic/project".into()),
        native_activity: None,
        content_version: None,
        can_rename: false,
        can_delete: false,
        parent_conversation_id: None,
        fork_parent_id: None,
        initiator: None,
        native_read_state: None,
    }
}

fn entries() -> Vec<IndexedConversation> {
    vec![IndexedConversation {
        id: "synthetic:thread".into(),
        identity: "unchanged-file".into(),
        hint: ConversationHint::default(),
        state: EntryState::Read(summary("synthetic:thread").into()),
    }]
}

fn projects(name: &str) -> ProjectListing {
    ProjectListing {
        cohub_account: None,
        default_project_id: None,
        active_conversation_ids: Vec::new(),
        projects: vec![NativeProject {
            id: "project".into(),
            name: name.into(),
            roots: vec![ProjectRoot {
                path: "/synthetic/project".into(),
            }],
            kind: NativeProjectKind::Codex,
        }],
        assignments: BTreeMap::from([("synthetic:thread".into(), "project".into())]),
        conversations: vec![summary("synthetic:thread")],
    }
}

fn open() -> (crate::Application, PathBuf) {
    let root =
        std::env::temp_dir().join(format!("velune-source-cache-{}", crate::new_record_key()));
    fs::create_dir(&root).unwrap();
    let app = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    (app, root)
}

#[test]
fn xurl_for_indexed_pi_uses_the_sdk_identity_even_without_a_hint() {
    let (mut app, root) = open();
    let core = &mut app.runtime;
    let runtime = runtime(RuntimeKind::Pi);
    core.runtime_instances = vec![runtime.clone()];
    let source = core.runtime_source_key(&runtime).unwrap();
    let native = "00000000-0000-4000-8000-0000000000a1";
    let stable = format!("synthetic:pi-session:{native}");
    let path_only = format!("synthetic:/private/session_{native}.jsonl");
    for id in [&stable, &path_only] {
        core.remember_indexed_summary(source.clone(), summary(id).into())
            .unwrap();
    }
    let directory = core.indexed_conversation_directory();
    let (IndexedDirectory::Complete { snapshot } | IndexedDirectory::Partial { snapshot, .. }) =
        directory
    else {
        panic!("expected the known Pi rows");
    };
    let row = |id: &str| {
        snapshot
            .conversations
            .iter()
            .find(|row| row.conversation.id == id)
            .unwrap()
    };
    assert_eq!(
        row(&path_only).agents_uri,
        None,
        "a filename alone cannot prove a Pi identity"
    );
    assert_eq!(
        row(&stable).agents_uri,
        Some(format!("agents://pi/{native}"))
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn observation_directory_distinguishes_cold_unread_and_empty_history() {
    let (mut app, root) = open();
    let core = &mut app.runtime;
    let runtime = runtime(RuntimeKind::ClaudeCode);
    core.runtime_instances = vec![runtime.clone()];
    let source = core.runtime_source_key(&runtime).unwrap();
    assert!(matches!(
        core.indexed_conversation_directory(),
        IndexedDirectory::Unknown { gaps }
            if matches!(gaps.as_slice(), [HistoryGap::ScanPending { runtime_id }] if runtime_id == &runtime.id)
    ));

    core.store_test_history_index(source.clone(), entries())
        .unwrap();
    let IndexedDirectory::Complete { snapshot: page } = core.indexed_conversation_directory()
    else {
        panic!("indexed row should be complete");
    };
    assert_eq!(page.conversations.len(), 1);
    core.conversation_browser_preferences.project =
        crate::config::ConversationBrowserProject::Path {
            path: "/unrelated/project".into(),
        };
    let filtered = core.indexed_conversation_directory();
    core.conversation_browser_preferences.project = Default::default();

    let mut unread = entries();
    unread[0].identity = "new-file".into();
    unread[0].state = EntryState::Unread;
    core.store_test_history_index(source.clone(), unread)
        .unwrap();
    assert!(matches!(
        core.indexed_conversation_directory(),
        IndexedDirectory::Unknown { gaps }
            if matches!(gaps.as_slice(), [HistoryGap::SummariesPending { runtime_id }] if runtime_id == &runtime.id)
    ));

    core.store_test_history_index(source, Vec::new()).unwrap();
    let empty = core.indexed_conversation_directory();
    core.runtime_instances.clear();
    let unconfigured = core.indexed_conversation_directory();
    drop(app);
    fs::remove_dir_all(root).unwrap();

    for directory in [empty, unconfigured, filtered] {
        assert!(
            matches!(directory, IndexedDirectory::Complete { snapshot } if snapshot.conversations.is_empty())
        );
    }
}

#[test]
fn observation_directory_fork_backfill_does_not_claim_a_scan() {
    let (mut app, root) = open();
    let core = &mut app.runtime;
    let runtime = runtime(RuntimeKind::Cohub);
    core.runtime_instances = vec![runtime.clone()];
    let source = core.runtime_source_key(&runtime).unwrap();
    let fork = summary("synthetic:fork");
    core.register_cohub_fork(source.clone(), "space", &fork)
        .unwrap();
    let IndexedDirectory::Partial { mut snapshot, gaps } = core.indexed_conversation_directory()
    else {
        panic!("a fork backfill should provide a partial directory");
    };
    assert!(
        matches!(gaps.as_slice(), [HistoryGap::ScanPending { runtime_id }] if runtime_id == &runtime.id)
    );
    let row = snapshot.conversations.remove(0);
    assert_eq!(row.conversation.id, fork.id);
    let space_key = core.cohub_space_key(&runtime, "space");
    assert_eq!(
        row.project, None,
        "a Space the user has not added is not a project"
    );
    let (_, project) = core.native_project(&space_key).unwrap();
    assert!(matches!(
        &project.kind,
        NativeProjectKind::CohubSpace { runtime: None, .. }
    ));
    let cold_complete = core.list_scan_settled();
    let observed_spaces = core.cohub_spaces(&runtime).len();
    assert!(
        core.scanned_history_ids(&runtime).is_none(),
        "a point read gives no enumeration"
    );

    core.store_test_history_index(source.clone(), entries())
        .unwrap();
    core.register_cohub_fork(source.clone(), "space", &fork)
        .unwrap();
    core.register_cohub_fork(source, "space", &fork).unwrap();
    assert_eq!(core.indexed(&runtime).len(), 2);
    assert!(
        core.list_scan_settled(),
        "backfill preserves an installed scan"
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();

    assert_eq!(
        (cold_complete, observed_spaces),
        (false, 0),
        "a newly created row cannot establish coverage or Space capabilities",
    );
}

#[test]
fn observation_directory_preserves_other_sources_when_history_is_unavailable() {
    let (mut app, root) = open();
    let core = &mut app.runtime;
    let healthy = runtime(RuntimeKind::ClaudeCode);
    let failed = RuntimeInstance {
        id: "failed".into(),
        ..healthy.clone()
    };
    core.runtime_instances = vec![healthy.clone(), failed.clone()];
    let source = core.runtime_source_key(&healthy).unwrap();

    core.store_test_history_index(source.clone(), Vec::new())
        .unwrap();
    assert!(matches!(
        core.indexed_conversation_directory(),
        IndexedDirectory::Partial { snapshot, gaps }
            if snapshot.conversations.is_empty()
                && matches!(gaps.as_slice(), [HistoryGap::ScanPending { runtime_id }] if runtime_id == &failed.id)
    ));

    let failed_source = core.runtime_source_key(&failed).unwrap();
    core.store_test_history_index(failed_source.clone(), Vec::new())
        .unwrap();
    assert!(matches!(
        core.indexed_conversation_directory(),
        IndexedDirectory::Complete { snapshot } if snapshot.conversations.is_empty()
    ));

    core.invalidate_scanned_coverage(&failed_source);
    core.observe_history_read(
        &failed,
        velune_application_api::HistoryReadStage::Index,
        Some(&RuntimeError::invalid("测试用目录读取故障")),
    );
    let IndexedDirectory::Partial { snapshot, gaps } = core.indexed_conversation_directory() else {
        panic!("the complete empty source remains available during another source's failure");
    };
    assert!(snapshot.conversations.is_empty());
    assert!(
        matches!(gaps.as_slice(), [HistoryGap::HistoryUnavailable { diagnostic }]
        if diagnostic.runtime_id == failed.id && diagnostic.failure.message.contains("测试用目录读取故障"))
    );
    assert!(core.list_scan_settled());
    assert!(core.scanned_history_ids(&failed).is_none());

    core.store_test_history_index(source, entries()).unwrap();
    let IndexedDirectory::Partial { snapshot: page, .. } = core.indexed_conversation_directory()
    else {
        panic!("a healthy row remains available during another source's failure");
    };
    assert_eq!(page.conversations.len(), 1);
    assert_eq!(page.history_failures[0].runtime_id, failed.id);

    core.invalidate_runtime_caches(&failed.id);
    assert!(
        !core.list_scan_settled(),
        "old diagnostics do not settle a new read"
    );
    assert!(
        matches!(core.indexed_conversation_directory(), IndexedDirectory::Partial { snapshot, gaps }
        if snapshot.history_failures.is_empty()
            && matches!(gaps.as_slice(), [HistoryGap::ScanPending { runtime_id }] if runtime_id == &failed.id))
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cold_history_preparation_captures_sources_without_starting_io() {
    let (mut app, root) = open();
    let core = &mut app.runtime;
    for kind in [
        RuntimeKind::Pi,
        RuntimeKind::ClaudeCode,
        RuntimeKind::DeepSeek,
        RuntimeKind::Codex166,
        RuntimeKind::Acp,
        RuntimeKind::Cohub,
    ] {
        let mut runtime = runtime(kind);
        runtime
            .set_execution(crate::RuntimeExecution {
                home: crate::RuntimeHome::Managed { remote_root: None },
                ..Default::default()
            })
            .unwrap();
        core.runtime_instances = vec![runtime.clone()];
        let request = core
            .prepare_history_read(&runtime.id, "synthetic:missing")
            .unwrap();
        assert!(request.source().is_current(core));
        assert!(!request.has_summary());
        assert!(!root.join("runtime-homes").exists());

        runtime
            .set_execution(crate::RuntimeExecution {
                transport: crate::RuntimeTransport::Ssh {
                    binary: "/synthetic/ssh".into(),
                    destination: "synthetic.invalid".into(),
                    port: Some(2222),
                },
                home: crate::RuntimeHome::Managed {
                    remote_root: Some("/synthetic/homes".into()),
                },
                remote_resources_directory: Some("/synthetic/helpers".into()),
            })
            .unwrap();
        core.runtime_instances = vec![runtime.clone()];
        assert!(!request.source().is_current(core));
        let remote = core
            .prepare_history_read(&runtime.id, "synthetic:missing")
            .unwrap();
        assert!(remote.source().is_current(core));
        assert!(!root.join("runtime-homes").exists());
    }
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn native_caches_keep_non_source_edits_and_reject_old_results_and_fallbacks() {
    let (mut app, root) = open();
    let core = &mut app.runtime;
    let old = runtime(RuntimeKind::Codex166);
    core.upsert_runtime(old.clone()).unwrap();
    let source = core.runtime_source_key(&old).unwrap();
    core.store_test_history_index(source.clone(), entries())
        .unwrap();
    core.store_native_projects(
        source.clone(),
        Retained::from_parts(projects("original"), DataRetention::default()),
        false,
    )
    .unwrap();
    let stale_archive = HistoryArchive {
        source: source.clone(),
        summaries: vec![summary("synthetic:archived").into()],
    };
    let stale_reached = CachedSource {
        source: source.clone(),
        value: organization::ListedSource {
            summary: summary("synthetic:reached").into(),
            archived_natively: true,
            provisional: false,
        },
    };
    core.archived_listing
        .borrow_mut()
        .insert(old.id.clone(), stale_archive.clone());
    core.reached
        .borrow_mut()
        .insert("synthetic:reached".into(), stale_reached.clone());
    core.gateways.push(GatewayConfig {
        id: "other".into(),
        name: "Other".into(),
        providers: Vec::new(),
        routes: Vec::new(),
    });
    let mut changed = old.clone();
    changed.name = "Renamed".into();
    changed.gateway_id = "other".into();
    changed
        .set_new_conversation_choice(NewConversationChoice::Chosen {
            choice: Default::default(),
        })
        .unwrap();
    core.upsert_runtime(changed.clone()).unwrap();
    assert_eq!(core.indexed(&changed).len(), 1);
    assert_eq!(core.native_project_names().len(), 1);
    assert!(
        core.listed_summary(&changed, "synthetic:archived")
            .is_some()
    );
    core.gateways
        .iter_mut()
        .find(|gateway| gateway.id == "other")
        .unwrap()
        .providers
        .push(crate::config::ProviderDefinition {
            id: "synthetic-provider".into(),
            name: "Synthetic".into(),
            protocol: Protocol::Responses,
            endpoint: "http://127.0.0.1:1/v1".into(),
            execution_backend: crate::config::ExecutionBackend::Http,
            request_profile: crate::config::RequestProfile::Native,
            codex_client_version: None,
            quota_source: crate::config::ProviderQuotaSource::None,
            authentication: Default::default(),
            quota_authentication: Default::default(),
            billing: Default::default(),
            models: Vec::new(),
            budget: None,
            quota_limits: Vec::new(),
            enabled: true,
        });
    core.invalidate_gateway_execution("other").unwrap();
    assert!(core.runtime_source_key(&changed).unwrap() == source);
    assert_eq!(core.native_project_names().len(), 1);
    let mut new = changed.clone();
    new.settings
        .insert("agentDir".into(), "/synthetic/other-state".into());
    core.upsert_runtime(new.clone()).unwrap();
    assert!(core.history_listings.borrow().is_empty());
    assert!(core.native_projects.borrow().is_empty());
    assert!(core.reached.borrow().is_empty());
    assert!(core.archived_listing.borrow().is_empty());
    core.archived_listing
        .borrow_mut()
        .insert(new.id.clone(), stale_archive);
    core.reached
        .borrow_mut()
        .insert("synthetic:reached".into(), stale_reached);
    assert!(core.cached_sources().is_empty());
    assert!(core.listed_summary(&new, "synthetic:archived").is_none());
    assert!(core.listed_summary(&new, "synthetic:reached").is_none());
    let fresh = core.runtime_source_key(&new).unwrap();
    core.store_test_history_index(fresh.clone(), entries())
        .unwrap();
    core.store_native_projects(
        fresh.clone(),
        Retained::from_parts(projects("fresh"), DataRetention::default()),
        false,
    )
    .unwrap();
    assert!(
        core.store_test_history_index(source.clone(), entries())
            .is_err()
    );
    assert!(
        core.store_native_projects(
            source,
            Retained::from_parts(projects("stale"), DataRetention::default()),
            true
        )
        .is_err()
    );
    core.forget_index(&old);
    assert_eq!(core.indexed(&new).len(), 1);
    assert_eq!(core.native_project_names(), ["fresh"]);
    core.agent_harnesses[0].runtime_binding =
        velune_application_api::runtime_catalog::HarnessRuntimeBinding::LegacyUnresolved {
            raw_execution: "broken".into(),
        };
    core.forget_index(&core.runtime_instances[0]);
    assert!(core.history_listings.borrow().is_empty());
    assert!(core.native_projects.borrow().is_empty());
    assert!(core.archived_listing.borrow().is_empty());
    assert!(core.reached.borrow().is_empty());
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn parked_client_listing_retains_its_source_provenance() {
    let (mut app, root) = open();
    let core = &mut app.runtime;
    let mut runtime = runtime(RuntimeKind::Codex166);
    core.upsert_runtime(runtime.clone()).unwrap();
    let mut client = core.client_state();
    core.enter_client_state(&mut client, false);
    *core.last_listed.borrow_mut() = organization::ListedProjection {
        sources: vec![core.runtime_source_key(&runtime).unwrap()],
        entries: organization::ListedEntries::new(vec![organization::ListedSource {
            summary: summary("synthetic:thread").into(),
            archived_natively: false,
            provisional: false,
        }]),
    };
    core.leave_client_state(&mut client);
    runtime.name = "Renamed".into();
    core.upsert_runtime(runtime.clone()).unwrap();
    core.enter_client_state(&mut client, false);
    assert!(core.listed_sources().contains_key("synthetic:thread"));
    core.leave_client_state(&mut client);
    runtime
        .settings
        .insert("agentDir".into(), "/synthetic/other-state".into());
    core.upsert_runtime(runtime).unwrap();
    core.enter_client_state(&mut client, false);
    assert!(core.listed_sources().is_empty());
    core.leave_client_state(&mut client);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mark_read_preserves_evidence_when_the_index_loses_a_listed_row() {
    let (mut app, root) = open();
    let core = &mut app.runtime;
    let mut runtime = runtime(RuntimeKind::ClaudeCode);
    runtime.settings.insert(
        "agentDir".into(),
        root.join("claude").to_string_lossy().into_owned(),
    );
    core.runtime_instances = vec![runtime.clone()];
    let source = core.runtime_source_key(&runtime).unwrap();
    let activity = 10;
    let id = "synthetic:thread";
    let mut entries = entries();
    entries[0].state = EntryState::Read(
        ConversationSummary {
            updated_at_unix_ms: Some(activity),
            ..summary(id)
        }
        .into(),
    );
    core.store_test_history_index(source.clone(), entries)
        .unwrap();
    let directory = core.cached_list();
    assert!(
        directory
            .conversations
            .iter()
            .any(|row| row.conversation.id == id
                && row.conversation.updated_at_unix_ms == Some(activity))
    );

    core.store_test_history_index(source, Vec::new()).unwrap();
    assert!(core.listed_sources().contains_key(id));
    assert!(core.cached_sources().is_empty());

    let mut mark_read = |id: &str| {
        core.organize_conversations(
            vec![crate::ConversationReference {
                runtime_id: runtime.id.clone(),
                conversation_id: id.into(),
                native_read_state: None,
                displayed_activity_unix_ms: Some(activity),
                displayed_content_version: None,
            }],
            crate::ConversationOrganizationChange::MarkRead,
        )
        .map_err(crate::Failure::from)
    };
    assert!(mark_read(id).is_ok());
    let unknown = mark_read("synthetic:never-listed").unwrap_err();
    assert_eq!(unknown.class(), crate::FailureClass::NotFound);
    assert_ne!(
        unknown.code,
        velune_application_api::DISPLAYED_ACTIVITY_CONFLICT
    );
    assert!(
        core.organization
            .conversations
            .iter()
            .any(|marks| marks.conversation_id == id
                && marks.seen_activity_unix_ms == Some(activity))
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn displayed_content_watermark_survives_pending_index_and_out_of_order_receipts() {
    use crate::ConversationOrganizationChange::{MarkUnread, NoteDisplayed};
    use velune_conversation::ContentVersion;
    let (mut app, root) = open();
    let core = &mut app.runtime;
    core.organization.read_baseline_unix_ms = 0;
    let runtime = runtime(RuntimeKind::ClaudeCode);
    core.runtime_instances = vec![runtime.clone()];
    let source = core.runtime_source_key(&runtime).unwrap();
    let id = "synthetic:thread";
    let version = |sequence, legacy_unix_ms| ContentVersion {
        message_id: format!("message-{sequence}"),
        segment: 0,
        sequence,
        legacy_unix_ms,
    };
    let first = version(1, Some(100));
    let second = version(2, None);
    let third = version(3, Some(90));
    let indexed = |content: &ContentVersion| {
        let mut rows = entries();
        rows[0].state = EntryState::Read(
            ConversationSummary {
                content_version: Some(content.clone()),
                updated_at_unix_ms: Some(999),
                ..summary(id)
            }
            .into(),
        );
        rows
    };
    let note = |core: &mut CoreRuntime, shown: &ContentVersion, change| {
        core.organize_conversations(
            vec![crate::ConversationReference {
                runtime_id: runtime.id.clone(),
                conversation_id: id.into(),
                native_read_state: None,
                displayed_activity_unix_ms: None,
                displayed_content_version: Some(shown.clone()),
            }],
            change,
        )
        .unwrap();
    };
    let listed_unread = |core: &CoreRuntime| {
        core.cached_list()
            .conversations
            .iter()
            .find(|row| row.conversation.id == id)
            .unwrap()
            .unread
    };
    core.store_test_history_index(source.clone(), indexed(&first))
        .unwrap();
    assert!(listed_unread(core));
    // An existing timestamp-only record is migrated on the first stable receipt.
    let mut legacy = core.organization.clone();
    legacy.conversations.push(crate::config::ConversationMarks {
        conversation_id: id.into(),
        seen_activity_unix_ms: Some(100),
        ..Default::default()
    });
    core.store_organization(legacy).unwrap();
    assert!(!listed_unread(core));
    note(core, &first, NoteDisplayed { viewing_ms: 0 });
    assert_eq!(
        core.marks(id).unwrap().seen_content_version.as_ref(),
        Some(&first)
    );

    let mut pending = entries();
    pending[0].identity = "changed-file".into();
    pending[0].state = EntryState::Unread;
    core.store_test_history_index(source.clone(), pending)
        .unwrap();
    note(core, &second, NoteDisplayed { viewing_ms: 0 });
    note(core, &first, NoteDisplayed { viewing_ms: 0 });
    assert_eq!(
        core.marks(id).unwrap().seen_content_version.as_ref(),
        Some(&second)
    );

    core.store_test_history_index(source.clone(), indexed(&first))
        .unwrap();
    assert!(
        !listed_unread(core),
        "the directory can lag behind the observed content"
    );
    core.store_test_history_index(source.clone(), indexed(&second))
        .unwrap();
    assert!(!listed_unread(core));
    core.store_test_history_index(source.clone(), indexed(&third))
        .unwrap();
    assert!(
        listed_unread(core),
        "a later journal entry with an earlier timestamp is unread"
    );
    note(core, &second, NoteDisplayed { viewing_ms: 0 });
    assert!(listed_unread(core));
    note(core, &third, NoteDisplayed { viewing_ms: 0 });
    assert!(!listed_unread(core));
    note(core, &third, MarkUnread);
    note(core, &third, NoteDisplayed { viewing_ms: 60_000 });
    assert!(listed_unread(core));
    drop(app);
    let mut reopened = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut reopened.runtime;
    assert_eq!(
        core.marks(id).unwrap().seen_content_version.as_ref(),
        Some(&third)
    );
    assert!(core.marks(id).unwrap().marked_unread);
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn reader_identity_uses_resolved_configs_and_keeps_execution_dependencies_separate() {
    let (app, root) = open();
    let core = &app.runtime;
    let mut pi = runtime(RuntimeKind::Pi);
    let source = core.runtime_source_key(&pi).unwrap();
    let execution = pi.execution_configuration();
    pi.settings.insert(
        "sdkHelper".into(),
        "/synthetic/custom-execution-helper.mjs".into(),
    );
    assert!(core.runtime_source_key(&pi).unwrap() == source);
    assert_ne!(pi.execution_configuration(), execution);
    pi.set_execution(crate::RuntimeExecution::default())
        .unwrap();
    assert!(core.runtime_source_key(&pi).unwrap() == source);
    pi.settings
        .insert("sessionDir".into(), "/synthetic/other-sessions".into());
    assert!(core.runtime_source_key(&pi).unwrap() != source);
    pi.set_execution(crate::RuntimeExecution {
        transport: crate::RuntimeTransport::Ssh {
            binary: "/usr/bin/ssh".into(),
            destination: "synthetic.invalid".into(),
            port: Some(2222),
        },
        home: crate::RuntimeHome::Managed {
            remote_root: Some("/synthetic/homes".into()),
        },
        remote_resources_directory: Some("/synthetic/helpers".into()),
    })
    .unwrap();
    let remote = core.runtime_source_key(&pi).unwrap();
    pi.settings
        .insert("agentDir".into(), "/ignored-with-managed-home".into());
    assert!(core.runtime_source_key(&pi).unwrap() == remote);
    let mut acp = runtime(RuntimeKind::Acp);
    let plain = core.runtime_source_key(&acp).unwrap();
    acp.set_acp_launch(crate::AcpLaunch {
        args: vec!["--other-source".into()],
        environment: BTreeMap::new(),
    })
    .unwrap();
    assert!(core.runtime_source_key(&acp).unwrap() != plain);
    assert!(!root.join("runtime-homes").exists());
    drop(app);
    fs::remove_dir_all(root).unwrap();
}
#[cfg(unix)]
#[path = "retention_tests.rs"]
mod retention_tests;
