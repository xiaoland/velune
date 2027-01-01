use super::*;

mod merge;
mod scale;

fn site(host: &str) -> ProjectSite {
    ProjectSite {
        host_id: host.into(),
        filesystem: "local".into(),
    }
}

fn session(host: &str) -> ProjectSessionAddress {
    ProjectSessionAddress {
        host_id: host.into(),
        runtime_id: "codex".into(),
        conversation_id: "session".into(),
    }
}

fn directory(host: &str, path: &str) -> ProjectLocation {
    ProjectLocation::Directory {
        site: site(host),
        path: path.into(),
        canonical_path: path.into(),
    }
}

fn project(id: &str, location: ProjectLocation) -> UserProject {
    UserProject {
        id: id.into(),
        name: id.into(),
        former_names: vec![],
        locations: vec![location],
        match_clues: false,
        clues: vec![],
        last_used_unix_ms: None,
    }
}

fn observe(location: ProjectLocation, clues: Vec<ProjectClue>) -> ObservedProjectLocation {
    ObservedProjectLocation {
        location,
        clues,
        checkout_root: None,
        worktree_label: None,
        branch: None,
    }
}

#[test]
fn directory_membership_uses_components_filesystem_and_deepest_root() {
    let library = ProjectLibrary {
        projects: vec![
            project("outer", directory("mac", "/src/repo")),
            project("inner", directory("mac", "/src/repo/inner/")),
        ],
        ..ProjectLibrary::default()
    };
    let index = ProjectMembershipIndex::new(&library).unwrap();
    let resolve = |host, path| {
        index.resolve(
            &session(host),
            Some(&observe(directory(host, path), vec![])),
        )
    };
    let inner = resolve("mac", "/src/repo/inner/sub");
    assert_eq!(inner.project_id.as_deref(), Some("inner"));
    assert_eq!(
        inner.reason,
        ProjectMembershipReason::Directory {
            site: site("mac"),
            path: "/src/repo/inner/".into()
        }
    );
    assert_eq!(
        resolve("mac", "/src/repo/other").project_id.as_deref(),
        Some("outer")
    );
    assert_eq!(
        resolve("mac", "/src/repository").reason,
        ProjectMembershipReason::NoMatch
    );
    assert_eq!(
        resolve("cage", "/src/repo/inner/sub").reason,
        ProjectMembershipReason::NoMatch
    );
    let same_host_guest = ProjectLocation::Directory {
        site: ProjectSite {
            host_id: "mac".into(),
            filesystem: "cage:guest".into(),
        },
        path: "/src/repo/inner/sub".into(),
        canonical_path: "/src/repo/inner/sub".into(),
    };
    assert_eq!(
        index
            .resolve(&session("mac"), Some(&observe(same_host_guest, vec![])))
            .reason,
        ProjectMembershipReason::NoMatch,
    );
}

#[test]
fn matching_clue_neither_grants_a_launch_location_nor_overrides_a_root() {
    let clue = ProjectClue {
        adapter: "fixture".into(),
        key: "origin".into(),
        site: None,
    };
    let mut repo = project("repo", directory("mac", "/app"));
    repo.match_clues = true;
    repo.clues.push(clue.clone());
    let mut library = ProjectLibrary {
        projects: vec![
            repo.clone(),
            project("outer", directory("cage", "/in/outer")),
        ],
        ..ProjectLibrary::default()
    };
    let resolve = |library: &ProjectLibrary, path| {
        ProjectMembershipIndex::new(library).unwrap().resolve(
            &session("cage"),
            Some(&observe(directory("cage", path), vec![clue.clone()])),
        )
    };
    assert_eq!(
        resolve(&library, "/in/worktree"),
        ProjectMembership::new(
            Some("repo"),
            ProjectMembershipReason::SameSource {
                adapter: clue.adapter.clone(),
                key: clue.key.clone(),
            }
        )
    );
    assert_eq!(
        resolve(&library, "/in/outer/sub").project_id.as_deref(),
        Some("outer")
    );
    assert_eq!(
        project_launch_location(&repo, &site("cage"), "codex", None),
        ProjectLaunchLocation::MissingLocation
    );

    library.projects[1].match_clues = true;
    library.projects[1].clues.push(clue.clone());
    assert_eq!(
        resolve(&library, "/in/worktree").reason,
        ProjectMembershipReason::Ambiguous
    );
}

