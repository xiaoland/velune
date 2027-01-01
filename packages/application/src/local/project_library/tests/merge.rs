use super::*;
use velune_application_api::{
    ConfirmedProjectLocation, ProjectLibraryEdit, ProjectLibraryOperation, ProjectLibraryResult,
};

fn host_directory(host: &str, path: &str) -> ProjectLocation {
    ProjectLocation::Directory {
        site: ProjectSite {
            host_id: host.into(),
            filesystem: "local".into(),
        },
        path: path.into(),
        canonical_path: path.into(),
    }
}

fn host_project(id: &str, name: &str, host: &str) -> UserProject {
    UserProject {
        id: id.into(),
        name: name.into(),
        former_names: vec![],
        locations: vec![host_directory(host, "/src/shared")],
        match_clues: false,
        clues: vec![],
        last_used_unix_ms: None,
    }
}

fn assign(host: &str, conversation: &str, project_id: &str) -> ProjectSessionOverride {
    ProjectSessionOverride {
        session: ProjectSessionAddress {
            host_id: host.into(),
            runtime_id: "codex".into(),
            conversation_id: conversation.into(),
        },
        selection: ProjectOverride::Assign {
            project_id: project_id.into(),
        },
    }
}

fn open_node(home: &Path, host: &str) -> crate::Application {
    let mut app = crate::Application::open(crate::Options {
        home_directory: home.into(),
        resources_directory: home.into(),
    })
    .unwrap();
    app.runtime.bind_projects(host).unwrap();
    app
}

fn operation(
    app: &mut crate::Application,
    operation: ProjectLibraryOperation,
) -> ProjectLibraryResult {
    app.runtime.manage_project_library(operation).unwrap()
}

fn edit(app: &mut crate::Application, edit: ProjectLibraryEdit) -> Option<String> {
    let revision = app.runtime.project_library().revision;
    let ProjectLibraryResult::Library {
        selected_project_id,
        ..
    } = operation(app, ProjectLibraryOperation::Edit { revision, edit })
    else {
        panic!("expected library")
    };
    selected_project_id
}

fn changes(app: &mut crate::Application) -> String {
    let ProjectLibraryResult::Changes { state, .. } =
        operation(app, ProjectLibraryOperation::ReadChanges)
    else {
        panic!("expected changes")
    };
    state
}

fn merge(app: &mut crate::Application, incoming: String) -> (String, bool) {
    let ProjectLibraryResult::Changes { state, changed } = operation(
        app,
        ProjectLibraryOperation::MergeChanges { state: incoming },
    ) else {
        panic!("expected merged changes")
    };
    (state, changed)
}

fn connect(a: &mut crate::Application, b: &mut crate::Application) {
    let (combined, _) = merge(b, changes(a));
    merge(a, combined);
}

fn set_project(app: &mut crate::Application, id: &str, name: &str, folders: &[(&str, &str)]) {
    edit(
        app,
        ProjectLibraryEdit::Edit {
            project_id: id.into(),
            name: name.into(),
            match_clues: false,
            locations: folders
                .iter()
                .map(|(host, path)| ConfirmedProjectLocation {
                    location: host_directory(host, path),
                    clues: vec![],
                })
                .collect(),
        },
    );
}

fn create(app: &mut crate::Application, name: &str) -> String {
    edit(
        app,
        ProjectLibraryEdit::Create {
            name: name.into(),
            location: None,
            match_clues: false,
        },
    )
    .unwrap()
}

fn move_session(
    app: &mut crate::Application,
    session: ProjectSessionAddress,
    selection: Option<ProjectOverride>,
) {
    let revision = app.runtime.project_library().revision;
    operation(
        app,
        ProjectLibraryOperation::MoveSessions {
            revision,
            sessions: vec![session],
            selection,
        },
    );
}

