use super::*;
use crate::config::{ConversationMarks, ConversationOrganization, ProjectRecord};
use velune_application_api::{ProjectClue, ProjectLocation, ProjectSite};
use velune_test_support::TempRoot;

mod merge;

fn session(id: &str) -> ProjectSessionAddress {
    ProjectSessionAddress {
        host_id: "mac".into(),
        runtime_id: "codex".into(),
        conversation_id: id.into(),
    }
}

fn directory(path: &str) -> ProjectLocation {
    ProjectLocation::Directory {
        site: ProjectSite {
            host_id: "mac".into(),
            filesystem: "local".into(),
        },
        path: path.into(),
        canonical_path: path.into(),
    }
}

#[test]
fn a_stale_or_failed_update_cannot_replace_the_local_catalog() {
    let root = TempRoot::new("atomic-project-library");
    let home = root.dir("local");
    let mut store = ProjectStore::open(&home, "mac", || Ok(Default::default())).unwrap();
    let project = new_project("项目".into()).unwrap();
    assert!(
        store
            .update(0, |library| {
                library.projects.push(project.clone());
                Ok(())
            })
            .unwrap()
    );
    assert!(store.update(0, |_| unreachable!()).is_err());

    let failure = crate::repository::commit_failure_path(&home.join("project-library.json"));
    std::fs::create_dir(&failure).unwrap();
    assert!(
        store
            .update(1, |library| {
                library.projects.clear();
                Ok(())
            })
            .is_err()
    );
    assert_eq!(store.snapshot().projects, vec![project.clone()]);
    let reopened = ProjectStore::open(&home, "mac", || unreachable!()).unwrap();
    assert_eq!(reopened.snapshot().projects, vec![project]);
    assert_eq!(reopened.snapshot().revision, 1);
}

