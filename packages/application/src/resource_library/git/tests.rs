use super::*;
use std::fs;
use velune_test_support::TempRoot;

fn commit(dir: &Path) {
    for args in [
        vec!["init", "-q"],
        vec!["add", "-A"],
        vec![
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=fixture",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-qm",
            "fixture",
        ],
    ] {
        assert!(git(dir).args(args).status().unwrap().success());
    }
}

#[test]
fn snapshot_pins_head_and_preserves_skill_tree_without_reading_uncommitted_files() {
    let temp = TempRoot::new("git-library");
    let root = temp.path();
    let library = root.join(ROOT);
    fs::create_dir_all(library.join("skills/review/references")).unwrap();
    fs::create_dir_all(library.join("instructions")).unwrap();
    fs::write(root.join("README.md"), "not a resource").unwrap();
    fs::write(library.join("skills/review/SKILL.md"), "Review").unwrap();
    fs::write(library.join("skills/review/references/test.md"), "Guide").unwrap();
    let file = library.join("instructions/base.md");
    fs::write(&file, "committed").unwrap();
    commit(root);
    fs::write(&file, "draft").unwrap();
    let (rev, items) = read_git_library(root).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(
        items[0].content,
        Content::Instructions {
            body: "committed".into()
        }
    );
    let Content::Skill { files } = &items[1].content else {
        panic!()
    };
    assert_eq!(files.len(), 2);
    assert_eq!(files[1].path, "references/test.md");
    assert!(items.iter().all(|t| t.id.is_empty() && t.origin.is_none()));
    commit(root);
    let (next, items) = read_git_library(root).unwrap();
    assert_ne!(rev, next);
    assert_eq!(
        items[0].content,
        Content::Instructions {
            body: "draft".into()
        }
    );
}

#[cfg(unix)]
#[test]
fn links_cannot_collect_files_outside_the_library() {
    let temp = TempRoot::new("git-library-link");
    let dir = temp.path().join(ROOT).join("instructions");
    fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink("/outside", dir.join("external.md")).unwrap();
    commit(temp.path());
    assert!(
        read_git_library(temp.path())
            .unwrap_err()
            .contains("符号链接")
    );
}

#[test]
fn reject_ambiguous_servers_unlisted_fields_and_partial_skills() {
    for (path, body) in [
        (
            "mcp/web.json",
            r#"{"url":"https://example.org","headers":{"Authorization":"x"}}"#,
        ),
        (
            "mcp/web.json",
            r#"{"url":"https://example.org","command":"x"}"#,
        ),
        (
            "roles/helper.json",
            r#"{"description":"d","instructions":"x","admin":true}"#,
        ),
        ("skills/web/a.md", "x"),
        ("instructions/sub/x.md", "x"),
    ] {
        assert!(parse(BTreeMap::from([(path, (body.as_bytes().to_vec(), false))])).is_err());
    }
}

#[test]
fn hook_import_reads_only_committed_data_and_rejects_lossy_definitions() {
    let temp = TempRoot::new("hooks-git");
    let root = temp.path();
    let folder = root.join(ROOT).join("hooks");
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("lint.json");
    let marker = root.join("ran");
    let mut config = serde_json::json!({"event":"PostToolUse","matcher":"Edit","command":format!("touch {}",marker.display()),"timeoutSeconds":10});
    fs::write(&path, config.to_string()).unwrap();
    commit(root);
    fs::write(&path, "draft").unwrap();
    let (_, templates) = read_git_library(root).unwrap();
    assert!(
        matches!(&templates[0].content,Content::Hook{config} if config.event=="PostToolUse" && config.timeout_seconds==Some(10))
    );
    assert!(!marker.exists());
    for invalid in [
        serde_json::json!({"event":"Stop","command":" "}),
        serde_json::json!({"event":"Stop","command":"lint","timeoutSeconds":0}),
        serde_json::json!({"event":"Unknown","command":"lint"}),
        {
            config["extra"] = true.into();
            config
        },
    ] {
        fs::write(&path, invalid.to_string()).unwrap();
        commit(root);
        assert!(read_git_library(root).is_err());
    }
}
