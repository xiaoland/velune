use super::*;
use std::time::Instant;

#[test]
fn project_library_resolves_ten_thousand_sessions_across_sources() {
    let git_origin = |index| ProjectClue {
        adapter: "git-origin".into(),
        key: format!("forge.example/team/repo-{index}"),
        site: None,
    };
    let projects = (0..8)
        .map(|index| {
            let id = format!("project-{index}");
            let mut project = project(&id, directory("mac", &format!("/src/repo-{index}")));
            project.match_clues = true;
            project.clues = vec![git_origin(index)];
            project
        })
        .collect();
    let library = ProjectLibrary {
        projects,
        ..Default::default()
    };
    let samples: Vec<_> = (0..10_000)
        .map(|ordinal| {
            let index = (ordinal / 10) % 8;
            let (host, path, clues, expected) = match ordinal % 10 {
                0..=2 => (
                    "mac",
                    format!("/src/repo-{index}/client"),
                    vec![],
                    Some(index),
                ),
                3 | 4 => (
                    "cage-host",
                    format!("/worktrees/repo-{index}"),
                    vec![git_origin(index)],
                    Some(index),
                ),
                5 | 6 => (
                    "cage-host",
                    format!("/src/repo-{index}/client"),
                    vec![],
                    None,
                ),
                7 | 8 => (
                    "mac",
                    format!("/Documents/Velune/Temporary/{}", ordinal % 250),
                    vec![],
                    None,
                ),
                _ => (
                    "mac",
                    format!("/tmp/review/{}", ordinal % 175),
                    vec![],
                    None,
                ),
            };
            let mut address = session(host);
            address.conversation_id = format!("codex:eval-{ordinal}");
            (address, observe(directory(host, &path), clues), expected)
        })
        .collect();
    let started = Instant::now();
    let membership = ProjectMembershipIndex::new(&library).unwrap();
    let index_elapsed = started.elapsed();
    let started = Instant::now();
    let actual: Vec<_> = samples
        .iter()
        .map(|(address, facts, _)| membership.resolve(address, Some(facts)).project_id)
        .collect();
    let resolution_elapsed = started.elapsed();
    eprintln!("project library index {index_elapsed:?}, 10,000 memberships {resolution_elapsed:?}");
    for ((_, _, expected), actual) in samples.into_iter().zip(actual) {
        assert_eq!(actual, expected.map(|index| format!("project-{index}")));
    }
}