#[test]
fn independent_project_libraries_converge_in_different_peer_orders_without_reapplying_changes() {
    let root = TempRoot::new("three-project-peers");
    let mut a = open_node(&root.dir("a"), "mac-a");
    let mut b = open_node(&root.dir("b"), "mac-b");
    let mut c = open_node(&root.dir("c"), "mac-c");
    let ids = [
        create(&mut a, "甲"),
        create(&mut b, "乙"),
        create(&mut c, "丙"),
    ];
    // Both independently named projects intentionally use the same folder.
    set_project(&mut a, &ids[0], "甲", &[("mac-a", "/shared")]);
    set_project(&mut b, &ids[1], "乙", &[("mac-a", "/shared")]);
    let original = [changes(&mut a), changes(&mut b), changes(&mut c)];
    connect(&mut a, &mut b);
    connect(&mut b, &mut c);
    connect(&mut a, &mut b);
    let expected = changes(&mut a);
    assert_eq!(changes(&mut b), expected);
    assert_eq!(changes(&mut c), expected);
    assert_eq!(a.runtime.project_library().projects.len(), ids.len());
    let revision = a.runtime.project_library().revision;
    assert!(!merge(&mut a, original[1].clone()).1);
    assert!(!merge(&mut a, expected.clone()).1);
    assert_eq!(a.runtime.project_library().revision, revision);

    let mut a = open_node(&root.dir("other-a"), "mac-a");
    let mut b = open_node(&root.dir("other-b"), "mac-b");
    let mut c = open_node(&root.dir("other-c"), "mac-c");
    for (app, state) in [
        (&mut a, &original[0]),
        (&mut b, &original[1]),
        (&mut c, &original[2]),
    ] {
        merge(app, state.clone());
    }
    connect(&mut c, &mut a);
    connect(&mut a, &mut b);
    connect(&mut c, &mut b);
    for app in [&mut a, &mut b, &mut c] {
        assert_eq!(changes(app), expected);
    }
}

#[test]
fn disconnected_peers_keep_independent_edits_and_never_restore_deleted_data() {
    let root = TempRoot::new("offline-project-peers");
    let mut a = open_node(&root.dir("a"), "mac-a");
    let mut b = open_node(&root.dir("b"), "mac-b");
    let shared = create(&mut a, "项目");
    let deleted = create(&mut a, "要删除的项目");
    set_project(
        &mut a,
        &shared,
        "项目",
        &[("mac-a", "/keep"), ("mac-b", "/remove")],
    );
    let assignment = assign("mac-b", "session", &shared);
    let reset = assign("mac-a", "session-reset", &shared);
    move_session(
        &mut a,
        assignment.session.clone(),
        Some(assignment.selection),
    );
    move_session(&mut a, reset.session.clone(), Some(reset.selection));
    connect(&mut a, &mut b);
    let stale = changes(&mut b);

    edit(
        &mut a,
        ProjectLibraryEdit::Delete {
            project_id: deleted.clone(),
        },
    );
    set_project(&mut a, &shared, "离线改名", &[("mac-a", "/keep")]);
    move_session(
        &mut a,
        assignment.session.clone(),
        Some(ProjectOverride::Unassigned),
    );
    move_session(&mut a, reset.session, None);
    set_project(&mut b, &deleted, "离线修改已删除项目", &[]);
    set_project(
        &mut b,
        &shared,
        "项目",
        &[("mac-a", "/keep"), ("mac-b", "/remove"), ("mac-b", "/new")],
    );
    let offline = create(&mut b, "离线新建");

    connect(&mut a, &mut b);
    for app in [&mut a, &mut b] {
        assert!(
            !merge(app, stale.clone()).1,
            "stale data must not restore anything"
        );
        let library = app.runtime.project_library();
        assert_eq!(library.projects.len(), 2);
        assert!(library.projects.iter().any(|project| project.id == offline));
        let project = library.projects.iter().find(|p| p.id == shared).unwrap();
        assert_eq!(project.name, "离线改名");
        assert_eq!(
            project.locations,
            [
                host_directory("mac-a", "/keep"),
                host_directory("mac-b", "/new")
            ]
        );
        assert_eq!(
            library.overrides,
            [ProjectSessionOverride {
                session: assignment.session.clone(),
                selection: ProjectOverride::Unassigned
            }]
        );
    }
}