#[test]
fn migration_preserves_explicit_roots_and_moves_but_ignores_inferred_membership() {
    let moved = "codex:moved";
    let ambiguous = "unknown";
    let legacy = ConversationOrganization {
        projects: vec![ProjectRecord {
            primary_folder: "/src/xenix".into(),
            name: Some("Xenix".into()),
            folders: vec!["/src/xenix-mirror".into(), "/offline".into()],
        }],
        conversations: vec![
            ConversationMarks {
                conversation_id: moved.into(),
                project: Some("/src/xenix-mirror".into()),
                pinned_at_unix_ms: Some(10),
                ..Default::default()
            },
            ConversationMarks {
                conversation_id: ambiguous.into(),
                project: Some("/src/other".into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let (library, import) = migrate_explicit_projects(
        &legacy,
        |key| (key != "/offline").then(|| directory(key)),
        |id| (id == moved).then(|| session(id)),
    )
    .unwrap();
    assert_eq!(library.projects.len(), 1);
    let project = &library.projects[0];
    assert_eq!(project.name, "Xenix");
    assert_eq!(
        project.locations,
        [directory("/src/xenix"), directory("/src/xenix-mirror")]
    );
    assert_eq!(
        library.overrides,
        [ProjectSessionOverride {
            session: session(moved),
            selection: ProjectOverride::Assign {
                project_id: project.id.clone()
            },
        }]
    );
    assert_eq!(import.former_keys["/src/xenix-mirror"], project.id);
    assert_eq!(import.unresolved.len(), 2);
    assert_eq!(legacy.conversations[0].pinned_at_unix_ms, Some(10));
}

#[test]
fn deleted_checkout_retains_session_observation_when_reopened() {
    let root = TempRoot::new("persistent-project-session");
    let home = root.dir("home");
    let worktree = root.dir("worktree");
    let address = session("codex:worktree");
    let facts = ObservedProjectLocation {
        location: directory(worktree.to_str().unwrap()),
        clues: vec![ProjectClue {
            adapter: "git-origin".into(),
            key: "forge.example/org/xenix".into(),
            site: None,
        }],
        checkout_root: worktree.to_str().map(str::to_owned),
        worktree_label: Some("worktree".into()),
        branch: Some("fix/xenix".into()),
    };
    let mut observations = ProjectObservations::open(&home).unwrap();
    assert_eq!(
        observations
            .install([(address.clone(), facts.clone())])
            .unwrap(),
        std::slice::from_ref(&address),
    );
    assert!(
        observations
            .install([(address.clone(), facts.clone())])
            .unwrap()
            .is_empty()
    );
    std::fs::remove_dir(worktree).unwrap();
    assert_eq!(
        ProjectObservations::open(&home).unwrap().get(&address),
        Some(&facts),
    );
}

#[test]
fn cross_device_import_retains_explicit_identity_and_unpaired_peer_folders() {
    let root = TempRoot::new("explicit-cross-device-project-import");
    let home = root.dir("home");
    let shared = root.dir("src/shared");
    let shared = shared.to_str().unwrap();
    let legacy = ConversationOrganization {
        projects: vec![ProjectRecord {
            primary_folder: shared.into(),
            name: Some("旧名称".into()),
            folders: Vec::new(),
        }],
        ..Default::default()
    };
    let document = serde_json::json!({
        "schemaVersion": 1,
        "projects": [{
            "id": "FEED0000-0000-0000-0000-000000000000",
            "name": "共享项目",
            "folders": [{"path": shared}, {"peerID": "unpaired-peer", "path": "/src/copy"}],
        }],
    })
    .to_string();
    root.write("home/cross-device-projects.json", document.clone());
    let (mut library, mut imports) =
        migrate_explicit_projects(&legacy, |path| Some(directory(path)), |_| None).unwrap();
    import_cross_device_projects(&home, &mut library, &mut imports, |peer, path| {
        if let Some(peer) = peer {
            return Some(ProjectLocation::Directory {
                site: ProjectSite {
                    host_id: peer.into(),
                    filesystem: "local".into(),
                },
                path: path.into(),
                canonical_path: path.into(),
            });
        }
        Some(directory(path))
    })
    .unwrap();
    assert_eq!(library.projects.len(), 1);
    let project = &library.projects[0];
    assert_eq!(project.id, "feed0000-0000-0000-0000-000000000000");
    assert_eq!(project.name, "共享项目");
    assert_eq!(project.former_names, ["旧名称"]);
    let peer_copy = ProjectLocation::Directory {
        site: ProjectSite {
            host_id: "unpaired-peer".into(),
            filesystem: "local".into(),
        },
        path: "/src/copy".into(),
        canonical_path: "/src/copy".into(),
    };
    assert_eq!(project.locations, [directory(shared), peer_copy.clone()]);
    assert_eq!(imports.former_keys[shared], project.id);
    assert!(imports.unresolved.is_empty());

    root.write("opened/cross-device-projects.json", document);
    let opened = super::open_local_projects(
        &root.dir("opened"),
        &ConversationOrganization::default(),
        &[],
        &[],
    )
    .unwrap();
    let local_copy = ProjectLocation::Directory {
        site: ProjectSite {
            host_id: "local".into(),
            filesystem: "local".into(),
        },
        path: shared.into(),
        canonical_path: shared.into(),
    };
    assert_eq!(
        opened.snapshot().projects[0].locations,
        [local_copy, peer_copy],
        "旧跨设备文件里的远端路径必须迁入项目，不能因为设备暂时未配对而丢失"
    );
}

#[test]
fn an_observed_clue_from_a_foreign_catalog_does_not_provide_a_launch_location() {
    use crate::config::{RuntimeInstance, RuntimeKind};
    use velune_application_api::{
        ConfirmedProjectLocation, ProjectLaunchLocation, ProjectLibraryOperation,
        ProjectLibraryResult,
    };
    let root = TempRoot::new("foreign-project-library");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.bind_projects("cage-host").unwrap();
    core.runtime_instances.push(RuntimeInstance {
        id: "codex".into(),
        name: "Codex".into(),
        type_id: RuntimeKind::Codex166,
        enabled: true,
        gateway_id: "default".into(),
        settings: Default::default(),
    });
    let mut project = new_project("Xenix".into()).unwrap();
    project.locations.push(directory("/src/xenix"));
    project.clues.push(ProjectClue {
        adapter: "git-origin".into(),
        key: "forge.example/org/xenix".into(),
        site: None,
    });
    project.match_clues = true;
    let mut library = ProjectLibrary {
        projects: vec![project.clone()],
        ..Default::default()
    };
    let mut document = replication::ProjectDocument::import(&library, "mac".into());
    let merge = |core: &mut crate::local::CoreRuntime, document: &replication::ProjectDocument| {
        core.manage_project_library(ProjectLibraryOperation::MergeChanges {
            state: serde_json::to_string(document).unwrap(),
        })
        .unwrap();
    };
    merge(core, &document);
    let revision = core.project_library().revision;
    let request = |revision| ProjectLibraryOperation::ResolveLocation {
        project_id: project.id.clone(),
        runtime_id: "codex".into(),
        revision,
    };
    assert_eq!(
        core.manage_project_library(request(revision)).unwrap(),
        ProjectLibraryResult::LaunchLocation {
            location: ProjectLaunchLocation::MissingLocation
        },
    );
    assert!(core.manage_project_library(request(revision - 1)).is_err());

    let folder = root.dir("mirror");
    let result = core
        .manage_project_library(ProjectLibraryOperation::ConfirmLocation {
            input: velune_application_api::ProjectLocationInput::Directory {
                runtime_id: "codex".into(),
                path: folder.to_str().unwrap().into(),
            },
        })
        .unwrap();
    let ProjectLibraryResult::ConfirmedLocation {
        location: ConfirmedProjectLocation { location, .. },
    } = result
    else {
        panic!("expected a confirmed location");
    };
    library.projects[0].locations.push(location);
    document.apply(&library, "mac", 8);
    merge(core, &document);
    assert_eq!(
        core.manage_project_library(request(core.project_library().revision))
            .unwrap(),
        ProjectLibraryResult::LaunchLocation {
            location: ProjectLaunchLocation::Directory {
                path: folder.to_str().unwrap().into()
            },
        },
    );
}

#[test]
fn an_adopted_repository_suggestion_keeps_one_identity_when_the_request_is_retried() {
    use velune_application_api::{
        ConfirmedProjectLocation, ProjectLibraryEdit, ProjectLibraryOperation, ProjectLibraryResult,
    };
    let root = TempRoot::new("project-suggestion-adoption");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.bind_projects("mac").unwrap();
    let clue = ProjectClue {
        adapter: "git-origin".into(),
        key: "forge.example/team/xenix".into(),
        site: None,
    };
    let revision = core.project_library().revision;
    let adopt = |observed| ProjectLibraryOperation::Edit {
        revision,
        edit: ProjectLibraryEdit::AdoptSuggestion {
            name: "Xenix".into(),
            clue: clue.clone(),
            locations: vec![ConfirmedProjectLocation {
                location: directory("/repos/xenix"),
                clues: observed,
            }],
        },
    };
    assert!(core.manage_project_library(adopt(Vec::new())).is_err());
    let first = core
        .manage_project_library(adopt(vec![clue.clone()]))
        .unwrap();
    let repeated = core
        .manage_project_library(adopt(vec![clue.clone()]))
        .unwrap();
    assert_eq!(first, repeated);
    assert!(matches!(first, ProjectLibraryResult::Library {
        library: snapshot, selected_project_id: Some(id),
    } if snapshot.projects.len() == 1
        && snapshot.projects[0].id == id
        && snapshot.revision == revision + 1));
}

#[test]
fn a_cohub_location_requires_the_confirmed_account_and_exact_space() {
    use crate::config::{RuntimeInstance, RuntimeKind};
    use velune_agent_runtime::{
        creation::{DataRetention, Retained},
        projects::{CohubProjectAccount, ProjectListing},
    };
    use velune_application_api::{
        ProjectLaunchLocation, ProjectLibraryEdit, ProjectLibraryOperation, ProjectLibraryResult,
        ProjectLocationInput,
    };
    let root = TempRoot::new("project-cohub-account");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.bind_projects("mac").unwrap();
    let runtime = RuntimeInstance {
        id: "cohub".into(),
        name: "Cohub".into(),
        enabled: true,
        type_id: RuntimeKind::Cohub,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), "/synthetic/cohub".into()),
            ("nodeBinary".into(), "/synthetic/node".into()),
        ]),
    };
    core.runtime_instances.push(runtime.clone());
    let store = |core: &crate::local::CoreRuntime, account: &str, archived| {
        core.store_native_projects(
            core.runtime_source_key(&runtime).unwrap(),
            Retained::from_parts(
                ProjectListing {
                    cohub_account: Some(CohubProjectAccount {
                        id: account.into(),
                        space_ids: ["exact-space".into()].into(),
                    }),
                    projects: Vec::new(),
                    assignments: if archived {
                        BTreeMap::new()
                    } else {
                        [("cohub:exact-space/session".into(), "exact-space".into())].into()
                    },
                    conversations: Vec::new(),
                    default_project_id: None,
                    active_conversation_ids: Vec::new(),
                },
                DataRetention::default(),
            ),
            archived,
        )
        .unwrap();
    };
    let confirm = |space: &str| ProjectLibraryOperation::ConfirmLocation {
        input: ProjectLocationInput::CohubSpace {
            runtime_id: runtime.id.clone(),
            space_id: space.into(),
        },
    };
    store(core, "first-account", false);
    assert!(core.manage_project_library(confirm("EXACT-SPACE")).is_err());
    let ProjectLibraryResult::ConfirmedLocation { location } =
        core.manage_project_library(confirm("exact-space")).unwrap()
    else {
        panic!("expected a confirmed Space");
    };
    let operation = ProjectLibraryOperation::Edit {
        revision: core.project_library().revision,
        edit: ProjectLibraryEdit::Create {
            name: "项目".into(),
            location: Some(location),
            match_clues: false,
        },
    };
    let ProjectLibraryResult::Library {
        library: snapshot,
        selected_project_id: Some(project_id),
    } = core.manage_project_library(operation).unwrap()
    else {
        panic!("expected a new project");
    };
    let revision = snapshot.revision;
    let address = "cohub:exact-space/session";
    assert_eq!(
        core.native_project_location(&runtime.id, address)
            .unwrap()
            .account_id,
        "first-account"
    );
    assert_eq!(
        core.resolve_project_launch(&project_id, &runtime.id, revision)
            .unwrap(),
        ProjectLaunchLocation::NativeSpace {
            space_id: "exact-space".into()
        },
    );
    store(core, "second-account", true);
    assert!(core.native_project_location(&runtime.id, address).is_none());
    assert_eq!(
        core.resolve_project_launch(&project_id, &runtime.id, revision)
            .unwrap(),
        ProjectLaunchLocation::MissingLocation,
    );
}