#[test]
fn xenix_merges_confirmed_roots_and_linked_checkouts_without_using_the_name() {
    let origin = |repository: &str| ProjectClue {
        adapter: "git-origin".into(),
        key: format!("forge.example/team/{repository}"),
        site: None,
    };
    let mut xenix = project("project-xenix", directory("mac", "/dev/xenix"));
    xenix.name = "Xenix".into();
    xenix.locations.extend([
        directory("cage", "/dev/xenix"),
        directory("mac", "/archive/xenix"),
    ]);
    xenix.match_clues = true;
    xenix.clues.push(origin("xenix"));
    let library = ProjectLibrary {
        projects: vec![xenix],
        ..ProjectLibrary::default()
    };
    let index = ProjectMembershipIndex::new(&library).unwrap();
    assert_eq!(library.projects_by_recency().len(), 1);
    let resolve = |host, path, clues| {
        index.resolve(&session(host), Some(&observe(directory(host, path), clues)))
    };
    for (host, path) in [
        ("mac", "/dev/xenix/client"),
        ("cage", "/dev/xenix"),
        ("mac", "/archive/xenix/tools"),
    ] {
        let member = resolve(host, path, Vec::new());
        assert_eq!(member.project_id.as_deref(), Some("project-xenix"));
        assert!(matches!(
            member.reason,
            ProjectMembershipReason::Directory { .. }
        ));
    }
    let removed_checkout = resolve("cage", "/removed/xenix", vec![origin("xenix")]);
    assert_eq!(
        removed_checkout.project_id.as_deref(),
        Some("project-xenix")
    );
    assert!(matches!(
        removed_checkout.reason,
        ProjectMembershipReason::SameSource { .. }
    ));
    for (host, path, clues) in [
        ("unrelated-host", "/dev/xenix", Vec::new()),
        ("cage", "/tmp/xenix", vec![origin("archived-xenix")]),
        ("mac", "/Documents/Velune/Temporary/thread", Vec::new()),
    ] {
        assert_eq!(
            resolve(host, path, clues).reason,
            ProjectMembershipReason::NoMatch
        );
    }
}

#[test]
fn explicit_unassignment_survives_restart_and_is_specific_to_the_source() {
    let mac_session = session("mac");
    let observation = observe(directory("mac", "/repo"), vec![]);
    let mut library = ProjectLibrary {
        projects: vec![project("repo", directory("mac", "/repo"))],
        overrides: vec![ProjectSessionOverride {
            session: mac_session.clone(),
            selection: ProjectOverride::Unassigned,
        }],
        ..ProjectLibrary::default()
    };
    let restored: ProjectLibrary =
        serde_json::from_slice(&serde_json::to_vec(&library).unwrap()).unwrap();
    let index = ProjectMembershipIndex::new(&restored).unwrap();
    assert_eq!(
        index.resolve(&mac_session, Some(&observation)).reason,
        ProjectMembershipReason::UnassignedByUser
    );
    assert_eq!(
        index.resolve(&session("other"), None).reason,
        ProjectMembershipReason::UnknownLocation
    );
    library.overrides.clear();
    assert_eq!(
        ProjectMembershipIndex::new(&library)
            .unwrap()
            .resolve(&mac_session, Some(&observation))
            .project_id
            .as_deref(),
        Some("repo")
    );
}

#[test]
fn native_location_matches_exact_account_and_stays_scoped_to_its_source() {
    let space = NativeProjectLocation {
        host_id: "mac".into(),
        runtime_id: "cohub".into(),
        account_id: "account-1".into(),
        space_id: "team".into(),
    };
    let mut cohub_project = project(
        "team",
        ProjectLocation::Native {
            space: space.clone(),
        },
    );
    cohub_project
        .locations
        .push(directory("cage", "/cage/team"));
    let library = ProjectLibrary {
        projects: vec![cohub_project],
        ..ProjectLibrary::default()
    };
    assert_eq!(library.projects[0].locations.len(), 2);
    let index = ProjectMembershipIndex::new(&library).unwrap();
    let other = NativeProjectLocation {
        account_id: "account-2".into(),
        ..space.clone()
    };
    let resolve = |space| {
        let address = ProjectSessionAddress {
            runtime_id: "cohub".into(),
            ..session("mac")
        };
        index.resolve(
            &address,
            Some(&observe(ProjectLocation::Native { space }, vec![])),
        )
    };
    assert_eq!(resolve(other).reason, ProjectMembershipReason::NoMatch);
    assert_eq!(resolve(space).project_id.as_deref(), Some("team"));
}