#[test]
fn v1_catalogs_upgrade_before_either_device_can_become_unreachable() {
    let root = TempRoot::new("legacy-project-peers");
    let locations = [root.dir("a"), root.dir("b")];
    let project = host_project("old-project", "已有项目", "mac-b");
    let assignment = assign("mac-b", "retained", &project.id);
    for (home, host) in locations.iter().zip(["mac-a", "mac-b"]) {
        let data = serde_json::json!({
            "schemaVersion": 1, "authorityHostId": "mac-a", "deviceHostId": host,
            "library": { "revision": 8, "hasReplicas": true, "projects": [project], "overrides": [assignment] },
            "import": { "formerKeys": {}, "unresolved": [] }
        });
        std::fs::write(home.join("project-library.json"), data.to_string()).unwrap();
    }
    {
        let mut a = open_node(&locations[0], "mac-a");
        let mut b = open_node(&locations[1], "mac-b");
        create(&mut a, "配对时甲的项目");
        create(&mut b, "配对时乙的项目");
        connect(&mut a, &mut b);
    }
    // Reopen both independent stores as after unpairing; neither has a connection.
    for (home, host) in locations.iter().zip(["mac-a", "mac-b"]) {
        let mut app = open_node(home, host);
        let library = app.runtime.project_library();
        assert_eq!(library.projects.len(), 3);
        assert!(library.projects.contains(&project));
        assert!(library.overrides.contains(&assignment));
        let disk: serde_json::Value =
            serde_json::from_slice(&std::fs::read(home.join("project-library.json")).unwrap())
                .unwrap();
        assert_eq!(disk["schemaVersion"], 2);
        assert_eq!(disk["deviceHostId"], host);
        assert!(disk.get("authorityHostId").is_none());
        set_project(
            &mut app,
            &project.id,
            "解除配对后仍可改名",
            &[("mac-b", "/src/shared")],
        );
        assert!(
            app.runtime
                .project_library()
                .projects
                .iter()
                .any(|p| p.name == "解除配对后仍可改名")
        );
    }
}

#[test]
fn a_later_observed_edit_supersedes_a_fast_device_clock() {
    let initial = ProjectLibrary {
        projects: vec![host_project("shared", "初始", "mac-a")],
        ..Default::default()
    };
    let mut fast = replication::ProjectDocument::import(&initial, "base".into());
    let mut slow = fast.clone();
    let mut edit = initial;
    edit.projects[0].name = "先修改".into();
    slow.apply(&edit, "slow", 10);
    edit.projects[0].name = "并发修改".into();
    fast.apply(&edit, "fast", 90_000_000);
    slow.merge(fast.clone());
    assert_eq!(slow.view(0).projects[0].name, "并发修改");
    edit.projects[0].name = "同步后的修改".into();
    slow.apply(&edit, "slow", 11);
    fast.merge(slow.clone());
    assert_eq!(fast.view(0).projects[0].name, "同步后的修改");
    assert_eq!(fast, slow);
}

#[test]
fn concurrent_renames_are_ordered_by_time_even_after_multiple_offline_edits() {
    let initial = ProjectLibrary {
        projects: vec![host_project("shared", "初始", "mac-a")],
        ..Default::default()
    };
    let mut a = replication::ProjectDocument::import(&initial, "base".into());
    let mut b = a.clone();
    let mut edit = initial;
    for (name, time) in [("甲的第一次修改", 95), ("甲的最后修改", 100)] {
        edit.projects[0].name = name.into();
        a.apply(&edit, "mac-a", time);
    }
    edit.projects[0].name = "乙的更晚修改".into();
    b.apply(&edit, "mac-b", 200);
    let mut c = b.clone();
    edit.projects[0].name = "丙的时钟偏慢".into();
    c.apply(&edit, "mac-c", 90);

    let mut first = a.clone();
    first.merge(b.clone());
    assert_eq!(first.view(0).projects[0].name, "乙的更晚修改");
    first.merge(c.clone());

    c.merge(b);
    c.merge(a);
    assert_eq!(first, c);
    assert_eq!(
        c.view(0).projects[0].name,
        "甲的最后修改",
        "丙覆盖了它已看到的乙；尚未被丙看到的甲仍是并发候选"
    );
}

#[test]
fn browsing_an_environment_lists_folders_without_requiring_a_session() {
    let root = TempRoot::new("project-library-browse");
    let work = root.dir("workspace");
    std::fs::create_dir(work.join("folder without sessions")).unwrap();
    std::fs::write(work.join("regular file"), "fixture").unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    let browse = |environment_id: &str| ProjectLibraryOperation::BrowseFolders {
        environment_id: environment_id.into(),
        path: Some(work.to_str().unwrap().into()),
    };
    assert!(
        app.runtime
            .manage_project_library(browse("missing"))
            .is_err()
    );
    let folders = app.runtime.manage_project_library(browse("local")).unwrap();
    assert_eq!(
        folders,
        ProjectLibraryResult::Folders {
            path: work.to_str().unwrap().into(),
            parent: work.parent().and_then(Path::to_str).map(str::to_owned),
            children: vec![
                work.join("folder without sessions")
                    .to_str()
                    .unwrap()
                    .into()
            ],
        }
    );
}

mod conversation_order;