#[test]
fn accepted_history_summary_stores_checkout_facts_before_the_directory_disappears() {
    use crate::{
        config::{RuntimeInstance, RuntimeKind},
        conversation::ConversationSummary,
    };
    let root = TempRoot::new("summary-project-observation");
    let state = root.dir("velune");
    let resources = root.dir("resources");
    let mut app = crate::Application::open(crate::Options {
        home_directory: state.clone(),
        resources_directory: resources,
    })
    .unwrap();
    let core = &mut app.runtime;
    core.bind_projects("mac").unwrap();
    let binary = root.executable("codex", velune_test_support::CODEX_MCP_SCRIPT);
    let runtime = RuntimeInstance {
        id: "codex".into(),
        name: "Codex".into(),
        type_id: RuntimeKind::Codex166,
        enabled: true,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), binary.display().to_string()),
            ("agentDir".into(), root.dir("agent").display().to_string()),
        ]),
    };
    core.runtime_instances.push(runtime.clone());
    let repo = root.dir("xenix");
    root.dir("xenix/.git/objects");
    root.write("xenix/.git/HEAD", "ref: refs/heads/topic\n");
    root.write(
        "xenix/.git/config",
        "[remote \"origin\"]\nurl = git@forge.example:org/xenix.git\n",
    );
    let summary = ConversationSummary {
        id: "codex:worktree".into(),
        runtime_id: runtime.id.clone(),
        cwd: repo.to_str().map(str::to_owned),
        title: velune_conversation::ConversationTitle::Untitled,
        updated_at_unix_ms: Some(2),
        created_at_unix_ms: Some(1),
        native_activity: None,
        content_version: None,
        can_rename: false,
        can_delete: false,
        parent_conversation_id: None,
        fork_parent_id: None,
        native_read_state: None,
        initiator: None,
    };
    let source = core.runtime_source_key(&runtime).unwrap();
    core.remember_indexed_summary(source, summary.into())
        .unwrap();
    assert!(velune_test_support::wait_until(
        std::time::Duration::from_secs(5),
        || {
            core.take_project_origin_changes();
            core.project_locations
                .borrow()
                .facts(&session("codex:worktree"), repo.to_str().unwrap())
                .is_some()
        }
    ));
    drop(app);
    std::fs::remove_dir_all(repo).unwrap();
    let reopened = ProjectObservations::open(&state).unwrap();
    let observed = reopened.get(&session("codex:worktree")).unwrap();
    assert_eq!(observed.branch.as_deref(), Some("topic"));
    assert!(
        observed
            .clues
            .iter()
            .any(|clue| { clue.site.is_none() && clue.key == "forge.example/org/xenix" })
    );
}