#[test]
fn a_library_retains_foreign_locations_without_matching_them_to_local_sessions() {
    let mut shared = project("shared", directory("mac", "/src/shared"));
    shared.locations.push(directory("peer", "/src/shared"));
    let library = ProjectLibrary {
        projects: vec![shared],
        ..ProjectLibrary::default()
    };
    assert_eq!(
        library.projects[0].locations,
        vec![
            directory("mac", "/src/shared"),
            directory("peer", "/src/shared")
        ],
        "项目必须保留远端文件夹事实，设备离线时项目编辑器才能继续展示"
    );
    let index = ProjectMembershipIndex::new(&library).unwrap();
    let observation = observe(directory("peer", "/src/shared"), vec![]);
    assert_eq!(
        index
            .resolve(&session("mac"), Some(&observation))
            .project_id,
        None,
        "远端位置留在展示切片里也不能把本机同名路径归入项目"
    );
}

#[test]
fn repository_suggestions_count_distinct_recent_top_level_sessions_with_git_evidence() {
    let clue = ProjectClue {
        adapter: "git-origin".into(),
        key: "forge.example/org/xenix".into(),
        site: None,
    };
    let mut local = observe(directory("mac", "/src/xenix/inner"), vec![clue.clone()]);
    local.checkout_root = Some("/src/xenix".into());
    let mut cage = observe(directory("cage", "/other/hotfix"), vec![clue.clone()]);
    cage.checkout_root = Some("/other/hotfix".into());
    let scratch = observe(directory("mac", "/tmp/xenix"), Vec::new());
    let now = 1_800_000_000_000;
    let addresses = [
        session("mac"),
        session("cage"),
        ProjectSessionAddress {
            conversation_id: "second".into(),
            ..session("mac")
        },
        ProjectSessionAddress {
            conversation_id: "third".into(),
            ..session("mac")
        },
    ];
    let fixture = |index, facts, assigned, child, archived| ProjectSuggestionObservation {
        session: &addresses[index],
        facts,
        latest_activity_unix_ms: Some(now - 1),
        assigned,
        child,
        archived,
    };
    let suggestions = project_suggestions(
        now,
        [
            fixture(0, &local, false, false, false),
            fixture(0, &local, false, false, false),
            fixture(1, &cage, false, false, false),
            fixture(2, &local, false, true, false),
            fixture(2, &local, false, false, true),
            fixture(2, &local, true, false, false),
            fixture(3, &scratch, false, false, false),
        ],
    );
    assert!(suggestions.is_empty());
    let suggestions = project_suggestions(
        now,
        [
            fixture(0, &local, false, false, false),
            fixture(1, &cage, false, false, false),
            fixture(2, &local, false, false, false),
        ],
    );
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0].session_count, 3);
    assert_eq!(suggestions[0].clue, clue);
    assert_eq!(suggestions[0].locations[0].session_count, 2);
    assert_eq!(suggestions[0].locations[1].site, site("cage"));
}

#[test]
fn independent_projects_at_the_same_normalized_root_are_ambiguous() {
    let mut library = ProjectLibrary {
        projects: vec![
            project("one", directory("mac", "/work/one")),
            project("two", directory("mac", "/work//one/")),
        ],
        ..ProjectLibrary::default()
    };
    let index = ProjectMembershipIndex::new(&library).unwrap();
    let result = index.resolve(
        &session("mac"),
        Some(&observe(directory("mac", "/work/one/sub"), vec![])),
    );
    assert_eq!(result.reason, ProjectMembershipReason::Ambiguous);
    library.projects[1].locations[0] = directory("cage", "/work/one");
    assert!(ProjectMembershipIndex::new(&library).is_ok());
}
