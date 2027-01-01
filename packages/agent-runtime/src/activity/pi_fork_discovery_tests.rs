use super::*;
#[test]
fn pi_activity_scans_nested_children_without_entering_artifact_trees() {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!(
        "velune-pi-activity-{:x}",
        u64::from_le_bytes(nonce)
    ));
    let workspace = root.join("--synthetic--");
    let child = workspace.join("parent.with.dot/forks/run/child.jsonl");
    let grandchild = workspace.join("parent.with.dot/forks/run/child/forks/next/grandchild.jsonl");
    let run = "01234567-89ab-4cde-8fab-0123456789ab";
    let modern = workspace.join(format!("parent.with.dot/{run}/run-0/session.jsonl"));
    let modern_second = workspace.join(format!("parent.with.dot/{run}/run-1/session.jsonl"));
    let overflow_slot = workspace.join(format!(
        "parent.with.dot/{run}/run-4294967296/session.jsonl"
    ));
    let padded_slot = workspace.join(format!("parent.with.dot/{run}/run-01/session.jsonl"));
    let negative_slot = workspace.join(format!("parent.with.dot/{run}/run--1/session.jsonl"));
    let nested = modern
        .with_extension("")
        .join(run)
        .join("run-0/session.jsonl");
    let mismatch = workspace.join("parent.with.dot/forks/run/mismatch.jsonl");
    let modern_mismatch =
        workspace.join("parent.with.dot/11234567-89ab-4cde-8fab-0123456789ab/run-0/session.jsonl");
    let wrong_run = workspace.join("parent.with.dot/not-a-run-uuid/run-0/session.jsonl");
    let wrong_name = modern.parent().unwrap().join("intruder.jsonl");
    let unrelated = workspace.join("artifacts/unrelated.jsonl");
    let parent = workspace.join("parent.with.dot.jsonl");
    let ordinary = workspace.join("ordinary.jsonl");
    for (path, ancestor) in [
        (&parent, None),
        (&ordinary, Some(&parent)),
        (&child, Some(&parent)),
        (&grandchild, Some(&child)),
        (&modern, Some(&parent)),
        (&modern_second, Some(&parent)),
        (&nested, Some(&modern)),
        (&mismatch, Some(&ordinary)),
        (&modern_mismatch, Some(&ordinary)),
        (&wrong_run, Some(&parent)),
        (&wrong_name, Some(&parent)),
        (&unrelated, Some(&parent)),
        (&overflow_slot, Some(&parent)),
        (&padded_slot, Some(&parent)),
        (&negative_slot, Some(&parent)),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut header =
            serde_json::json!({"type":"session","version":3,"id":"synthetic","cwd":"/synthetic"});
        if let Some(ancestor) = ancestor {
            header["parentSession"] = serde_json::json!(ancestor);
        }
        fs::write(path, format!("{header}\n")).unwrap();
    }
    let mut rejected = vec![
        mismatch,
        modern_mismatch,
        wrong_run,
        wrong_name,
        unrelated,
        overflow_slot,
        padded_slot,
        negative_slot,
    ];
    #[cfg(unix)]
    {
        let linked = workspace.join("parent.with.dot/21234567-89ab-4cde-8fab-0123456789ab");
        std::os::unix::fs::symlink(modern.parent().unwrap().parent().unwrap(), &linked).unwrap();
        rejected.push(linked.join("run-0/session.jsonl"));
        let linked_file = child.parent().unwrap().join("linked.jsonl");
        std::os::unix::fs::symlink(&child, &linked_file).unwrap();
        rejected.push(linked_file);
        let linked_workspace = root.join("--linked-workspace--");
        std::os::unix::fs::symlink(&workspace, &linked_workspace).unwrap();
        rejected.push(linked_workspace.join("parent.with.dot.jsonl"));
    }
    let mut found = Vec::new();
    session_files(SessionFormat::Pi, &root, |path, _, _| {
        found.push(path.to_path_buf())
    });
    found.sort();
    let mut expected = vec![
        parent,
        ordinary,
        child,
        grandchild,
        modern,
        modern_second,
        nested,
    ];
    expected.sort();
    assert_eq!(found, expected);
    let store = SessionStore {
        format: SessionFormat::Pi,
        agent_dir: root.clone(),
        sessions: root.clone(),
    };
    for file in &expected {
        assert_eq!(store.locate(file.to_str().unwrap()).as_ref(), Some(file));
    }
    rejected.push(workspace.join("../--synthetic--/parent.with.dot.jsonl"));
    for file in rejected {
        assert!(
            store.locate(file.to_str().unwrap()).is_none(),
            "unverified source admitted: {}",
            file.display()
        );
    }
    fs::remove_dir_all(root).unwrap();
}
