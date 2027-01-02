use super::*;
use crate::conversation::ConversationSnapshot;
use axum::{
    Json, Router,
    http::{HeaderMap, Uri},
};
use std::{os::unix::fs::PermissionsExt, sync::Mutex, time::Duration};

mod shutdown;

pub(in crate::local) fn provider(id: &str, endpoint: &str) -> crate::ProviderDraft {
    crate::ProviderDraft {
        id: id.into(),
        name: id.into(),
        protocol: Protocol::Responses,
        endpoint: endpoint.into(),
        execution_backend: crate::config::ExecutionBackend::Http,
        request_profile: crate::config::RequestProfile::Native,
        codex_client_version: None,
        authentication_source: crate::ProviderAuthenticationSource::ApiKey,
        quota_source: crate::config::ProviderQuotaSource::None,
        models: vec![velune_application_api::ProviderModel {
            record_key: id.into(),
            provider_model_id: "shared-model-name".into(),
            nickname: id.into(),
            icon: None,
            context_window: Some(8192),
            max_output_tokens: Some(1024),
            reasoning_levels: None,
            request_parameters: None,
        }],
        budget: None,
        quota_limits: Vec::new(),
        enabled: true,
    }
}

pub(in crate::local) fn save(core: &mut CoreRuntime, draft: crate::ProviderDraft, key: &str) {
    core.save_provider(
        "default".into(),
        draft,
        crate::AuthenticationEdit::SetApiKey { value: key.into() },
        None,
    )
    .unwrap();
}

pub(in crate::local) fn snapshot(id: &str) -> ConversationSnapshot {
    PiProjection::new(ConversationSummary {
        initiator: None,
        native_read_state: None,
        id: id.into(),
        runtime_id: "pi".into(),
        title: velune_conversation::ConversationTitle::Untitled,
        created_at_unix_ms: None,
        updated_at_unix_ms: None,
        cwd: None,
        native_activity: None,
        content_version: None,
        can_rename: false,
        can_delete: false,
        parent_conversation_id: None,
        fork_parent_id: None,
    })
    .snapshot
    .unwrap()
}

const PI_EXECUTION_PEER: &str = r#"#!/usr/bin/python3
import json, pathlib, sys, threading
root = pathlib.Path(__file__).resolve().parent
if '--validate' in sys.argv:
    sys.exit(0)
if '--version' in sys.argv:
    print('1.4.0')
    sys.exit(0)
mode = (root / 'mode').read_text()
session_file = root / 'session.jsonl'
if mode == 'create':
    if '--session' in sys.argv:
        session_file = pathlib.Path(sys.argv[sys.argv.index('--session') + 1])
    with (root / 'launches').open('a') as out:
        out.write(str(session_file) + '\n')
history_file = root / 'messages.json'
messages = json.loads(history_file.read_text()) if history_file.exists() else []
release = threading.Event()
output = threading.Lock()

def emit(value):
    with output:
        print(json.dumps(value), flush=True)

def message(value):
    messages.append(value)
    history_file.write_text(json.dumps(messages))
    emit({'type':'message_start', 'message':value})
    emit({'type':'message_end', 'message':value})

def finish(number):
    if number == 1:
        while not (root / 'release').exists() and not release.wait(.01):
            pass
    reason = {'failed':'error', 'stopped':'aborted'}.get(mode, 'stop') if number == 1 else 'stop'
    message({'id':f'reply-{number}', 'role':'assistant', 'stopReason':reason,
             'errorMessage':'synthetic model failure' if reason == 'error' else None,
             'content':[{'type':'text', 'text':f'reply {number}'}]})
    emit({'type':'agent_settled', 'aborted':reason == 'aborted'})