/// Fails when a session an agent or an automation started suggests a project: only the
/// repositories a person works in are offered for adoption.
#[test]
fn suggestions_ignore_sessions_started_by_agents_and_automations() {
    use crate::{
        config::{RuntimeInstance, RuntimeKind},
        conversation::ConversationSummary,
    };
    use velune_conversation::ConversationInitiator;
    let root = TempRoot::new("suggestion-origins");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("velune"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.bind_projects("mac").unwrap();
    let runtime = RuntimeInstance {
        id: "codex".into(),
        name: "Codex".into(),
        type_id: RuntimeKind::Codex166,
        enabled: true,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            (
                "binary".into(),
                root.executable("codex", velune_test_support::CODEX_MCP_SCRIPT)
                    .display()
                    .to_string(),
            ),
            ("agentDir".into(), root.dir("agent").display().to_string()),
        ]),
    };
    core.runtime_instances.push(runtime.clone());
    let source = core.runtime_source_key(&runtime).unwrap();
    let starters = [
        ("human", Some(ConversationInitiator::Human)),
        ("agent", Some(ConversationInitiator::Agent)),
        ("automation", Some(ConversationInitiator::Automation)),
    ];
    for (name, initiator) in starters {
        let repo = root.dir(name);
        root.dir(format!("{name}/.git/objects"));
        root.write(format!("{name}/.git/HEAD"), "ref: refs/heads/main\n");
        root.write(
            format!("{name}/.git/config"),
            format!("[remote \"origin\"]\nurl = git@forge.example:org/{name}.git\n"),
        );
        // Three sessions make a repository worth suggesting.
        for index in 0..3 {
            let summary = ConversationSummary {
                id: format!("codex:{name}-{index}"),
                runtime_id: runtime.id.clone(),
                cwd: repo.to_str().map(str::to_owned),
                title: velune_conversation::ConversationTitle::Untitled,
                updated_at_unix_ms: Some(crate::local::organization::unix_ms_now()),
                created_at_unix_ms: Some(1),
                native_activity: None,
                content_version: None,
                can_rename: false,
                can_delete: false,
                parent_conversation_id: None,
                fork_parent_id: None,
                native_read_state: None,
                initiator,
            };
            core.remember_indexed_summary(source.clone(), summary.into())
                .unwrap();
        }
    }
    assert!(velune_test_support::wait_until(
        std::time::Duration::from_secs(5),
        || {
            core.take_project_origin_changes();
            starters.iter().all(|(name, _)| {
                core.project_locations
                    .borrow()
                    .facts(
                        &session(&format!("codex:{name}-0")),
                        root.path().join(name).to_str().unwrap(),
                    )
                    .is_some()
            })
        }
    ));
    use velune_application_api::{
        ProjectLibraryEdit, ProjectLibraryOperation, ProjectLibraryResult,
    };
    let suggestions = core.loaded_project_suggestions();
    assert_eq!(suggestions.len(), 1);
    let suggestion = &suggestions[0];
    assert_eq!(suggestion.clue.key, "forge.example/org/human");
    let adopt = ProjectLibraryOperation::Edit {
        revision: core.project_library().revision,
        edit: ProjectLibraryEdit::AdoptSuggestion {
            name: suggestion.name.clone(),
            clue: suggestion.clue.clone(),
            locations: Vec::new(),
        },
    };
    let first = core.manage_project_library(adopt.clone()).unwrap();
    assert_eq!(first, core.manage_project_library(adopt).unwrap());
    let ProjectLibraryResult::Library {
        library: snapshot, ..
    } = first
    else {
        panic!("expected the adopted project");
    };
    let project = &snapshot.projects[0];
    assert!(project.match_clues);
    let path = root.path().join("human");
    assert_eq!(project.locations, [directory(path.to_str().unwrap())]);
}

