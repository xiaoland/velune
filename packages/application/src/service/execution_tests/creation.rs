use super::*;

#[test]
fn codex_native_creation_wait_keeps_owner_responsive_and_creates_once() {
    let fixture = Fixture::codex();
    let app = ApplicationService::open(Options {
        home_directory: fixture.0.join("app"),
        resources_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../agent-runtime/resources"),
    })
    .unwrap();
    app.execute(
        ClientViewId("creator".into()),
        Command::UpsertRuntimeWithExecution {
            runtime: crate::config::RuntimeInstance {
                enabled: true,
                id: "synthetic".into(),
                name: "Synthetic Codex".into(),
                type_id: crate::conversation::RuntimeKind::Codex166,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    (
                        "binary".into(),
                        fixture.0.join("codex").to_string_lossy().into_owned(),
                    ),
                    ("nodeBinary".into(), "/synthetic/not-executed-node".into()),
                    (
                        "agentDir".into(),
                        fixture.0.join("native").to_string_lossy().into_owned(),
                    ),
                ]),
            },
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Managed { remote_root: None },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let created = request_later(
        &app,
        "creator",
        Command::CreateConversation {
            runtime_id: "synthetic".into(),
            cwd: Some(fixture.0.to_string_lossy().into_owned()),
            temporary: false,
            project: None,
            selection: Some(crate::ModelSelection::Native {
                provider_id: Some("openai".into()),
                model_id: "synthetic-native".into(),
            }),
        },
    );
    fixture.wait("entered-1");
    assert_read_before_release(&app);
    assert!(matches!(created.try_recv(), Err(mpsc::TryRecvError::Empty)));
    fs::write(fixture.0.join("release-1"), []).unwrap();
    let Response::CreateConversation(result) = created
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap()
    else {
        panic!("creation response")
    };
    let snapshot = result.snapshot.unwrap();
    assert_eq!(snapshot.conversation.id, "synthetic:created-thread");
    assert_eq!(snapshot.context_runtime_id, "synthetic");
    assert_eq!(
        fs::read_to_string(fixture.0.join("wire")).unwrap(),
        "thread/start\n"
    );
    app.close(true).unwrap();
}

#[test]
fn deepseek_creation_prepares_the_projectless_directory_on_the_worker() {
    let root = TempRoot::new("deepseek-create");
    let binary = root.join("dsh.py");
    fs::write(
        &binary,
        include_str!("../../../../agent-runtime/src/native/deepseek/fixture.py")
            .replace("MODE = None", "MODE = \"normal\"")
            .replace(
                "ROOT = None",
                &format!("ROOT = {:?}", root.to_string_lossy()),
            ),
    )
    .unwrap();
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let app = ApplicationService::open(Options {
        home_directory: root.join("app"),
        resources_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../agent-runtime/resources"),
    })
    .unwrap();
    let view = || ClientViewId("creator".into());
    app.execute(
        view(),
        Command::UpsertRuntimeWithExecution {
            runtime: crate::config::RuntimeInstance {
                enabled: true,
                id: "synthetic-deepseek".into(),
                name: "Synthetic DeepSeek".into(),
                type_id: crate::conversation::RuntimeKind::DeepSeek,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    ("binary".into(), binary.to_string_lossy().into_owned()),
                    ("nodeBinary".into(), "/usr/bin/python3".into()),
                    (
                        "agentDir".into(),
                        root.join("native").to_string_lossy().into_owned(),
                    ),
                ]),
            },
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: home.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let Response::CreateConversation(result) = app
        .execute(
            view(),
            Command::CreateConversation {
                runtime_id: "synthetic-deepseek".into(),
                cwd: None,
                temporary: false,
                project: None,
                selection: None,
            },
        )
        .unwrap()
    else {
        panic!("creation response")
    };
    let directory = home.join("Documents/Velune");
    assert!(directory.is_dir(), "projectless directory is prepared");
    let snapshot = result.snapshot.unwrap();
    assert_eq!(snapshot.conversation.runtime_id, "synthetic-deepseek");
    assert_eq!(
        snapshot.conversation.cwd.as_deref(),
        Some(directory.to_string_lossy().as_ref())
    );
    let wire = fs::read_to_string(root.join("wire.jsonl")).unwrap();
    assert_eq!(wire.matches("\"session/new\"").count(), 1, "{wire}");
    app.close(true).unwrap();
}

