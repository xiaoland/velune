use super::*;
use crate::config::{ConversationBrowserGrouping, ConversationMarks};
use velune_application_api::{
    ConversationGroupKey, ObservedProjectLocation, ProjectClue, ProjectLocation,
    ProjectSessionAddress, ProjectSite,
};
use velune_test_support::{CODEX_MCP_SCRIPT, TempRoot};

fn codex(root: &TempRoot, id: &str) -> RuntimeInstance {
    let binary = root.executable("codex", CODEX_MCP_SCRIPT);
    RuntimeInstance {
        enabled: true,
        id: id.into(),
        name: id.into(),
        type_id: RuntimeKind::Codex166,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), binary.display().to_string()),
            ("agentDir".into(), root.dir(id).display().to_string()),
        ]),
    }
}

fn thread(runtime: &str, thread: &str, cwd: &str) -> organization::ListedSource {
    organization::ListedSource {
        summary: ConversationSummary {
            id: format!("{runtime}:{thread}"),
            runtime_id: runtime.into(),
            title: velune_conversation::ConversationTitle::Untitled,
            cwd: Some(cwd.into()),
            updated_at_unix_ms: Some(1),
            created_at_unix_ms: Some(1),
            native_activity: None,
            content_version: None,
            can_rename: false,
            can_delete: false,
            parent_conversation_id: None,
            fork_parent_id: None,
            native_read_state: None,
            initiator: None,
        }
        .into(),
        archived_natively: false,
        provisional: false,
    }
}

fn open(root: &TempRoot) -> crate::Application {
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    app.runtime.runtime_instances = vec![codex(root, "agent")];
    app.runtime.conversation_browser_preferences.grouping = ConversationBrowserGrouping::Project;
    app
}

fn site(filesystem: &str) -> ProjectSite {
    ProjectSite {
        host_id: "mac".into(),
        filesystem: filesystem.into(),
    }
}

fn directory(filesystem: &str, path: &str) -> ProjectLocation {
    ProjectLocation::Directory {
        site: site(filesystem),
        path: path.into(),
        canonical_path: path.into(),
    }
}

fn origin(key: &str) -> ProjectClue {
    ProjectClue {
        adapter: "git-origin".into(),
        key: key.into(),
        site: None,
    }
}

/// Records what the directory observer would have stored for one session.
fn observe(
    core: &CoreRuntime,
    thread: &str,
    filesystem: &str,
    path: &str,
    clues: Vec<ProjectClue>,
    worktree: Option<(&str, &str)>,
) {
    let address = ProjectSessionAddress {
        host_id: "mac".into(),
        runtime_id: "agent".into(),
        conversation_id: format!("agent:{thread}"),
    };
    core.project_locations.borrow_mut().install_for_test([(
        address,
        ObservedProjectLocation {
            location: directory(filesystem, path),
            clues,
            checkout_root: Some(path.into()),
            worktree_label: worktree.map(|(label, _)| label.into()),
            branch: worktree.map(|(_, branch)| branch.into()),
        },
    )]);
}

/// A user project rooted at `/src/xenix` that also claims other checkouts of the
/// same origin.
fn xenix(core: &mut CoreRuntime) -> String {
    let mut project = project_library::new_project("Xenix".into()).unwrap();
    project.locations.push(directory("local", "/src/xenix"));
    project.match_clues = true;
    project.clues.push(origin("forge.example/org/xenix"));
    let id = project.id.clone();
    core.bind_projects("mac").unwrap();
    let revision = core.project_library().revision;
    core.projects
        .update(revision, |library| {
            library.projects.push(project);
            Ok(())
        })
        .unwrap();
    id
}

