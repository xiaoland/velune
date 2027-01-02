use super::*;
use std::{collections::BTreeMap, fs};
use velune_application_api::FailureClass;
use velune_test_support::TempRoot;

mod composer;

struct Fixture(TempRoot);
impl Fixture {
    fn new() -> Self {
        let root = TempRoot::new("binding-views");
        fs::write(
            root.join("huihua_sessions.mts"),
            r#"
import json, sys
request = json.load(sys.stdin)
rows = [
 {'nativeId':f'row-{row}','title':{'source':'native','text':f'Archive fixture {row}'},
  'cwd':'/synthetic/project','updatedAtUnixMs':100000-row,'createdAtUnixMs':1}
 for row in range(8)]
if request['operation'] == 'index':
    print(json.dumps({'contractVersion':1,'entries':[dict(row, revision='1', modifiedAtUnixMs=row['updatedAtUnixMs']) for row in rows]}))
else:
    print(json.dumps({'contractVersion':1,'sessions':[row for row in rows if row['nativeId'] in request['nativeIds']]}))
"#,
        )
        .unwrap();
        let runtime = RuntimeInstance {
            enabled: true,
            id: "synthetic".into(),
            name: "Synthetic".into(),
            type_id: RuntimeKind::DeepSeek,
            gateway_id: "default".into(),
            settings: BTreeMap::from([
                ("binary".into(), "/synthetic/unused-agent".into()),
                ("nodeBinary".into(), "/usr/bin/python3".into()),
                (
                    "agentDir".into(),
                    root.join("state").to_string_lossy().into_owned(),
                ),
            ]),
        };
        let blank = VeluneApplication::open(BindingOptions {
            home_directory: root.to_string_lossy().into_owned(),
            resources_directory: root.to_string_lossy().into_owned(),
        })
        .unwrap();
        blank.upsert_runtime(runtime).unwrap();
        blank
            .set_conversation_browser_preferences(ConversationBrowserPreferences {
                // Fixture rows carry no origin evidence; only "all" lists them.
                initiator: Some(velune_application_api::ConversationInitiatorFilter::All),
                ..Default::default()
            })
            .unwrap();
        blank
            .set_conversation_browser_limits(ConversationBrowserLimits { page: 2, total: 2 })
            .unwrap();
        blank.shutdown().unwrap();
        Self(root)
    }
    fn open(&self) -> Arc<VeluneApplication> {
        VeluneApplication::open(BindingOptions {
            home_directory: self.0.to_string_lossy().into_owned(),
            resources_directory: self.0.to_string_lossy().into_owned(),
        })
        .unwrap()
    }
}
fn reference(row: usize) -> ConversationReference {
    ConversationReference {
        runtime_id: "synthetic".into(),
        conversation_id: format!("synthetic:row-{row}"),
        native_read_state: None,
        displayed_activity_unix_ms: None,
        displayed_content_version: None,
    }
}
fn ids(snapshot: &ConfigurationSnapshot) -> Vec<String> {
    snapshot
        .conversations
        .iter()
        .map(|row| row.conversation.id.clone())
        .collect()
}

