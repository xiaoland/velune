use super::*;

fn fixture() -> (Target, Owner, BTreeMap<String, LoadedThread>) {
    let target = Target {
        execution: crate::execution::ExecutionTarget::Local,
        os_home: None,
        agent_dir: "/isolated".into(),
        native_id: "a".into(),
        probe: crate::control::Probe::CodexQueue,
    };
    let owner = Owner {
        pid: 42,
        uid: 501,
        start: "123.456".into(),
        start_unix_ms: Some(123_456),
        state_db: None,
        queue_db: None,
        binary: "/bin/codex".into(),
        name: "Codex".into(),
        sockets: vec![],
        locks: vec![
            "/isolated/thread-writer-locks/a.lock".into(),
            "/isolated/thread-writer-locks/b.lock".into(),
        ],
    };
    let threads = ["a", "b"]
        .into_iter()
        .map(|id| {
            (
                id.into(),
                LoadedThread {
                    status: "idle".into(),
                    parent: None,
                },
            )
        })
        .collect();
    (target, owner, threads)
}

#[test]
fn takeover_rejects_running_target_and_other_running_thread() {
    let (target, owner, mut threads) = fixture();
    let initial = eligibility(&target, &owner, &threads);
    assert!(initial.session_unavailable_reason.is_none());
    assert!(initial.process_unavailable_reason.is_none());
    assert_eq!(initial.other_sessions, Some(1));
    threads.get_mut("b").unwrap().status = "active".into();
    let other = eligibility(&target, &owner, &threads);
    assert!(other.session_unavailable_reason.is_none());
    assert!(other.process_unavailable_reason.is_some());
    threads.get_mut("a").unwrap().status = "active".into();
    let running = eligibility(&target, &owner, &threads);
    assert!(running.session_unavailable_reason.is_some());
    assert!(running.process_unavailable_reason.is_some());
}

#[test]
fn takeover_process_identity_changes_when_pid_reused_or_lock_set_changes() {
    let (_, mut owner, _) = fixture();
    let confirmed = owner.token();
    owner.start = "123.457".into();
    assert_ne!(confirmed, owner.token());
    owner.start = "123.456".into();
    owner.locks.pop();
    assert_ne!(confirmed, owner.token());
}