#[test]
fn a_project_can_be_created_before_any_agent_exists_and_a_stale_edit_cannot_delete_it() {
    use velune_application_api::{
        Failure, FailureClass, ProjectLibraryEdit, ProjectLibraryOperation, ProjectLibraryResult,
        ProjectLocationInput,
    };
    let root = TempRoot::new("project-environment-without-agent");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.bind_projects("mac").unwrap();
    core.runtime_instances.clear();
    let folder = root.dir("first-folder").canonicalize().unwrap();
    let path = folder.to_str().unwrap().to_owned();
    let confirm = |environment_id: &str| ProjectLibraryOperation::ConfirmLocation {
        input: ProjectLocationInput::EnvironmentDirectory {
            environment_id: environment_id.into(),
            path: path.clone(),
        },
    };
    assert!(core.manage_project_library(confirm("missing")).is_err());
    let ProjectLibraryResult::ConfirmedLocation { location } =
        core.manage_project_library(confirm("local")).unwrap()
    else {
        panic!("expected a directory on the built-in environment");
    };
    assert_eq!(location.location, directory(&path));
    let revision = core.project_library().revision;
    let ProjectLibraryResult::Library {
        library: snapshot,
        selected_project_id: Some(id),
    } = core
        .manage_project_library(ProjectLibraryOperation::Edit {
            revision,
            edit: ProjectLibraryEdit::Create {
                name: "First project".into(),
                location: Some(location),
                match_clues: false,
            },
        })
        .unwrap()
    else {
        panic!("expected the created project");
    };
    let delete = |revision| ProjectLibraryOperation::Edit {
        revision,
        edit: ProjectLibraryEdit::Delete {
            project_id: id.clone(),
        },
    };
    let stale = Failure::from(core.manage_project_library(delete(revision)).unwrap_err());
    assert_eq!(stale.class(), FailureClass::Stale);
    assert_eq!(core.project_library(), &snapshot);
    core.manage_project_library(delete(snapshot.revision))
        .unwrap();
    assert!(core.project_library().projects.is_empty());
}