#[test]
fn mark_read_returns_native_conflict_in_receipt_and_suppresses_expected_displayed_conflict() {
    let fixture = Fixture::new();
    let app = fixture.open();
    let binary = fixture.0.executable(
        "read-state-codex",
        include_str!("../../test-support/fixtures/codex/read_state_rpc.py"),
    );
    let node = fixture
        .0
        .executable("node", "#!/bin/sh\nprintf 'v24.0.0\\n'\n");
    app.upsert_runtime(RuntimeInstance {
        enabled: true,
        id: "synthetic-codex".into(),
        name: "Synthetic Codex".into(),
        type_id: RuntimeKind::Codex166,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), binary.to_string_lossy().into_owned()),
            ("agentDir".into(), fixture.0.to_string_lossy().into_owned()),
            ("nodeBinary".into(), node.to_string_lossy().into_owned()),
        ]),
    })
    .unwrap();
    app.set_conversation_browser_limits(ConversationBrowserLimits { page: 8, total: 16 })
        .unwrap();
    let first = app.list().unwrap();
    assert_eq!(first.conversations.len(), 8);
    let group = first
        .conversation_groups
        .iter()
        .find(|group| group.loaded < group.total)
        .expect("the older Codex rows follow the eight newer DeepSeek rows");
    let receipt = app
        .load_more_conversations(group.key.clone())
        .unwrap()
        .conversations
        .into_iter()
        .find(|row| row.conversation.id == "synthetic-codex:thread-0")
        .unwrap()
        .conversation
        .native_read_state
        .unwrap();

    let displayed =
        app.organize_conversations(vec![reference(0)], ConversationOrganizationChange::MarkRead);
    assert!(
        matches!(displayed, Err(BindingError::Diagnostic { failure_class: FailureClass::Stale, code, .. }) if code == DISPLAYED_ACTIVITY_CONFLICT)
    );
    fixture
        .0
        .write("synthetic-read-state.json", r#"{"thread-0":[3,true]}"#);
    let native = app.organize_conversations(
        vec![ConversationReference {
            runtime_id: "synthetic-codex".into(),
            conversation_id: "synthetic-codex:thread-0".into(),
            native_read_state: Some(receipt),
            displayed_activity_unix_ms: None,
            displayed_content_version: None,
        }],
        ConversationOrganizationChange::MarkRead,
    );
    assert!(
        matches!(&native.unwrap().items[0].status, velune_application_api::OrganizationItemStatus::Rejected { failure } if failure.class() == FailureClass::Stale && failure.code == "read_state_conflict")
    );

    let telemetry = &app.diagnostics.telemetry;
    assert!(telemetry.flush());
    let problems = telemetry.problems(&fixture.0.to_string_lossy()).unwrap();
    let codes: Vec<_> = problems
        .iter()
        .filter(|problem| problem.source == "bindings.organize_conversations")
        .filter_map(|problem| problem.code.as_deref())
        .collect();
    assert!(codes.is_empty());
    app.shutdown().unwrap();
}

#[test]
fn independent_client_views_share_owner_without_sharing_browser_state() {
    let fixture = Fixture::new();
    let main = fixture.open();
    let initial = main.list().unwrap();
    assert_eq!(initial.conversations.len(), 2);
    main.organize_conversations(
        (0..5).map(reference).collect(),
        ConversationOrganizationChange::Archive,
    )
    .unwrap();
    let main_before = main.list().unwrap();
    let archive = main.with_client_view("archive-window".into()).unwrap();
    assert!(
        archive
            .show_archived_conversations(true)
            .unwrap()
            .shows_archived
    );
    let first = archive.list().unwrap();
    assert_eq!(first.conversations.len(), 2);
    assert!(first.conversations.iter().all(|row| row.archived));
    assert!(!main.list().unwrap().shows_archived);
    let key = first.conversation_groups[0].key.clone();
    assert_eq!(
        archive
            .load_more_conversations(key)
            .unwrap()
            .conversations
            .len(),
        4
    );
    assert_eq!(ids(&main.list().unwrap()), ids(&main_before));
    assert_eq!(
        archive
            .search_conversations("fixture 4".into())
            .unwrap()
            .conversations
            .len(),
        1
    );
    assert!(
        main.search_conversations("fixture 4".into())
            .unwrap()
            .conversations
            .is_empty()
    );
    let mut preferences = first.conversation_browser_preferences.clone();
    preferences.runtime_id = Some("missing-runtime".into());
    archive
        .set_conversation_browser_preferences(preferences)
        .unwrap();
    assert!(archive.list().unwrap().conversations.is_empty());
    assert_eq!(
        main.list()
            .unwrap()
            .conversation_browser_preferences
            .runtime_id,
        None
    );
    archive
        .set_conversation_browser_preferences(first.conversation_browser_preferences)
        .unwrap();
    let traced = archive.with_trace_context(None).unwrap();
    assert!(traced.list().unwrap().shows_archived);
    let composed = traced.with_composer_authority(Some(main.clone())).unwrap();
    assert!(composed.list().unwrap().shows_archived);
    archive
        .organize_conversations(
            vec![reference(0)],
            ConversationOrganizationChange::Unarchive,
        )
        .unwrap();
    assert!(ids(&main.list().unwrap()).contains(&reference(0).conversation_id));
    assert!(!ids(&archive.list().unwrap()).contains(&reference(0).conversation_id));
    assert!(
        archive
            .delete_conversation("synthetic".into(), reference(1).conversation_id)
            .is_err()
    );
    assert_eq!(
        archive
            .search_conversations("fixture 1".into())
            .unwrap()
            .conversations
            .len(),
        1
    );
    archive.release_view().unwrap();
    assert_eq!(ids(&main.list().unwrap()).len(), 2);
    archive.shutdown_stopping_work().unwrap();
    assert!(archive.list().is_err());
    assert!(main.list().is_ok());
    assert!(composed.list().is_err());
    assert!(main.with_client_view(" ".into()).is_err());
    assert!(main.with_client_view("x".repeat(129)).is_err());
    main.shutdown().unwrap();
}