#[test]
fn pi_creation_starts_on_the_worker_and_keeps_the_owner_responsive() {
    let root = TempRoot::new("pi-create");
    velune_test_support::write_pi_fixture(&root, "none", false);
    fs::write(
        root.join("pi_rpc.mjs"),
        r#"
import json,pathlib,sys,time
if '--validate' in sys.argv: sys.exit(0)
root=pathlib.Path(sys.argv[sys.argv.index('--session-dir')+1])
assert '--session' not in sys.argv
(root/'launch').write_text(json.dumps(sys.argv))
reserved=str(root/'created.jsonl')
def emit(value): print(json.dumps(value),flush=True)
for line in sys.stdin:
 r=json.loads(line); command=r['type']; data={}
 with (root/'create-wire').open('a') as log: log.write(command+'\n')
 if command=='get_state':
  (root/'entered-1').touch()
  while not (root/'release-1').exists(): time.sleep(.005)
  data={'model':{'provider':'synthetic','id':'synthetic-pi','reasoning':False}}
 elif command=='prompt' and r.get('message','').startswith('/velune-projection-sync '):
  emit({'type':'extension_ui_request','method':'setStatus','statusKey':'velune.session-metadata','statusText':json.dumps({'requestId':r['id'],'snapshotVersion':1,'messages':[],'messageIds':[],'identityConfirmations':[],'sessionFile':reserved,'name':None,'cwd':str(root)})})
  data={'disposition':'handled'}
 emit({'type':'response','id':r.get('id'),'command':command,'success':True,'data':data})
"#,
    )
    .unwrap();
    let app = ApplicationService::open(Options {
        home_directory: root.join("app"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    app.execute(
        ClientViewId("creator".into()),
        Command::UpsertRuntime {
            runtime: crate::config::RuntimeInstance {
                enabled: true,
                id: "synthetic".into(),
                name: "Synthetic Pi".into(),
                type_id: crate::conversation::RuntimeKind::Pi,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    (
                        "binary".into(),
                        root.join("pi").to_string_lossy().into_owned(),
                    ),
                    (
                        "nodeBinary".into(),
                        root.join("node").to_string_lossy().into_owned(),
                    ),
                    ("agentDir".into(), root.to_string_lossy().into_owned()),
                    ("sessionDir".into(), root.to_string_lossy().into_owned()),
                ]),
            },
        },
    )
    .unwrap();
    let created = request_later(
        &app,
        "creator",
        Command::CreateConversation {
            runtime_id: "synthetic".into(),
            cwd: Some(root.to_string_lossy().into_owned()),
            temporary: false,
            project: None,
            selection: None,
        },
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    while !root.join("entered-1").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "Pi readiness never started"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_read_before_release(&app);
    assert!(matches!(created.try_recv(), Err(mpsc::TryRecvError::Empty)));
    fs::write(root.join("release-1"), []).unwrap();
    let Response::CreateConversation(result) = created
        .recv_timeout(Duration::from_secs(6))
        .unwrap()
        .unwrap()
    else {
        panic!("creation response")
    };
    let snapshot = result.snapshot.unwrap();
    assert_eq!(
        snapshot.conversation.id,
        format!("synthetic:{}", root.join("created.jsonl").display())
    );
    assert_eq!(
        snapshot.conversation.cwd.as_deref(),
        Some(root.to_string_lossy().as_ref())
    );
    let wire = fs::read_to_string(root.join("create-wire")).unwrap();
    assert_eq!(wire.matches("get_state").count(), 1, "{wire}");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match app.close(true) {
            Ok(()) => break,
            Err(error) if error.code == "busy" && std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("Pi cleanup did not finish: {error}"),
        }
    }
}

#[test]
fn codex_uri_resolves_a_live_thread_before_native_index_repair() {
    let fixture = Fixture::codex();
    let native_id = "00000000-0000-7000-8000-000000000019";
    let binary = fixture.0.join("codex");
    let original = fs::read_to_string(&binary).unwrap();
    fs::write(
        &binary,
        original
            .replace("created-thread", native_id)
            .replace(
                "    elif method == 'thread/start':",
                "    elif method == 'thread/list':\n        time.sleep(5)\n        result = {'data': [], 'nextCursor': None}\n    elif method == 'thread/start':",
            ),
    )
    .unwrap();
    fs::write(fixture.0.join("release-1"), []).unwrap();
    let app = open_control_service(&fixture);
    let runtime_id = "uri-live-codex";
    let id = created_codex(&app, &fixture, runtime_id, native_selection());
    let reply = request_later(
        &app,
        "uri-reader",
        Command::ResolveAgentUri {
            uri: format!("agents://codex/{native_id}"),
            runtime_id: Some(runtime_id.into()),
        },
    );
    let Response::ResolveAgentUri(result) = reply
        .recv_timeout(Duration::from_secs(2))
        .expect("live URI should not wait for native thread/list")
        .unwrap()
    else {
        panic!("expected resolved link");
    };
    assert!(result.failures.is_empty());
    assert_eq!(result.conversations.len(), 1);
    assert_eq!(result.conversations[0].conversation.id, id);
    app.close(true).unwrap();
}
