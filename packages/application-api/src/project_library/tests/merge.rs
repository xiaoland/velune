use super::*;

fn membership(
    index: &ProjectMembershipIndex,
    host: &str,
    observed: &ObservedProjectLocation,
) -> Option<String> {
    index
        .resolve(
            &ProjectSessionAddress {
                host_id: host.into(),
                runtime_id: "codex".into(),
                conversation_id: "session".into(),
            },
            Some(observed),
        )
        .project_id
}

fn observed(host: &str, path: &str) -> ObservedProjectLocation {
    ObservedProjectLocation {
        location: directory(host, path),
        clues: vec![],
        checkout_root: None,
        worktree_label: None,
        branch: None,
    }
}

#[test]
fn the_same_path_text_on_two_hosts_does_not_merge_projects_or_membership() {
    let library = ProjectLibrary {
        projects: vec![
            project("mac-a-project", directory("mac-a", "/src/xenix")),
            project("mac-b-project", directory("mac-b", "/src/xenix")),
        ],
        ..Default::default()
    };
    let index = ProjectMembershipIndex::new(&library).unwrap();
    assert_eq!(
        membership(&index, "mac-a", &observed("mac-a", "/src/xenix/worktree")),
        Some("mac-a-project".into())
    );
    assert_eq!(
        membership(&index, "mac-b", &observed("mac-b", "/src/xenix/worktree")),
        Some("mac-b-project".into()),
        "相同字符串路径仍必须按 host_id 区分，不能把另一台 Mac 的会话错并进本项目"
    );
}

#[test]
fn adding_only_one_side_of_a_shared_path_controls_membership_on_that_side() {
    let mut xenix = project("xenix", directory("mac-a", "/src/xenix"));
    let one_side = ProjectLibrary {
        projects: vec![xenix.clone()],
        ..ProjectLibrary::default()
    };
    let index = ProjectMembershipIndex::new(&one_side).unwrap();
    assert!(membership(&index, "mac-a", &observed("mac-a", "/src/xenix/worktree")).is_some());
    assert!(
        membership(&index, "mac-b", &observed("mac-b", "/src/xenix/worktree")).is_none(),
        "只加入一台 Mac 的文件夹时，另一台 Mac 上相同路径的会话必须保持未归属"
    );

    xenix.locations.push(directory("mac-b", "/src/xenix"));
    let both_sides = ProjectLibrary {
        projects: vec![xenix],
        ..ProjectLibrary::default()
    };
    let index = ProjectMembershipIndex::new(&both_sides).unwrap();
    assert_eq!(
        membership(&index, "mac-b", &observed("mac-b", "/src/xenix/worktree")),
        Some("xenix".into()),
        "两台 Mac 的文件夹都加入后，远端同路径会话才应归入同一个项目"
    );
}