#[test]
fn derived_preferences_never_replace_main_defaults_across_reopen() {
    let fixture = Fixture::new();
    let main = fixture.open();
    let mut preferred = main.list().unwrap().conversation_browser_preferences;
    preferred.attention_first = true;
    main.set_conversation_browser_preferences(preferred.clone())
        .unwrap();
    let before = fs::read(fixture.0.join("generic-config.json")).unwrap();
    let archive = main.with_client_view("archive-preferences".into()).unwrap();
    archive.show_archived_conversations(true).unwrap();
    let mut filter = preferred.clone();
    filter.attention_first = false;
    filter.runtime_id = Some("missing-runtime".into());
    archive
        .set_conversation_browser_preferences(filter)
        .unwrap();
    archive
        .set_conversation_browser_limits(ConversationBrowserLimits { page: 1, total: 1 })
        .unwrap();
    assert_eq!(
        before,
        fs::read(fixture.0.join("generic-config.json")).unwrap()
    );
    archive.release_view().unwrap();
    archive.shutdown().unwrap();
    main.shutdown().unwrap();
    let reopened = fixture.open();
    let snapshot = reopened.list().unwrap();
    assert_eq!(snapshot.conversation_browser_preferences, preferred);
    assert_eq!(
        snapshot.conversation_browser_limits,
        ConversationBrowserLimits { page: 2, total: 2 }
    );
    assert!(!snapshot.shows_archived);
    reopened.shutdown().unwrap();
}

#[cfg(feature = "remote")]
fn paired_application(
    root: &std::path::Path,
    application: &Arc<VeluneApplication>,
) -> (
    Arc<VeluneRemoteEndpoint>,
    Arc<VeluneRemoteEndpoint>,
    Arc<VeluneApplication>,
) {
    use velune_remote::{DiscoveryConfig, PathPolicy, RelayConfig};
    let options = |name: &str| BindingRemoteOptions {
        identity_file: root
            .join(format!("{name}-identity"))
            .to_string_lossy()
            .into_owned(),
        state_file: root
            .join(format!("{name}-remote-state.json"))
            .to_string_lossy()
            .into_owned(),
        device_name: format!("Synthetic {name}"),
        relay: RelayConfig::default(),
        discovery: DiscoveryConfig::None,
        path_policy: PathPolicy::Automatic,
        bind_addresses: vec!["127.0.0.1:0".into()],
        request_timeout_ms: 5000,
    };
    let telemetry = Arc::new(VeluneTelemetry {
        owner: application.diagnostics.telemetry.clone(),
    });
    let host = VeluneRemoteEndpoint::open_with_telemetry(
        options("host"),
        Some(application.clone()),
        telemetry.clone(),
    )
    .unwrap();
    let client =
        VeluneRemoteEndpoint::open_with_telemetry(options("client"), None, telemetry).unwrap();
    let offer = host.create_invitation(60).unwrap();
    let pending = client.begin_pairing(offer.encoded).unwrap();
    host.approve_pairing(pending.attempt_id, client.descriptor().unwrap().endpoint_id)
        .unwrap();
    let peer = host.descriptor().unwrap().endpoint_id;
    client.pairing_status(peer.clone()).unwrap();
    let main = client.connect(peer, "remote-main".into()).unwrap();
    (host, client, main)
}