#[test]
fn takeover_process_disallows_unaccounted_locks_and_unknown_status() {
    let (target, owner, mut threads) = fixture();
    threads.remove("b");
    let missing = eligibility(&target, &owner, &threads);
    assert!(missing.process_unavailable_reason.is_some());
    assert_eq!(missing.other_sessions, None);
    threads.insert(
        "b".into(),
        LoadedThread {
            status: "unknown".into(),
            parent: Some("a".into()),
        },
    );
    let unknown = eligibility(&target, &owner, &threads);
    assert!(unknown.session_unavailable_reason.is_some());
    assert!(unknown.process_unavailable_reason.is_some());
}
#[test]
fn takeover_restore_retries_each_thread_and_reports_persistent_failure() {
    let ids = BTreeSet::from(["a".to_owned(), "b".to_owned()]);
    let mut attempted = BTreeMap::<String, u32>::new();
    let failed = restore_threads(&ids, |id| {
        let count = attempted.entry(id.into()).or_default();
        *count += 1;
        if id == "a" || *count == 1 {
            Err(Error::new("synthetic restore failure"))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert!(failed.to_string().contains("a: synthetic restore failure"));
    assert_eq!(
        attempted,
        BTreeMap::from([("a".into(), 2), ("b".into(), 2)])
    );
    assert!(restore_threads(&ids, |_| Ok(())).is_ok());
}

#[test]
fn takeover_rechecks_idle_immediately_before_archive() {
    let (target, owner, mut threads) = fixture();
    assert!(
        check_available(
            &eligibility(&target, &owner, &threads),
            &TakeoverMethod::Session
        )
        .is_ok()
    );
    threads.get_mut("a").unwrap().status = "active".into();
    assert!(
        check_available(
            &eligibility(&target, &owner, &threads),
            &TakeoverMethod::Session
        )
        .is_err()
    );
}
#[cfg(unix)]
#[test]
fn takeover_restarted_holder_that_reclaims_lock_does_not_count_as_release() {
    use std::os::fd::AsRawFd;
    let (mut target, _, _) = fixture();
    let root = velune_test_support::TempRoot::new("takeover-regrab");
    target.agent_dir = root.to_path_buf();
    let path = target.lock_path().unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "").unwrap();
    let replacement = std::fs::File::open(&path).unwrap();
    assert_eq!(
        unsafe { libc::flock(replacement.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    assert!(wait_for_release(&target, &ProbeBudget::new(Duration::from_millis(1))).is_err());
    drop(replacement);
    assert!(wait_for_release(&target, &ProbeBudget::new(Duration::from_millis(100))).is_ok());
}
#[test]
fn takeover_detects_new_interrupted_turn_even_if_a_later_turn_completed() {
    let previous = ("prior".into(), "completed".into());
    let turns = [
        json!({"id":"later","status":"completed"}),
        json!({"id":"racing","status":"interrupted"}),
        json!({"id":"prior","status":"completed"}),
    ];
    assert_eq!(
        compare_archive_history(&turns, Some(&previous)).unwrap(),
        (true, true)
    );
    assert_eq!(
        compare_archive_history(&turns[2..], Some(&previous)).unwrap(),
        (false, false)
    );
}

#[cfg(unix)]
#[test]
fn takeover_archive_recovery_journal_survives_failed_restore() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let root = velune_test_support::TempRoot::new("takeover-recovery");
    let (mut target, mut owner, _) = fixture();
    target.agent_dir = root.to_path_buf();
    target.os_home = Some(root.to_path_buf());
    owner.binary = root.join("codex");
    fs::write(&owner.binary, r#"#!/usr/bin/python3
import json, pathlib, sys
root = pathlib.Path(__file__).parent
if "--version" in sys.argv:
    print("codex-cli 0.180.0")
    raise SystemExit(0)
for line in sys.stdin:
    req = json.loads(line)
    if "id" not in req:
        continue
    method = req["method"]
    if method == "initialize":
        result = {}
    elif method == "thread/list":
        result = {"data":[],"nextCursor":None}
    elif method == "thread/unarchive":
        if not (root/"allow_restore").exists():
            print(json.dumps({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32600,"message":"synthetic restore failure"}}),flush=True)
            continue
        (root/"restored").write_text(req["params"]["threadId"])
        result = {}
    else:
        raise AssertionError(method)
    print(json.dumps({"jsonrpc":"2.0","id":req["id"],"result":result}),flush=True)
"#).unwrap();
    fs::set_permissions(&owner.binary, fs::Permissions::from_mode(0o700)).unwrap();
    let recovery = Recovery {
        owner,
        ids: BTreeSet::from(["a".into()]),
        archived_before: BTreeSet::new(),
        recover_after_ms: 0,
    };
    save_recovery(&target, &recovery).unwrap();
    assert!(restore_recovery(&target, &recovery).is_err());
    assert!(recovery_path(&target).join("restore.json").is_file());
    fs::write(root.join("allow_restore"), "").unwrap();
    recover_external_archive(&target, &ProbeBudget::new(Duration::from_secs(5))).unwrap();
    assert_eq!(fs::read_to_string(root.join("restored")).unwrap(), "a");
    assert!(!recovery_path(&target).exists());
}

#[test]
fn takeover_stdio_all_idle_is_available() {
    let root = velune_test_support::TempRoot::new("takeover-stdio");
    let (mut target, mut owner, _) = fixture();
    target.agent_dir = root.to_path_buf();
    owner.locks = ["a", "b"]
        .iter()
        .map(|id| {
            target
                .agent_dir
                .join(format!("thread-writer-locks/{id}.lock"))
        })
        .collect();
    owner.state_db = Some(target.agent_dir.join("state_5.sqlite"));
    owner.queue_db = Some(target.agent_dir.join("queue_1.sqlite"));
    let status = velune_process::command("python3").arg("-c").arg(r#"
import pathlib, sqlite3, sys, json
root = pathlib.Path(sys.argv[1])
state = sqlite3.connect(root / 'state_5.sqlite')
state.execute('create table threads (id text primary key, rollout_path text, archived integer)')
queue = sqlite3.connect(root / 'queue_1.sqlite')
queue.execute('create table queued_items (id text, thread_id text, payload_json text, queue_order integer)')
for id in ('a', 'b'):
    path = root / ('rollout-' + id + '.jsonl')
    path.write_text(json.dumps({'type':'session_meta','payload':{'id':id}}) + '\n' + json.dumps({'type':'event_msg','timestamp':'2026-01-01T00:00:00Z','payload':{'type':'task_complete','turn_id':id}}) + '\n')
    state.execute('insert into threads values (?,?,0)', (id, str(path)))
state.commit()
queue.commit()
"#).arg(&target.agent_dir).status().unwrap();
    assert!(status.success());
    let details = observe_takeover(
        &target,
        &owner,
        &ProbeBudget::new(Duration::from_secs(5)),
        false,
        Some(vec![]),
        None,
    );
    assert_eq!(details.queue, Some(vec![]));
    let info = details.availability;
    assert_eq!(info.method, Some(TakeoverMethod::ProcessConfirmed));
    assert!(info.unavailable_reason.is_none());
    let confirmation = info.confirmation.unwrap();
    assert_eq!(confirmation.title.template, "结束 Codex 进程并接管？");
    assert_eq!(
        confirmation.paragraphs[0].template,
        "此操作还会释放另外 1 个会话。"
    );
    let rollout = target.agent_dir.join("rollout-b.jsonl");
    let started = |at| {
        format!(
            "{}\n{}\n",
            json!({"type":"session_meta","payload":{"id":"b"}}),
            json!({"type":"event_msg","timestampUnixMs":at,"payload":{"type":"task_started","turn_id":"new"}})
        )
    };
    // A running turn may have written many megabytes since task_started.
    let long_turn = format!(
        "{}{}\n",
        started(123_457),
        json!({"type":"response_item","payload":{"text":"x".repeat(5 * 1024 * 1024)}})
    );
    std::fs::write(&rollout, long_turn).unwrap();
    let busy = observe_takeover(
        &target,
        &owner,
        &ProbeBudget::new(Duration::from_secs(5)),
        false,
        None,
        None,
    )
    .availability;
    assert_eq!(busy.method, None);
    assert_eq!(busy.unavailable_reason.as_deref(), Some(RUNNING));
    assert!(busy.confirmation.is_none());
    std::fs::write(&rollout, started(123_455)).unwrap();
    let old = observe_takeover(
        &target,
        &owner,
        &ProbeBudget::new(Duration::from_secs(5)),
        false,
        None,
        None,
    )
    .availability;
    assert_eq!(old.method, Some(TakeoverMethod::ProcessConfirmed));
    std::fs::remove_file(&rollout).unwrap();
    let missing = observe_takeover(
        &target,
        &owner,
        &ProbeBudget::new(Duration::from_secs(5)),
        false,
        None,
        None,
    )
    .availability;
    assert_eq!(missing.method, None);
    assert_eq!(missing.unavailable_reason.as_deref(), Some(UNKNOWN));
}

#[test]
fn takeover_disk_timeout_retains_native_queue() {
    let (target, owner, _) = fixture();
    let row = json!({"id":"q", "payload":{"UserInput":{"client_id":"submission", "content":[{"type":"text","text":"queued"}]}}});
    let details = observe_takeover(
        &target,
        &owner,
        &ProbeBudget::new(Duration::ZERO),
        false,
        Some(vec![row]),
        None,
    );
    assert_eq!(details.availability.method, None);
    assert_eq!(
        details.availability.unavailable_reason.as_deref(),
        Some(TIMED_OUT)
    );
    assert_eq!(details.queue.unwrap()[0].text, "queued");
}

#[test]
fn process_confirmation_names_codex_inside_chatgpt_and_omits_zero_other_sessions() {
    let codex = process_confirmation("Codex", Some(0));
    assert_eq!(codex.title, LocalizedText::plain("结束 Codex 进程并接管？"));
    assert_eq!(codex.paragraphs.len(), 1);
    let chatgpt = process_confirmation("ChatGPT", Some(2));
    assert_eq!(
        chatgpt.title,
        LocalizedText::new("结束 {0} 的 Codex 进程并接管？", ["ChatGPT".into()])
    );
    assert_eq!(
        chatgpt.paragraphs[0],
        LocalizedText::new("此操作还会释放另外 {0} 个会话。", ["2".into()])
    );
    assert_eq!(chatgpt.paragraphs[1], codex.paragraphs[0]);
}
