use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_home(label: &str) -> (PathBuf, Cleanup) {
    let mut key = [0; 16];
    getrandom::fill(&mut key).unwrap();
    let home =
        std::env::temp_dir().join(format!("velune-{label}-{:032x}", u128::from_ne_bytes(key)));
    fs::create_dir(&home).unwrap();
    let cleanup = Cleanup(home.clone());
    (home, cleanup)
}

fn sample_config(home: &Path) -> HistoryConfig {
    let binary = home.join("codex");
    fs::write(&binary, []).unwrap();
    HistoryConfig {
        kind: crate::version::RuntimeKind::Codex166,
        execution: crate::execution::ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: None,
        binary,
        node_binary: PathBuf::new(),
        resources_directory: home.to_path_buf(),
        root: home.to_path_buf(),
        home: home.to_path_buf(),
    }
}

#[test]
fn codex_active_index_reader_finishes_during_a_slow_history_read() {
    use std::{
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    let (home, _cleanup) = temp_home("codex-concurrent-history");
    let config = sample_config(&home);
    let index = ActiveListIndex::default();
    let scanning = home.join("scanning");
    let release = home.join("release");

    thread::scope(|scope| {
        let (index, config) = (&index, &config);
        let scan_home = &home;
        scope.spawn(move || {
            let mut read = index.prepare(config).unwrap();
            let mut command = velune_process::command("python3");
            command
                .args([
                    "-u",
                    "-c",
                    r#"
import json, sys, time
from pathlib import Path
request = json.loads(sys.stdin.readline())
assert request['method'] == 'thread/list'
home = Path(sys.argv[1])
(home / 'scanning').touch()
deadline = time.monotonic() + 10
while not (home / 'release').exists() and time.monotonic() < deadline:
    time.sleep(0.01)
assert (home / 'release').exists()
print(json.dumps({'jsonrpc': '2.0', 'id': request['id'], 'result': {'data': []}}))
"#,
                ])
                .arg(scan_home);
            let mut rpc = RpcClient::spawn_at(command, &config.execution, None).unwrap();
            assert!(read.list_threads(&mut rpc).unwrap().is_empty());
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !scanning.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(scanning.exists(), "the fake Codex scan never started");

        let (ready, completed) = mpsc::channel();
        scope.spawn(move || {
            let _ = ready.send(index.prepare(config).is_some());
        });
        let result = completed.recv_timeout(Duration::from_secs(2));
        fs::write(&release, []).unwrap();
        assert_eq!(result, Ok(true), "the slow scan held the index lock");
    });
}

#[test]
fn rollout_versions_detect_compression_replacement_and_unknown_links() {
    let (home, _cleanup) = temp_home("rollout-versions");
    let config = sample_config(&home);

    let original = Rollouts::capture(&config).unwrap();
    let day = home.join("sessions/2025/01/01");
    fs::create_dir_all(&day).unwrap();
    let path = day.join("rollout-history.jsonl.zst");
    fs::write(&path, b"one").unwrap();
    let compressed = Rollouts::capture(&config).unwrap();
    assert!(original != compressed);
    assert_ne!(original.digest(), compressed.digest());

    let replacement = home.join("replacement");
    fs::write(&replacement, b"two").unwrap();
    let times = fs::FileTimes::new().set_modified(path.metadata().unwrap().modified().unwrap());
    fs::File::open(&replacement)
        .unwrap()
        .set_times(times)
        .unwrap();
    fs::rename(replacement, &path).unwrap();
    let replaced = Rollouts::capture(&config).unwrap();
    assert!(compressed != replaced);
    assert_ne!(compressed.digest(), replaced.digest());

    fs::remove_file(&path).unwrap();
    assert!(original == Rollouts::capture(&config).unwrap());
    assert_eq!(
        original.digest(),
        Rollouts::capture(&config).unwrap().digest()
    );
    symlink(&home, &path).unwrap();
    assert!(Rollouts::capture(&config).is_err());
}

#[test]
fn persisted_proof_round_trips_and_detects_rollout_and_config_changes() {
    let (home, _cleanup) = temp_home("codex-proof");
    let config = sample_config(&home);
    let day = home.join("sessions/2026/11/26");
    fs::create_dir_all(&day).unwrap();
    let rollout = day.join("rollout-1.jsonl");
    fs::write(&rollout, b"{}\n").unwrap();

    let proof_path = home.join("state/codex-active-index/runtime.json");
    let verified = VerifiedList {
        config: config_digest(&config),
        rollouts: Rollouts::capture(&config).unwrap().digest(),
        indexed: Default::default(),
        result: [0x5a; 32],
    };
    write_persisted(&proof_path, &verified).unwrap();
    assert_eq!(
        fs::metadata(&proof_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let reloaded = ActiveListIndex::with_storage(proof_path.clone());
    {
        let read = reloaded.prepare(&config).unwrap();
        assert!(read.matches_verified());
        assert_eq!(read.verified, Some(verified));
    }

    fs::write(&rollout, b"{\"changed\":true}\n").unwrap();
    assert!(!reloaded.prepare(&config).unwrap().matches_verified());

    let reloaded_again = ActiveListIndex::with_storage(proof_path.clone());
    let verified_after = VerifiedList {
        config: config_digest(&config),
        rollouts: Rollouts::capture(&config).unwrap().digest(),
        indexed: Default::default(),
        result: [0x3c; 32],
    };
    write_persisted(&proof_path, &verified_after).unwrap();
    let mut other_config = config.clone();
    other_config.node_binary = home.join("different-node");
    let third = ActiveListIndex::with_storage(proof_path);
    assert!(!third.prepare(&other_config).unwrap().matches_verified());

    fs::write(home.join("config.toml"), "model = 'gpt-5'\n").unwrap();
    assert!(!reloaded_again.prepare(&config).unwrap().matches_verified());
}

#[test]
fn unknown_and_corrupt_persisted_proofs_are_preserved_without_overwrite() {
    let (home, _cleanup) = temp_home("codex-proof-preserve");
    let config = sample_config(&home);

    for (name, bytes) in [
        (
            "unknown-schema.json",
            br#"{"schemaVersion":99,"future":true}"#.as_slice(),
        ),
        ("corrupt.json", br#"{"schemaVersion":1"#.as_slice()),
    ] {
        let path = home.join(name);
        fs::write(&path, bytes).unwrap();
        let index = ActiveListIndex::with_storage(path.clone());
        let read = index.prepare(&config).unwrap();
        assert!(!read.matches_verified());
        assert!(!index.state.lock().unwrap().writable);
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

fn indexed_row(path: &Path, id: &str, updated: u64) -> Value {
    json!({"id":id, "path":path, "updatedAt":updated, "historyMode":"paginated"})
}

#[test]
fn active_writes_during_repair_and_between_restarts_preserve_the_index_but_not_stale_rows() {
    let (home, _cleanup) = temp_home("live");
    let config = sample_config(&home);
    let dir = home.join("sessions");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rollout-secret.jsonl");
    fs::write(&path, "first\n").unwrap();
    let proof_path = home.join("proof/index.json");
    let index = ActiveListIndex::with_storage(proof_path.clone());
    let read = index.prepare(&config).unwrap();
    let mut append = OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(append, "written during repair").unwrap();
    let baseline = read.prove(&[indexed_row(&path, "secret", 10)]).unwrap();
    index.finish_repair(Some(baseline)).unwrap();
    assert!(!fs::read_to_string(&proof_path).unwrap().contains("secret"));

    writeln!(append, "written after repair").unwrap();
    let restarted = ActiveListIndex::with_storage(proof_path);
    let read = restarted.prepare(&config).unwrap();
    let mut current = indexed_row(&path, "secret", 11);
    current["name"] = json!("new title");
    current["readState"] = json!({"unread":true});
    let prior = read.verified.as_ref().unwrap();
    let other = dir.join("rollout-new.jsonl");
    let next = read.prove(&[current.clone()]).unwrap();
    assert!(prior.covers(&next));
    assert!(!prior.covers(&read.prove(&[]).unwrap()), "lost DB row");
    assert!(!prior.covers(&read.prove(&[indexed_row(&path, "other", 11)]).unwrap()));
    assert!(!prior.covers(&read.prove(&[indexed_row(&path, "secret", 9)]).unwrap()));
    fs::write(&other, "external import").unwrap();
    assert!(
        read.prove(&[current.clone()]).is_none(),
        "import racing the read"
    );
    let read = restarted.prepare(&config).unwrap();
    assert!(
        !prior.covers(&read.prove(&[current.clone()]).unwrap()),
        "unindexed import"
    );
    assert!(
        prior.covers(
            &read
                .prove(&[indexed_row(&other, "new", 12), current])
                .unwrap()
        )
    );
}

#[test]
fn rollover_or_changes_to_unlisted_children_require_reconciliation() {
    let (home, _cleanup) = temp_home("rollover");
    let config = sample_config(&home);
    let dir = home.join("sessions");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rollout-live.jsonl");
    let child = dir.join("rollout-child.jsonl");
    fs::write(&path, "original").unwrap();
    fs::write(&child, "child").unwrap();
    let index = ActiveListIndex::default();
    let proof = || {
        index
            .prepare(&config)
            .unwrap()
            .prove(&[indexed_row(&path, "thread", 10)])
            .unwrap()
    };
    let original = proof();
    fs::write(&child, "child became visible").unwrap();
    let after_child = proof();
    assert!(!original.covers(&after_child));
    fs::write(&path, "short").unwrap();
    let truncated = proof();
    assert!(!after_child.covers(&truncated));
    let replacement = home.join("replacement");
    fs::write(&replacement, "replacement is longer").unwrap();
    fs::rename(replacement, &path).unwrap();
    assert!(!truncated.covers(&proof()));
}

#[test]
fn list_uses_current_codex_metadata_during_writes_and_repairs_a_lost_thread() {
    let (home, _cleanup) = temp_home("native-index");
    let config = sample_config(&home);
    let storage = home.join("proof/cache.json");
    let rollout = home.join("sessions/rollout-live.jsonl");
    fs::create_dir_all(rollout.parent().unwrap()).unwrap();
    fs::write(&rollout, "start\n").unwrap();

    let mut command = velune_process::command("python3");
    command
        .args([
            "-u",
            "-c",
            r#"
import json, sys
from pathlib import Path
path = Path(sys.argv[1])
for step, line in enumerate(sys.stdin):
    req = json.loads(line)
    assert req["method"] == "thread/list"
    indexed = req["params"].get("useStateDbOnly", False)
    assert indexed == (step in (1, 2)), "unexpected full directory repair"
    with path.open("a") as f: f.write("continued activity\n")
    row = dict(id="thread", path=str(path), historyMode="paginated",
               updatedAt=step+10, name=["earlier", "renamed", "", "recovered"][step])
    print(json.dumps({"id":req["id"], "result":{"data":[] if step == 2 else [row]}}))
"#,
        ])
        .arg(&rollout);
    let mut rpc = RpcClient::spawn_at(command, &config.execution, None).unwrap();
    for expected in ["earlier", "renamed", "recovered"] {
        let index = ActiveListIndex::with_storage(storage.clone());
        let mut read = index.prepare(&config).unwrap();
        let rows = read.list_threads(&mut rpc).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], expected);
    }
}

#[test]
fn repacking_an_indexed_rollout_keeps_its_logical_path_but_changing_its_time_needs_repair() {
    let (home, _cleanup) = temp_home("compression");
    let config = sample_config(&home);
    let path = home.join("sessions/rollout-live.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "history").unwrap();
    let index = ActiveListIndex::default();
    let proof = || {
        index
            .prepare(&config)
            .unwrap()
            .prove(&[indexed_row(&path, "thread", 10)])
            .unwrap()
    };
    let original = proof();
    let modified = path.metadata().unwrap().modified().unwrap();
    let packed = path.with_extension("jsonl.zst");
    fs::rename(&path, &packed).unwrap();
    assert!(original.covers(&proof()));
    fs::File::open(packed)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified + std::time::Duration::from_secs(10)))
        .unwrap();
    assert!(!original.covers(&proof()));
}

#[test]
fn only_writing_hidden_children_need_native_confirmation_between_lists() {
    let (home, _cleanup) = temp_home("hidden-child");
    let config = sample_config(&home);
    let dir = home.join("sessions");
    fs::create_dir_all(&dir).unwrap();
    let visible = dir.join("rollout-parent.jsonl");
    fs::write(&visible, "history").unwrap();
    let active = dir.join("rollout-writing.jsonl");
    for (path, id) in [
        (&active, "writing"),
        (&dir.join("rollout-quiet.jsonl"), "quiet"),
    ] {
        let header = json!({"type":"session_meta","payload":{"id":id,"source":{"subagent":{
            "thread_spawn":{"parent_thread_id":"parent"}
        }}}});
        fs::write(path, format!("{header}\n")).unwrap();
    }
    let index = ActiveListIndex::default();
    let rows = [indexed_row(&visible, "parent", 10)];
    let mut writer = OpenOptions::new().append(true).open(active).unwrap();
    let initial = index.prepare(&config).unwrap();
    writeln!(writer, "ongoing work").unwrap();
    let proof = initial.prove(&rows).unwrap();
    index.finish_repair(Some(proof.clone())).unwrap();
    let next = index.prepare(&config).unwrap();
    let mut checks = vec![];
    let confirmed = next
        .candidate(&rows, |id, parent| {
            checks.push((id.to_owned(), parent.to_owned()));
            true
        })
        .unwrap();
    assert_eq!(checks, [("writing".to_owned(), "parent".to_owned())]);
    assert!(proof.covers(&confirmed));
    let now_visible = next.candidate(&rows, |_, _| false).unwrap();
    assert!(
        !proof.covers(&now_visible),
        "a missing visible row needs repair"
    );
}

#[test]
fn new_rollout_becoming_visible_during_paging_does_not_trigger_two_full_repairs() {
    let (home, _cleanup) = temp_home("publishing");
    let config = sample_config(&home);
    let store = home.join("proof/cache.json");
    let dir = home.join("sessions");
    fs::create_dir_all(&dir).unwrap();
    let existing = dir.join("rollout-existing.jsonl");
    let publishing = dir.join("rollout-new.jsonl");
    fs::write(&existing, "existing\n").unwrap();
    let index = ActiveListIndex::with_storage(store.clone());
    let baseline = index
        .prepare(&config)
        .unwrap()
        .prove(&[indexed_row(&existing, "existing", 10)]);
    index.finish_repair(baseline).unwrap();

    fs::write(&publishing, "header\n").unwrap();
    let mut command = velune_process::command("python3");
    command
        .args([
            "-u",
            "-c",
            r#"
import json, sys
from pathlib import Path
root = Path(sys.argv[1])
for step, line in enumerate(sys.stdin):
    request = json.loads(line)
    assert request["method"] == "thread/list"
    ids = ["existing", "new"]
    if step == 0:
        # The first DB snapshot predates publication of the new session.
        ids.pop()
        with (root / "rollout-new.jsonl").open("a") as f: f.write("first action\n")
    if not request["params"].get("useStateDbOnly"):
        (root / "repaired").touch()
    data = [dict(id=i, path=str(root / ("rollout-"+i+".jsonl")),
                 historyMode="paginated", updatedAt=11) for i in ids]
    print(json.dumps({"id":request["id"],"result":{"data":data}}))
"#,
        ])
        .arg(&dir);
    let mut rpc = RpcClient::spawn_at(command, &config.execution, None).unwrap();
    for _ in 0..2 {
        let index = ActiveListIndex::with_storage(store.clone());
        let rows = index
            .prepare(&config)
            .unwrap()
            .list_threads(&mut rpc)
            .unwrap();
        assert_eq!(rows.len(), 2);
    }
    assert!(
        !dir.join("repaired").exists(),
        "the published row was already available in the native index"
    );
}