#[cfg(feature = "remote")]
#[test]
fn remote_derived_view_reuses_connection_and_releases_only_its_browser() {
    let fixture = Fixture::new();
    let application = fixture.open();
    application.list().unwrap();
    application
        .organize_conversations(vec![reference(0)], ConversationOrganizationChange::Archive)
        .unwrap();
    let (host, client, main) = paired_application(fixture.0.path(), &application);
    let peer = host.descriptor().unwrap().endpoint_id;
    let epoch = client
        .controller_status(peer.clone())
        .unwrap()
        .connection_epoch;
    let archive = main.with_client_view("remote-archive".into()).unwrap();
    assert_eq!(
        client
            .controller_status(peer.clone())
            .unwrap()
            .connection_epoch,
        epoch
    );
    archive.show_archived_conversations(true).unwrap();
    assert_eq!(
        ids(&archive.list().unwrap()),
        [reference(0).conversation_id]
    );
    assert!(!main.list().unwrap().shows_archived);
    assert!(
        main.search_conversations("fixture 0".into())
            .unwrap()
            .conversations
            .is_empty()
    );
    assert_eq!(
        archive
            .search_conversations("fixture 0".into())
            .unwrap()
            .conversations
            .len(),
        1
    );
    archive.release_view().unwrap();
    archive.shutdown().unwrap();
    assert!(!main.list().unwrap().shows_archived);
    assert!(application.list().is_ok());
    let stale_editor = main.configuration_editor().unwrap();
    let save = |editor: &VeluneApplication, name: &str| {
        editor.save_provider(
            "default".into(),
            ProviderDraft {
                id: "synthetic-provider".into(),
                name: name.into(),
                protocol: Protocol::ChatCompletions,
                endpoint: "http://127.0.0.1:1/v1".into(),
                execution_backend: ExecutionBackend::Http,
                request_profile: RequestProfile::Native,
                authentication_source: ProviderAuthenticationSource::ApiKey,
                quota_source: ProviderQuotaSource::None,
                models: vec![],
                budget: None,
                quota_limits: vec![],
                codex_client_version: None,
                enabled: true,
            },
            AuthenticationEdit::Keep,
            None,
        )
    };
    save(&application, "Changed on execution host").unwrap();
    main.list().unwrap();
    let new_editor = main.configuration_editor().unwrap();
    assert_eq!(
        new_editor.configuration.gateways[0].providers[0].name,
        "Changed on execution host"
    );
    assert!(matches!(
        save(&stale_editor.application, "Stale form"),
        Err(BindingError::Diagnostic {
            failure_class: FailureClass::Stale,
            ..
        })
    ));
    save(&new_editor.application, "Fresh form").unwrap();
    assert_eq!(
        application.list().unwrap().gateways[0].providers[0].name,
        "Fresh form"
    );
    assert!(stale_editor.application.list().is_ok());
    main.shutdown().unwrap();
    client.shutdown().unwrap();
    host.shutdown().unwrap();
    application.shutdown().unwrap();
}

