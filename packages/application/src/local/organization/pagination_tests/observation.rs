use super::*;

#[test]
fn observation_d02_lookup_preserves_a_failed_point_read_when_the_index_omits_the_target() {
    observation_d02_lookup_fixture(true, false);
}

#[test]
fn observation_d02_lookup_does_not_confirm_a_logical_placeholder() {
    observation_d02_lookup_fixture(true, true);
}

pub(super) fn observation_d02_lookup_fixture(fail_lookup: bool, linked: bool) {
    let root = TempRoot::new("find-unknown");
    fs::write(
        root.join("cohub_history.mjs"),
        r#"
import json, pathlib, sys
request = json.load(sys.stdin)
root = pathlib.Path(__file__).parent
with open(root / "requests", "a") as log:
    log.write(request["operation"] + " " + request.get("runtimeId", "") + "\n")
if request["operation"] == "list":
    rows = [{'id':'named:missing','runtimeId':'named','title':{'source':'native','text':'Verified by directory'}}] \
        if (root / 'fallback-hit').exists() and not request.get('archived') else []
    print(json.dumps({"projects":[],"assignments":{},"conversations":rows}))
else:
    if (root / "fail-lookup").exists(): sys.exit(1)
    print(json.dumps({"summary":None,"archived":False}))
"#,
    )
    .unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let cohub = |id: &str| RuntimeInstance {
        id: id.into(),
        name: id.into(),
        enabled: true,
        type_id: RuntimeKind::Cohub,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), "/synthetic/cohub".into()),
            ("nodeBinary".into(), "/usr/bin/python3".into()),
        ]),
    };
    app.runtime.runtime_instances = vec![cohub("named"), cohub("other")];

    if fail_lookup {
        root.write("fail-lookup", "");
    }
    let id = if linked {
        app.runtime
            .conversation_links
            .push(crate::config::ConversationLink {
                id: "linked".into(),
                segments: vec![crate::config::ConversationSegmentReference {
                    runtime_instance_id: "named".into(),
                    runtime_type_id: RuntimeKind::Cohub,
                    native_conversation_id: "named:missing".into(),
                    cwd: None,
                    cutoff: None,
                    handoff: None,
                    imported: None,
                    excluded_message_ids: Vec::new(),
                    message_origins: BTreeMap::new(),
                    deleted: false,
                }],
            });
        "linked"
    } else {
        "named:missing"
    };
    let result = app.runtime.find_conversation(id.into());
    if fail_lookup {
        let failure =
            crate::Failure::from(result.expect_err("failed point read became a resolved result"));
        assert_eq!(failure.phase, "history_lookup");
        if !linked {
            root.write("fallback-hit", "");
            let found = app.runtime.find_conversation(id.into()).unwrap().unwrap();
            assert_eq!(found.conversation.id, id);
            assert_eq!(
                found.conversation.title.display_text(),
                "Verified by directory"
            );
        }
    } else {
        assert!(result.unwrap().is_none());
    }
    let requests = fs::read_to_string(root.join("requests")).unwrap_or_default();
    assert!(
        requests.lines().any(|line| line.ends_with(" named")),
        "{requests}"
    );
    assert!(
        !requests.lines().any(|line| line.ends_with(" other")),
        "another runtime's history was read: {requests}"
    );
}

#[test]
fn observation_d02_search_proves_cold_coverage_and_complete_empty_results() {
    let fixture = Fixture::new(false);
    let app = fixture.open();
    let search = |text: &str| {
        let Response::SearchConversations(value) = app
            .execute(
                ClientViewId("search".into()),
                Command::SearchConversations { text: text.into() },
            )
            .unwrap()
        else {
            panic!("search response")
        };
        value
    };
    let hit = search("Group 5 row 3");
    let id = hit.conversations[0].conversation.id.clone();
    let native = id.split_once(':').unwrap().1;
    for query in [id.as_str(), native] {
        let named = search(query);
        assert!(
            named
                .conversations
                .iter()
                .any(|row| row.conversation.id == id),
            "a whole conversation ID must find its conversation: {query}"
        );
    }
    let partial = search(&id[..id.len() - 1]);
    assert!(
        partial
            .conversations
            .iter()
            .all(|row| row.conversation.id != id),
        "part of an ID must not count as a match"
    );
    assert_eq!(
        hit.conversations.len(),
        1,
        "cold search missed a healthy title"
    );
    let empty = search("unknown synthetic title");
    assert!(empty.conversations.is_empty());
    assert_eq!(
        serde_json::to_value(empty).unwrap()["coverage"]["kind"],
        "complete"
    );
    app.close(false).unwrap();
}