/// Fails when a session's project follows the text of its working directory instead of
/// the projects the user owns: a linked checkout outside the root, a Cage checkout of the
/// same repository, and a worktree whose directory no longer exists all land in Xenix,
/// while an unrelated directory creates no project.
#[test]
fn xenix_groups_by_user_project_across_checkouts_without_creating_projects() {
    let root = TempRoot::new("project-model-xenix");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let id = xenix(core);
    let clue = || vec![origin("forge.example/org/xenix")];
    observe(core, "main", "local", "/src/xenix/pkg", clue(), None);
    observe(
        core,
        "linked",
        "local",
        "/work/xenix-fix",
        clue(),
        Some(("xenix-fix", "fix/list")),
    );
    observe(core, "cage", "cage", "/src/xenix", clue(), None);
    observe(core, "review", "local", "/tmp/review", Vec::new(), None);
    let page = core.browse_window(
        vec![
            thread("agent", "main", "/src/xenix/pkg"),
            thread("agent", "linked", "/work/xenix-fix"),
            thread("agent", "cage", "/src/xenix"),
            thread("agent", "review", "/tmp/review"),
        ],
        None,
        true,
        false,
    );
    assert_eq!(
        page.projects
            .iter()
            .map(|project| project.path.as_str())
            .collect::<Vec<_>>(),
        [id.as_str()]
    );
    let project_of = |thread: &str| {
        page.conversations
            .iter()
            .find(|row| row.conversation.id == format!("agent:{thread}"))
            .unwrap()
    };
    for thread in ["main", "linked", "cage"] {
        assert_eq!(
            project_of(thread).project.as_deref(),
            Some(id.as_str()),
            "{thread}"
        );
    }
    assert_eq!(project_of("review").project, None);
    let linked = project_of("linked");
    assert_eq!(linked.worktree_label.as_deref(), Some("xenix-fix"));
    assert_eq!(linked.worktree_branch.as_deref(), Some("fix/list"));
}

/// Fails when the same repository on two filesystems is merged by directory text:
/// the Cage checkout has the Mac checkout's path, yet only the Mac one is inside the root.
#[test]
fn the_same_path_on_mac_and_cage_is_two_sites() {
    let root = TempRoot::new("project-model-sites");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let id = xenix(core);
    observe(core, "mac", "local", "/src/xenix", Vec::new(), None);
    observe(core, "cage", "cage", "/src/xenix", Vec::new(), None);
    let page = core.browse_window(
        vec![
            thread("agent", "mac", "/src/xenix"),
            thread("agent", "cage", "/src/xenix"),
        ],
        None,
        true,
        false,
    );
    let project_of = |thread: &str| {
        page.conversations
            .iter()
            .find(|row| row.conversation.id == format!("agent:{thread}"))
            .unwrap()
            .project
            .clone()
    };
    assert_eq!(project_of("mac").as_deref(), Some(id.as_str()));
    assert_eq!(project_of("cage"), None);
    assert_eq!(
        page.groups
            .iter()
            .find(|group| group.key == ConversationGroupKey::Project { path: None })
            .map(|group| group.total),
        Some(1)
    );
}

/// Fails when a conversation moved by the user is regrouped by its directory again.
#[test]
fn a_manual_move_overrides_the_directory() {
    let root = TempRoot::new("project-model-move");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let id = xenix(core);
    observe(core, "elsewhere", "local", "/tmp/review", Vec::new(), None);
    let source = thread("agent", "elsewhere", "/tmp/review");
    let target = [(source.clone(), core.listed(&source))];
    core.move_sessions_to_project(&target, Some(&id)).unwrap();
    let page = core.browse_window(vec![source.clone()], None, true, false);
    assert_eq!(page.conversations[0].project.as_deref(), Some(id.as_str()));
    assert!(page.conversations[0].moved);
    core.move_sessions_to_project(&target, None).unwrap();
    let page = core.browse_window(vec![source], None, true, false);
    assert_eq!(page.conversations[0].project, None);
}

#[test]
fn arbitrary_cwds_do_not_create_projects_or_hide_sessions() {
    let root = TempRoot::new("project-model-cwd-eval");
    let mut app = open(&root);
    let core = &mut app.runtime;
    core.organization.conversations.push(ConversationMarks {
        conversation_id: "agent:pinned".into(),
        pinned_at_unix_ms: Some(2),
        ..Default::default()
    });
    let documents = root.dir("home/Documents");
    let review = root.dir("tmp/review");
    let pinned = root.dir("pinned");
    let sources = vec![
        thread("agent", "documents", documents.to_str().unwrap()),
        thread("agent", "review", review.to_str().unwrap()),
        thread("agent", "pinned", pinned.to_str().unwrap()),
    ];
    let page = core.browse_window(sources, None, true, false);
    assert!(
        page.projects.is_empty(),
        "cwd produced project rows: {:?}",
        page.projects
            .iter()
            .map(|project| &project.path)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        page.groups
            .iter()
            .find(|group| group.key == ConversationGroupKey::Project { path: None })
            .map(|group| group.total),
        Some(2)
    );
    assert_eq!(
        page.groups
            .iter()
            .find(|group| group.key == ConversationGroupKey::Pinned)
            .map(|group| group.total),
        Some(1)
    );
    assert!(page.conversations.iter().all(|row| row.project.is_none()));
}