#[test]
fn native_delete_and_unarchive_are_visible_across_live_views() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let binary = fixture.0.join("codex");
    fs::write(&binary, r#"#!/usr/bin/env python3
import json, pathlib, sys
root = pathlib.Path(__file__).parent
state_path = root / 'native-threads.json'
if '--version' in sys.argv:
    print('codex-cli 0.166.0')
    sys.exit(0)
for line in sys.stdin:
    request = json.loads(line)
    if 'id' not in request: continue
    state = json.loads(state_path.read_text())
    method, params = request['method'], request.get('params', {})
    result = {}
    if method == 'thread/list':
        result = {'data':[row for row in state if row['archived'] == params['archived']], 'nextCursor':None}
    elif method == 'project/list':
        result = {'data':[], 'nextCursor':None}
    elif method == 'thread/read':
        thread_id = params['threadId']
        thread = next((row for row in state if row['id'] == thread_id), None)
        if thread is None:
            code = -32603 if (root / 'fail-thread-read').exists() else -32600
            error = {'code':code, 'message':f'thread not loaded: {thread_id}'}
            print(json.dumps({'id':request['id'], 'error':error}), flush=True)
            continue
        result = {'thread':thread}
    elif method == 'thread/delete' and not (root / 'retain-deleted').exists():
        state = [row for row in state if row['id'] != params['threadId']]
        state_path.write_text(json.dumps(state))
    elif method == 'thread/unarchive':
        for row in state:
            if row['id'] == params['threadId']: row['archived'] = False
        state_path.write_text(json.dumps(state))
    print(json.dumps({'id':request['id'], 'result':result}), flush=True)
"#).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(fixture.0.join("native-threads.json"), serde_json::to_vec(&serde_json::json!([
        {"id":"active","name":"Active","cwd":"/synthetic/project","updatedAt":10,"createdAt":1,"archived":false},
        {"id":"restore","name":"Restore","cwd":"/synthetic/project","updatedAt":9,"createdAt":1,"archived":true},
        {"id":"delete","name":"Delete","cwd":"/synthetic/project","updatedAt":8,"createdAt":1,"archived":true}
    ])).unwrap()).unwrap();
    let path = fixture.0.join("generic-config.json");
    let mut config: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let runtime = &mut config["agentHarnesses"][0];
    runtime["typeId"] = serde_json::to_value(RuntimeKind::Codex166).unwrap();
    runtime["settings"]["binary"] = binary.to_string_lossy().into_owned().into();
    fs::write(path, serde_json::to_vec(&config).unwrap()).unwrap();
    let main = fixture.open();
    let archive = main.with_client_view("native-archive".into()).unwrap();
    let initial = main.list().unwrap();
    assert!(
        initial.history_failures.is_empty(),
        "{:?}",
        initial.history_failures
    );
    assert_eq!(ids(&initial), ["synthetic:active"]);
    assert_eq!(
        archive
            .show_archived_conversations(true)
            .unwrap()
            .conversations
            .len(),
        2
    );
    archive
        .organize_conversations(
            vec![ConversationReference {
                runtime_id: "synthetic".into(),
                conversation_id: "synthetic:restore".into(),
                native_read_state: None,
                displayed_activity_unix_ms: None,
                displayed_content_version: None,
            }],
            ConversationOrganizationChange::Unarchive,
        )
        .unwrap();
    assert!(ids(&main.list().unwrap()).contains(&"synthetic:restore".into()));
    fs::write(fixture.0.join("retain-deleted"), []).unwrap();
    assert!(
        archive
            .delete_conversation("synthetic".into(), "synthetic:delete".into())
            .is_ok_and(|receipt| !receipt.complete())
    );
    assert!(ids(&archive.list().unwrap()).contains(&"synthetic:delete".into()));
    fs::remove_file(fixture.0.join("retain-deleted")).unwrap();
    archive
        .delete_conversation("synthetic".into(), "synthetic:delete".into())
        .unwrap();
    assert!(archive.list().unwrap().conversations.is_empty());
    assert!(
        main.find_conversation("synthetic:delete".into())
            .unwrap()
            .is_none()
    );
    fs::write(fixture.0.join("fail-thread-read"), []).unwrap();
    assert!(main.find_conversation("synthetic:delete".into()).is_err());
    let native: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture.0.join("native-threads.json")).unwrap()).unwrap();
    assert_eq!(native.as_array().unwrap().len(), 2);
    archive.release_view().unwrap();
    assert_eq!(main.list().unwrap().conversations.len(), 2);
    main.shutdown().unwrap();
}