#[test]
fn observation_d02_search_returns_a_failed_source_alongside_healthy_matches() {
    let fixture = Fixture::new(false);
    let root = &fixture.0;
    let mut app = crate::Application::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    app.runtime
        .index_history(&app.runtime.runtime_instances[0])
        .unwrap();
    root.write("cohub_history.mjs", "import sys\nsys.exit(1)\n");
    app.runtime.runtime_instances.push(RuntimeInstance {
        enabled: true,
        id: "offline".into(),
        name: "Offline".into(),
        type_id: RuntimeKind::Cohub,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), "/synthetic/cohub".into()),
            ("nodeBinary".into(), "/usr/bin/python3".into()),
        ]),
    });
    let result = app
        .runtime
        .search_conversations("Group 0 row 0".into())
        .unwrap();
    assert_eq!(result.conversations.len(), 1);
    let coverage = &serde_json::to_value(result).unwrap()["coverage"];
    assert_eq!(
        coverage["kind"], "partial",
        "failed cold source disappeared"
    );
    assert_eq!(coverage["scope"], "active");
    assert!(
        coverage["failures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|failure| { failure["runtimeId"] == "offline" && failure["stage"] == "index" })
    );
    app.runtime.conversation_browser_preferences.runtime_id = Some("synthetic".into());
    let scoped = app
        .runtime
        .search_conversations("unknown synthetic title".into())
        .unwrap();
    assert!(scoped.conversations.is_empty());
    assert_eq!(
        serde_json::to_value(scoped).unwrap()["coverage"]["kind"],
        "complete"
    );
}

#[test]
fn cohub_unarchives_by_identity_from_the_active_view() {
    let root = TempRoot::new("cohub-unarchive");
    fs::write(root.join("archived"), "").unwrap();
    fs::write(
        root.join("cohub_history.mjs"),
        r#"
import json, pathlib, sys
root = pathlib.Path(__file__).parent
request = json.load(sys.stdin)
operation = request["operation"]
archived = root / "archived"
summary = {"id":"cohub:space/session","runtimeId":"cohub",
           "title":{"source":"native","text":"Synthetic Cohub test"}}
if operation == "summary":
    assert request["nativeId"] == "space/session"
    print(json.dumps({"summary":summary,"archived":archived.exists()}))
elif operation == "unarchive":
    assert request["nativeId"] == "space/session"
    archived.unlink()
    print("{}")
elif operation == "list":
    assert not request["archived"], "must not read the entire archive"
    (root / "list-requested").touch()
    print(json.dumps({"projects":[],"assignments":{},
                      "conversations":[] if archived.exists() else [summary]}))
else:
    raise AssertionError(operation)
"#,
    )
    .unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    app.runtime.runtime_instances = vec![RuntimeInstance {
        id: "cohub".into(),
        name: "Cohub".into(),
        enabled: true,
        type_id: RuntimeKind::Cohub,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), "/synthetic/cohub".into()),
            ("nodeBinary".into(), "/usr/bin/python3".into()),
        ]),
    }];
    let id = "cohub:space/session";
    assert!(
        app.runtime
            .find_conversation(id.into())
            .unwrap()
            .unwrap()
            .archived
    );
    assert!(!root.join("list-requested").exists());
    let listing = app
        .runtime
        .organize_conversations(
            vec![crate::ConversationReference {
                runtime_id: "cohub".into(),
                conversation_id: id.into(),
                native_read_state: None,
                displayed_activity_unix_ms: None,
                displayed_content_version: None,
            }],
            ConversationOrganizationChange::Unarchive,
        )
        .unwrap();
    let listing = listing.listing.into_snapshot().unwrap();
    assert!(!root.join("archived").exists());
    assert!(
        listing
            .conversations
            .iter()
            .any(|item| item.conversation.id == id && !item.archived)
    );
    assert!(
        !app.runtime
            .find_conversation(id.into())
            .unwrap()
            .unwrap()
            .archived
    );
}