for line in sys.stdin:
    request = json.loads(line)
    command, identity = request['type'], request['id']
    data = {}
    if command == 'get_state':
        data = {'nativeSession': {'sessionFile':str(session_file)}}
        if mode == 'create':
            data['model'] = {'provider':'synthetic-native', 'id':'shared-model-name', 'reasoning':True}
    elif command == 'set_thinking_level':
        with (root / 'effort-wire').open('a') as out:
            out.write(request['level'] + '\n')
    elif command == 'get_commands':
        data = {'commands':[]}
    elif command == 'get_messages':
        data = {'messages':messages}
    elif command == 'set_model':
        data = {'provider':request['provider'], 'id':request['modelId']}
    elif command == 'new_session':
        session_file = root / 'replacement-session.jsonl'
        messages.clear()
        (root / 'new-session').touch()
    elif command == 'prompt':
        text = request['message']
        if text.startswith('/velune-projection-sync '):
            emit({'type':'extension_ui_request', 'method':'setStatus',
                  'statusKey':'velune.session-metadata',
                  'statusText':json.dumps({'requestId':identity, 'snapshotVersion':1,
                      'messages':messages, 'messageIds':[m['id'] for m in messages],
                      'identityConfirmations':[], 'sessionFile':str(session_file),
                      'name':'Synthetic Pi queue', 'cwd':str(root)})})
            data = {'disposition':'handled'}
        elif text.startswith('/velune-background-work '):
            frame = {'version':1, 'kind':'snapshot', 'parentSessionFile':str(session_file),
                     'tasks':[]}
            emit({'type':'extension_ui_request', 'method':'setStatus',
                  'statusKey':'velune.background-work-v1', 'statusText':json.dumps(frame)})
            data = {'disposition':'handled'}
        else:
            wire = root / 'wire'
            with wire.open('a') as out:
                out.write(text + '\n')
            if mode == 'retire-held':
                continue
            if mode == 'retire-accepted':
                emit({'type':'response', 'id':identity, 'command':command, 'success':True,
                      'data':{'disposition':'handled'}})
                continue
            number = len(wire.read_text().splitlines())
            emit({'type':'agent_start'})
            if mode == 'create':
                with session_file.open('a') as out:
                    out.write(text + '\n')
            message({'id':f'user-{number}', 'role':'user', 'content':text})
            data = {'disposition':'started'}
            # The immediate-first-send fixture measures identity and routing.
            # Publish acceptance before the released model can finish.
            emit({'type':'response', 'id':identity, 'command':command, 'success':True, 'data':data})
            threading.Thread(target=finish, args=(number,), daemon=True).start()
            continue
    elif command == 'abort':
        release.set()
    emit({'type':'response', 'id':identity, 'command':command, 'success':True, 'data':data})
if (root / 'hold-cleanup').exists():
    (root / 'cleanup-entered').touch()
    while not (root / 'release-cleanup').exists():
        __import__('time').sleep(.005)

"#;

pub(in crate::local) fn pi_execution_fixture(mode: &str) -> (PathBuf, crate::Application) {
    let root =
        std::env::temp_dir().join(format!("velune-pi-execution-{}", crate::new_record_key()));
    fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    fs::write(root.join("mode"), mode).unwrap();
    let cli = root.join("pi");
    fs::write(&cli, PI_EXECUTION_PEER).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let node = root.join("node");
    fs::write(
        &node,
        r#"#!/usr/bin/python3
import json, os, sys
if sys.argv[1] == '--input-type=module':
    print(json.dumps({'binary':sys.argv[-1]}))
else:
    os.execv(sys.executable, [sys.executable, *sys.argv[1:]])
"#,
    )
    .unwrap();
    fs::set_permissions(&node, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.join("pi_rpc.mjs"), PI_EXECUTION_PEER).unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    app.runtime
        .upsert_runtime_with_execution(
            RuntimeInstance {
                enabled: true,
                id: "pi".into(),
                name: "Synthetic Pi".into(),
                type_id: RuntimeKind::Pi,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    ("binary".into(), cli.display().to_string()),
                    ("nodeBinary".into(), node.display().to_string()),
                    ("agentDir".into(), root.join("agent").display().to_string()),
                ]),
            },
            crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: root.display().to_string(),
                },
                ..Default::default()
            },
        )
        .unwrap();
    (root, app)
}