#[test]
fn a_list_read_while_commands_keep_changing_state_serves_the_installed_listing() {
    use std::time::{Duration, Instant};
    let fixture = Fixture::new();
    let root = fixture.0.to_string_lossy().into_owned();
    fs::write(
        fixture.0.join("huihua_sessions.mts"),
        format!(
            r#"
import json, os, sys, time
root = {root:?}
request = json.load(sys.stdin)
if request['operation'] == 'index' and os.path.exists(root + '/armed'):
    with open(root + '/count', 'a') as count: count.write('x')
    n = len(open(root + '/count').read())
    while os.path.exists(f'{{root}}/gate-{{n}}'): time.sleep(0.01)
rows = [
 {{'nativeId':f'row-{{row}}','title':{{'source':'native','text':f'Archive fixture {{row}}'}},
  'cwd':'/synthetic/project','updatedAtUnixMs':100000-row,'createdAtUnixMs':1}}
 for row in range(8)]
if request['operation'] == 'index':
    print(json.dumps({{'contractVersion':1,'entries':[dict(row, revision='1', modifiedAtUnixMs=row['updatedAtUnixMs']) for row in rows]}}))
else:
    print(json.dumps({{'contractVersion':1,'sessions':[row for row in rows if row['nativeId'] in request['nativeIds']]}}))
"#
        ),
    )
    .unwrap();
    let main = fixture.open();
    assert_eq!(main.list().unwrap().conversations.len(), 2);
    for gate in ["armed", "gate-1", "gate-2"] {
        fs::write(fixture.0.join(gate), []).unwrap();
    }
    let reads = || fs::read(fixture.0.join("count")).map_or(0, |count| count.len());
    let wait_for = |n: usize| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while reads() < n {
            assert!(Instant::now() < deadline, "history read {n} did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let listing = std::thread::spawn({
        let main = main.clone();
        move || main.list()
    });
    for (read, row) in [(1, 0), (2, 1)] {
        wait_for(read);
        main.organize_conversations(vec![reference(row)], ConversationOrganizationChange::Pin)
            .unwrap();
        fs::remove_file(fixture.0.join(format!("gate-{read}"))).unwrap();
    }
    let listed = listing
        .join()
        .unwrap()
        .expect("a periodic list must not fail on a busy owner");
    for row in [0, 1] {
        assert!(ids(&listed).contains(&reference(row).conversation_id));
    }
    assert!(reads() >= 2, "both reads were held");
    main.shutdown().unwrap();
}