#[test]
fn observation_d02_archive_search_scopes_native_and_locally_archived_history() {
    use std::os::unix::fs::PermissionsExt;

    let root = TempRoot::new("archive-list");
    let fixture = Fixture(root);
    let root = &fixture.0;
    let codex = root.join("codex");
    fs::write(
            &codex,
            r#"#!/usr/bin/python3
import json, pathlib, sys, time
root = pathlib.Path(__file__).parent
if "--version" in sys.argv:
    print("codex-cli 0.166.0")
    raise SystemExit(0)
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    method = request["method"]
    if method == "initialize":
        result = {}
    elif method == "project/list":
        result = {"data": [{"id": "work", "name": "Work", "roots": []}], "nextCursor": None}
    else:
        assert method == "thread/list", method
        params = request["params"]
        archived = params["archived"]
        with (root / "codex-scans").open("a") as log:
            log.write(("archive" if archived else "active") + "\n")
        start = int(params.get("cursor", "0"))
        total = 305 if archived else 1200
        end = min(total, start + params["limit"])
        time.sleep(0.015)
        if archived and (root / "fail-archive").exists():
            print(json.dumps({"id": request["id"], "error": {"code": -32603, "message": "synthetic archive outage"}}), flush=True)
            continue
        result = {"data": [
            {"id": f"thread-{i}", "name": f"Codex session {i}", "projectId": "work",
             "createdAt": 1, "updatedAt": 10000-i, "historyMode": "paginated"}
            for i in range(start, end)
        ], "nextCursor": str(end) if end < total else None}
    print(json.dumps({"id": request["id"], "result": result}), flush=True)
"#,
        )
        .unwrap();
    fs::set_permissions(&codex, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        root.join("pi_sessions.mjs"),
        r#"
import json, pathlib, sys
root = pathlib.Path(__file__).parent
want = json.load(sys.stdin)["want"]
with (root / "pi-scans").open("a") as log:
    log.write(",".join(pathlib.Path(path).stem for path in want) + "\n")
print(json.dumps({"contractVersion": 3, "files": [
    {"path": str(root / f"{i}.jsonl"), "size": "1", "mtimeNs": "1",
     "createdAtUnixMs": 1, "modifiedAtUnixMs": 1000-i,
     "forkParentPath": str(root / "78.jsonl") if i == 79 else None}
    for i in range(80)
], "sessions": [
    {"path": path, "name": f"Pi session {pathlib.Path(path).stem}", "modifiedUnixMs": 1000,
     "forkParentPath": str(root / "78.jsonl") if pathlib.Path(path).stem == "79" else None}
    for path in want
]}))
"#,
    )
    .unwrap();
    let instance = |id: &str, type_id, binary: &Path| RuntimeInstance {
        enabled: true,
        id: id.into(),
        name: id.into(),
        type_id,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), binary.to_string_lossy().into_owned()),
            ("nodeBinary".into(), "/usr/bin/python3".into()),
            (
                "agentDir".into(),
                root.join("homes").join(id).display().to_string(),
            ),
        ]),
    };
    let config = crate::repository::PersistedConfig {
        agent_harnesses: crate::runtime_catalog::migrate_runtime_instances(vec![
            instance("codex", RuntimeKind::Codex166, &codex),
            instance("pi", RuntimeKind::Pi, &root.join("unused-pi")),
        ])
        .unwrap()
        .1,
        gateways: vec![GatewayConfig {
            id: "default".into(),
            name: "Default".into(),
            providers: Vec::new(),
            routes: Vec::new(),
        }],
        conversation_browser_group_limit: 2,
        conversation_browser_total_limit: 4,
        conversation_browser_preferences: crate::config::ConversationBrowserPreferences {
            grouping: ConversationBrowserGrouping::None,
            ..Default::default()
        },
        ..Default::default()
    };
    fs::write(
        root.join("generic-config.json"),
        serde_json::to_vec(&config).unwrap(),
    )
    .unwrap();
    let pi_id = |index| format!("pi:{}/{index}.jsonl", root.display());
    let (repository, _) = crate::repository::Repository::open(root).unwrap();
    repository
        .store_conversation_organization(&crate::config::ConversationOrganization {
            conversations: [79, 78]
                .into_iter()
                .map(|index| ConversationMarks {
                    conversation_id: pi_id(index),
                    archived_at_unix_ms: Some(1),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
        .unwrap();
    repository
        .store_conversation_links(&[crate::config::ConversationLink {
            id: pi_id(78),
            segments: [78, 77]
                .into_iter()
                .map(|index| {
                    serde_json::from_value(serde_json::json!({
                        "runtimeInstanceId": "pi",
                        "runtimeTypeId": RuntimeKind::Pi,
                        "nativeConversationId": pi_id(index),
                        "cutoff": (index == 78).then(|| serde_json::json!({
                            "messageCount": 1,
                            "prefixDigest": "a".repeat(64),
                        })),
                        "deleted": false,
                    }))
                    .unwrap()
                })
                .collect(),
        }])
        .unwrap();
    drop(repository);
    let app = fixture.open();
    let view = ClientViewId("archive".into());
    let show = || {
        let Response::ShowArchivedConversations(value) = app
            .execute(
                view.clone(),
                Command::ShowArchivedConversations { archived: true },
            )
            .unwrap()
        else {
            panic!("archive response")
        };
        value
    };
    let started = Instant::now();
    let snapshot = show();
    assert!(
        snapshot.history_failures.is_empty(),
        "{:?}",
        snapshot.history_failures
    );
    let archive_scans = || {
        fs::read_to_string(root.join("codex-scans"))
            .unwrap()
            .lines()
            .filter(|scan| *scan == "archive")
            .count()
    };
    let codex_scans = archive_scans();
    eprintln!(
        "cold archive: {:?}; {codex_scans} archived Codex pages",
        started.elapsed()
    );
    assert_eq!(codex_scans, 4);
    let group = snapshot
        .conversation_groups
        .iter()
        .find(|group| group.key == ConversationGroupKey::All)
        .unwrap();
    assert_eq!(group.total, 307);
    assert!((1..group.total).contains(&group.loaded));
    assert!(snapshot.conversations.iter().all(|item| item.archived));
    let Response::LoadMoreConversations(next) = app
        .execute(
            view.clone(),
            Command::LoadMoreConversations {
                group: ConversationGroupKey::All,
            },
        )
        .unwrap()
    else {
        panic!("pagination response")
    };
    assert!(next.conversations.len() > snapshot.conversations.len());

    for (query, expected) in [
        ("Codex session 304", "codex:thread-304".into()),
        ("Pi session 79", pi_id(79)),
        ("Pi session 78", pi_id(78)),
    ] {
        let Response::SearchConversations(result) = app
            .execute(
                view.clone(),
                Command::SearchConversations { text: query.into() },
            )
            .unwrap()
        else {
            panic!("search response")
        };
        assert_eq!(result.conversations.len(), 1);
        assert_eq!(result.conversations[0].conversation.id, expected);
        if expected == pi_id(79) {
            let summary = &result.conversations[0].conversation;
            assert_eq!(summary.fork_parent_id.as_deref(), Some(pi_id(78).as_str()));
            assert_eq!(summary.parent_conversation_id, None);
        }
    }
    assert_eq!(archive_scans(), codex_scans);
    let pi_scans = fs::read_to_string(root.join("pi-scans")).unwrap();
    assert_eq!(
        pi_scans
            .lines()
            .skip(1)
            .flat_map(|ids| ids.split(','))
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["77", "78", "79"])
    );

    fs::write(root.join("fail-archive"), "").unwrap();
    let partial = show();
    assert_eq!(partial.history_failures.len(), 1);
    assert_eq!(partial.history_failures[0].runtime_id, "codex");
    assert_eq!(partial.list_failures.len(), 1);
    assert!(partial.list_failures[0].group.is_none());
    assert_eq!(
        partial.list_failures[0].diagnostic.stage,
        crate::HistoryReadStage::Archive
    );
    assert_eq!(partial.conversations.len(), 2);
    assert!(
        partial
            .conversations
            .iter()
            .all(|item| item.conversation.runtime_id == "pi")
    );
    let active = Fixture::read(&app, "active-companion");
    assert!(!active.shows_archived);
    assert!(
        active.list_failures.is_empty(),
        "an archive read by another view leaked into the active list: {:?}",
        active.list_failures
    );
    assert!(
        active
            .history_failures
            .iter()
            .any(|failure| failure.stage == crate::HistoryReadStage::Archive)
    );
    let Response::SearchConversations(search) = app
        .execute(
            view,
            Command::SearchConversations {
                text: "Pi session 79".into(),
            },
        )
        .unwrap()
    else {
        panic!("search response")
    };
    assert_eq!(search.conversations[0].conversation.id, pi_id(79));
    let coverage = &serde_json::to_value(search).unwrap()["coverage"];
    assert_eq!(coverage["kind"], "partial");
    assert_eq!(coverage["scope"], "archived");
    assert!(
        coverage["failures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|failure| { failure["runtimeId"] == "codex" && failure["stage"] == "archive" })
    );
}