#[test]
fn pi_resume_publishes_existing_transcript_before_another_native_sync() {
    let root = std::env::temp_dir().join(format!("velune-pi-resume-{}", crate::new_record_key()));
    fs::create_dir(&root).unwrap();
    let helper = root.join("rpc.py");
    fs::write(
        &helper,
        r#"
import json, pathlib, sys
def emit(record): print(json.dumps(record), flush=True)
session = sys.argv[sys.argv.index('--session') + 1]
for line in sys.stdin:
    request = json.loads(line)
    command, request_id = request['type'], request['id']
    data = {}
    if command == 'prompt':
        assert request['message'].startswith('/velune-projection-sync ')
        old = {'id':'pi:session:old:0','role':'user','content':'synthetic earlier prompt'}
        frame = {'requestId':request_id, 'snapshotVersion':1, 'sessionFile':session,
                 'messages':[old], 'messageIds':[old['id']], 'identityConfirmations':[]}
        emit({'type':'extension_ui_request','method':'setStatus',
              'statusKey':'velune.session-metadata','statusText':json.dumps(frame)})
        data = {'disposition':'handled'}
    emit({'type':'response','id':request_id,'command':command,'success':True,'data':data})
"#,
    )
    .unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.runtime_instances.push(RuntimeInstance {
        enabled: true,
        id: "pi".into(),
        name: "Synthetic Pi".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: "default".into(),
        settings: Default::default(),
    });
    let config: PiConfig = serde_json::from_value(json!({
        "execution":{"kind":"local"}, "os_home":root,
        "binary":"/usr/bin/python3", "node_binary":"/usr/bin/python3", "rpc_entry":helper,
    }))
    .unwrap();
    core.session.install_execution(
        ActiveState::Pi(Box::new(pi::PiSession::new(config))),
        SessionExecution::native(
            core.resolve_runtime_address("pi")
                .configured_instance()
                .unwrap()
                .clone(),
        ),
    );
    let id = format!("pi:{}", root.join("existing.jsonl").display());
    let mut source = PiProjection::new(snapshot(&id).conversation);
    source.replace_history(&json!({"messages":[
        {"id":"pi:session:old:0","role":"user","content":"synthetic earlier prompt"}
    ]}));
    let source = source.snapshot.unwrap();
    core.start_pi_for_session(None, Some(&source), None)
        .unwrap();
    assert!(core.session.projected().unwrap().messages.is_empty());
    core.retain_resume_history(source.clone());
    let live = core.native_snapshot().expect("started Pi view");
    assert_eq!(live.conversation.id, source.conversation.id);
    assert_eq!(live.messages, source.messages);
    assert!(
        !core
            .session
            .pi()
            .unwrap()
            .projection()
            .unwrap()
            .history_synchronized()
    );
    core.shutdown_active().unwrap();
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

async fn send(endpoint: &str, token: &str, model: &str) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{endpoint}/responses"))
        .bearer_auth(token)
        .timeout(Duration::from_secs(5))
        .json(&json!({"model":model, "input":"synthetic"}))
        .send()
        .await
        .unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn edits_preserve_running_snapshot_and_isolate_later_executions() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let admitted = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let captured = requests.clone();
    let arrived = admitted.clone();
    let released = release.clone();
    let upstream = Router::new().fallback(
        move |uri: Uri, headers: HeaderMap, Json(body): Json<Value>| {
            let captured = captured.clone();
            let arrived = arrived.clone();
            let released = released.clone();
            async move {
                let first = {
                    let mut requests = captured.lock().unwrap();
                    requests.push((
                        uri.path().to_owned(),
                        headers["authorization"].to_str().unwrap().to_owned(),
                        body["model"].clone(),
                    ));
                    requests.len() == 1
                };
                if first {
                    arrived.notify_one();
                    released.notified().await;
                }
                Json(json!({
                    "id":"synthetic", "object":"response", "status":"completed", "output":[]
                }))
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let root = std::env::temp_dir().join(format!(
        "velune-gateway-execution-{}",
        crate::new_record_key()
    ));
    fs::create_dir(&root).unwrap();
    let helper = r#"#!/usr/bin/python3
import json, sys
if '--validate' in sys.argv:
    sys.exit(0)
if '--version' in sys.argv:
    print('codex-cli 0.166.0')
    sys.exit(0)
for line in sys.stdin:
    request = json.loads(line)
    if 'id' not in request:
        continue
    if 'method' in request:
        reply = {'id':request['id'], 'result':{}}
    else:
        reply = {'type':'response', 'id':request['id'], 'command':request['type'], 'success':True, 'data':{}}
    print(json.dumps(reply), flush=True)
"#;
    fs::write(root.join("pi_rpc.mjs"), helper).unwrap();
    let codex = root.join("codex");
    fs::write(&codex, helper).unwrap();
    fs::set_permissions(&codex, fs::Permissions::from_mode(0o700)).unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut app.runtime;
    for (id, kind, binary) in [
        ("pi", RuntimeKind::Pi, Path::new("/synthetic/pi")),
        ("codex", RuntimeKind::Codex166, codex.as_path()),
    ] {
        core.upsert_runtime_with_execution(
            RuntimeInstance {
                enabled: true,
                id: id.into(),
                name: id.into(),
                type_id: kind,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    ("binary".into(), binary.to_string_lossy().into_owned()),
                    ("nodeBinary".into(), "/usr/bin/python3".into()),
                    (
                        "agentDir".into(),
                        root.join(id).to_string_lossy().into_owned(),
                    ),
                ]),
            },
            crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: root.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        )
        .unwrap();
    }
    save(core, provider("a", &format!("{origin}/old/v1")), "old-key");
    save(core, provider("b", &format!("{origin}/b/v1")), "b-key");
    core.session.active_state = ActiveState::History(Box::new(snapshot("pi:first").into()));
    core.prepare_runtime("pi", "a", None).unwrap();
    assert_eq!(core.session.gateway().unwrap().identity.id, "pi:first");
    let old_gateway = core.session.gateway().unwrap().config().clone();
    let old_alias = old_gateway
        .pi_binding_id("a", old_gateway.authentication_revision("a"))
        .unwrap();
    let runner = core.session.gateway().unwrap().runner();
    let old_endpoint = runner.endpoint().to_owned();
    let old_token = runner.token().to_owned();
    let old_quota = Arc::downgrade(&core.subscription_quota);
    let pi = core.session.pi().unwrap();
    let client = pi::Client::spawn(pi.config().clone()).unwrap();
    let mut projection = PiProjection::new(snapshot("pi:first").conversation);
    projection.apply_event(&json!({"type":"agent_start"}));
    pi.start(client, projection);
    assert!(core.session.executing());
    let endpoint = old_endpoint.clone();
    let token = old_token.clone();
    let alias = old_alias.clone();
    let pending = tokio::spawn(async move { send(&endpoint, &token, &alias).await });
    tokio::time::timeout(Duration::from_secs(5), admitted.notified())
        .await
        .unwrap();
    save(core, provider("a", &format!("{origin}/new/v1")), "new-key");
    assert!(core.session.executing());
    assert!(core.session.configuration_changed);
    let revision = core.gateways[0].authentication_revision("a");
    core.save_provider(
        "default".into(),
        provider("a", &format!("{origin}/kept-key/v1")),
        crate::AuthenticationEdit::Keep,
        None,
    )
    .unwrap();
    assert!(core.gateways[0].authentication_revision("a") > revision);
    let committed = core.gateways.clone();
    fs::create_dir(crate::repository::commit_failure_path(
        &root.join("generic-config.json"),
    ))
    .unwrap();
    assert!(
        core.save_provider(
            "default".into(),
            provider("a", &format!("{origin}/rejected/v1")),
            crate::AuthenticationEdit::Keep,
            None,
        )
        .is_err()
    );
    assert_eq!(core.gateways, committed);
    fs::remove_dir(crate::repository::commit_failure_path(
        &root.join("generic-config.json"),
    ))
    .unwrap();
    assert_eq!(
        core.session.gateway().map(GatewayExecution::config),
        Some(&old_gateway)
    );
    release.notify_one();
    assert_eq!(pending.await.unwrap().status(), 200);
    assert_eq!(
        send(&old_endpoint, &old_token, &old_alias).await.status(),
        200
    );

    core.focus_new();
    core.prepare_runtime("codex", "b", None).unwrap();
    let second_identity = core.session.gateway().unwrap().identity.clone();
    let runner = core.session.gateway().unwrap().runner();
    assert_ne!(runner.endpoint(), old_endpoint);
    assert_eq!(
        send(runner.endpoint(), runner.token(), "shared-model-name")
            .await
            .status(),
        200
    );
    core.focus_new();
    core.prepare_runtime("codex", "a", None).unwrap();
    assert_ne!(core.session.gateway().unwrap().identity, second_identity);
    let runner = core.session.gateway().unwrap().runner();
    assert_eq!(
        send(runner.endpoint(), runner.token(), "shared-model-name")
            .await
            .status(),
        200
    );
    assert_eq!(
        *requests.lock().unwrap(),
        vec![
            (
                "/old/v1/responses".into(),
                "Bearer old-key".into(),
                json!("shared-model-name")
            ),
            (
                "/old/v1/responses".into(),
                "Bearer old-key".into(),
                json!("shared-model-name")
            ),
            (
                "/b/v1/responses".into(),
                "Bearer b-key".into(),
                json!("shared-model-name")
            ),
            (
                "/kept-key/v1/responses".into(),
                "Bearer new-key".into(),
                json!("shared-model-name")
            ),
        ]
    );
    assert!(core.focus_existing("pi:first"));
    core.shutdown_active().unwrap();
    assert!(old_quota.upgrade().is_none());
    let address = url::Url::parse(&old_endpoint)
        .unwrap()
        .socket_addrs(|| None)
        .unwrap()[0];
    assert!(std::net::TcpStream::connect_timeout(&address, Duration::from_secs(1)).is_err());

    let mut runtime = core
        .resolve_runtime_address("codex")
        .configured_instance()
        .unwrap()
        .clone();
    runtime.settings.insert(
        "binary".into(),
        root.join("missing").to_string_lossy().into_owned(),
    );
    core.upsert_runtime(runtime.clone()).unwrap();
    assert!(core.prepare_runtime("codex", "a", None).is_err());
    assert!(core.session.execution().is_none());
    assert!(core.active_instance().is_err());
    runtime
        .settings
        .insert("binary".into(), codex.to_string_lossy().into_owned());
    core.upsert_runtime(runtime).unwrap();
    core.prepare_runtime("codex", "a", None).unwrap();
    core.close_if_idle(
        true,
        std::time::Instant::now() + super::super::reaping::EXIT_REAP_WINDOW,
    )
    .unwrap();
    drop(app);
    server.abort();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn availability_toggles_are_allowed_while_a_provider_login_is_running() {
    let root =
        std::env::temp_dir().join(format!("velune-login-toggle-{}", crate::new_record_key()));
    fs::create_dir(&root).unwrap();
    let binary = root.join("claude-login-stall");
    fs::write(&binary, "#!/bin/sh\nsleep 30\n").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut app.runtime;
    save(core, provider("a", "https://provider.invalid/v1"), "key");
    let login =
        crate::claude_cli::Login::start(root.clone(), binary.display().to_string()).unwrap();
    assert!(login.is_running());
    core.subscription_login = Some(crate::provider_login::Login::Claude(login));

    let mut disabled = provider("a", "https://provider.invalid/v1");
    disabled.enabled = false;
    core.save_provider(
        "default".into(),
        disabled.clone(),
        crate::AuthenticationEdit::Keep,
        None,
    )
    .expect("an availability-only provider toggle must not be rejected by the running login");
    assert!(!core.gateways[0].providers[0].enabled);

    let mut renamed = disabled.clone();
    renamed.name = "renamed while logging in".into();
    let error = core
        .save_provider(
            "default".into(),
            renamed,
            crate::AuthenticationEdit::Keep,
            None,
        )
        .expect_err("other provider edits still wait for the login to finish");
    assert!(error.to_string().contains("请先完成登录"));

    let mut enabled = disabled;
    enabled.enabled = true;
    core.save_provider(
        "default".into(),
        enabled,
        crate::AuthenticationEdit::Keep,
        None,
    )
    .expect("re-enabling is also availability-only");
    assert!(core.gateways[0].providers[0].enabled);
    if let Some(login) = core.subscription_login.as_mut() {
        login.cancel();
    }
    drop(app);
    fs::remove_dir_all(root).unwrap();
}