#[cfg(all(unix, feature = "remote"))]
#[test]
fn list_sources_reach_local_and_paired_views_before_a_slow_source_finishes() {
    use std::{
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };
    use velune_application::RuntimeHome;
    let root = TempRoot::new("source-streaming");
    let script = root.join("agent.py");
    fs::write(&script, r#"
import json, pathlib, sys, time
root, role = pathlib.Path(sys.argv[1]), sys.argv[2]
for line in sys.stdin:
    request = json.loads(line)
    if request['method'] == 'initialize':
        result = {'protocolVersion':1,'agentCapabilities':{'sessionCapabilities':{'list':{}}}}
    elif request['method'] == 'session/list':
        if role == 'slow':
            (root / 'started').touch()
            deadline = time.monotonic() + 12
            while (root / 'hold').exists() and time.monotonic() < deadline:
                time.sleep(0.01)
            assert not (root / 'hold').exists()
        result = {'sessions':[{'sessionId':role,'cwd':str(root),'title':role,
                    'updatedAt':('2026-01-02T00:00:00Z' if role == 'slow' else '2026-01-01T00:00:00Z')}]}
    else:
        result = {}
    if 'id' in request:
        print(json.dumps({'jsonrpc':'2.0','id':request['id'],'result':result}), flush=True)
"#).unwrap();
    let home = root.to_string_lossy().into_owned();
    let application = VeluneApplication::open(BindingOptions {
        home_directory: home.clone(),
        resources_directory: home.clone(),
    })
    .unwrap();
    for role in ["slow", "fast-a", "fast-b"] {
        application
            .upsert_acp_runtime(
                RuntimeInstance {
                    enabled: true,
                    id: role.into(),
                    name: role.into(),
                    type_id: RuntimeKind::Acp,
                    gateway_id: "default".into(),
                    settings: BTreeMap::from([("binary".into(), "/usr/bin/python3".into())]),
                },
                RuntimeExecution {
                    home: RuntimeHome::Existing { path: home.clone() },
                    ..Default::default()
                },
                AcpLaunch {
                    args: vec![script.display().to_string(), home.clone(), role.into()],
                    environment: Default::default(),
                },
            )
            .unwrap();
    }
    let (host, client, remote) = paired_application(root.path(), &application);
    // The ACP fixtures carry no origin evidence; only the "all" scope lists them.
    for view in [&application, &remote] {
        view.set_conversation_browser_preferences(ConversationBrowserPreferences {
            initiator: Some(velune_application_api::ConversationInitiatorFilter::All),
            ..Default::default()
        })
        .unwrap();
    }
    let local_token = application
        .await_changes(Some(0), None, Vec::new(), 0)
        .unwrap()
        .list;
    let remote_token = remote
        .await_changes(Some(0), None, Vec::new(), 0)
        .unwrap()
        .list;
    let hold = root.join("hold");
    fs::write(&hold, []).unwrap();
    let initiated = Instant::now();
    let full_read = |application: Arc<VeluneApplication>| {
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            let _ = send.send(application.list());
        });
        receive
    };
    let local_full = full_read(application.clone());
    let remote_full = full_read(remote.clone());
    let fast = vec!["fast-a:fast-a".to_owned(), "fast-b:fast-b".to_owned()];
    let wait_for_rows = |application: &VeluneApplication,
                         mut token,
                         expected: &[String],
                         complete,
                         deadline: Instant| {
        loop {
            let notice = application
                .await_changes(Some(token), None, Vec::new(), 200)
                .unwrap();
            if notice.list != token {
                token = notice.list;
                let preview = application.read_indexed_conversation_directory().unwrap();
                match (preview, complete) {
                    (IndexedDirectory::Complete { snapshot }, true)
                    | (IndexedDirectory::Partial { snapshot, .. }, false)
                        if ids(&snapshot) == expected =>
                    {
                        assert!(snapshot.history_failures.is_empty());
                        return token;
                    }
                    _ => {}
                }
            }
            assert!(
                Instant::now() < deadline,
                "did not deliver the expected indexed rows"
            );
        }
    };
    let early = initiated + Duration::from_secs(2);
    let local_token = wait_for_rows(&application, local_token, &fast, false, early);
    let remote_token = wait_for_rows(&remote, remote_token, &fast, false, early);
    assert!(Instant::now() < early);
    assert!(hold.exists() && root.join("started").exists());
    assert!(matches!(
        local_full.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    assert!(matches!(
        remote_full.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    let visible_ms = initiated.elapsed().as_millis();
    thread::sleep(Duration::from_secs(3).saturating_sub(initiated.elapsed()));
    fs::remove_file(hold).unwrap();
    let complete = vec![fast[0].clone(), fast[1].clone(), "slow:slow".to_owned()];
    let finish = Instant::now() + Duration::from_secs(4);
    wait_for_rows(&application, local_token, &complete, true, finish);
    wait_for_rows(&remote, remote_token, &complete, true, finish);

    let local = local_full
        .recv_timeout(Duration::from_secs(4))
        .unwrap()
        .unwrap();
    let remote_snapshot = remote_full
        .recv_timeout(Duration::from_secs(4))
        .unwrap()
        .unwrap();
    assert_eq!(ids(&local), complete);
    assert_eq!(ids(&remote_snapshot), complete);
    assert_eq!(
        serde_json::to_value(remote_snapshot.conversation_groups).unwrap(),
        serde_json::to_value(local.conversation_groups).unwrap()
    );
    assert_eq!(
        application.list().map(|result| ids(&result)).unwrap(),
        complete
    );
    eprintln!(
        "list_source_delivery,ready={visible_ms}ms,complete={}ms",
        initiated.elapsed().as_millis()
    );
    client.shutdown().unwrap();
    host.shutdown().unwrap();
    application.shutdown().unwrap();
}
