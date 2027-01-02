use super::*;

#[cfg(unix)]
#[test]
fn slow_list_refresh_shares_scan_without_blocking_activity() {
    let fixture = Fixture::new();
    let script = fixture.0.join("agent.py");
    let gate = fixture.0.join("hold-list");
    let reads = fixture.0.join("list-reads");
    fs::write(
        &script,
        r#"
import json, pathlib, sys, time
root = pathlib.Path(sys.argv[1])
for line in sys.stdin:
    message = json.loads(line)
    if message['method'] == 'initialize':
        value = {'protocolVersion':1, 'agentCapabilities':{'sessionCapabilities':{'list':{}}}}
    elif message['method'] == 'session/list':
        with (root / 'list-reads').open('a') as reads: reads.write('list\n')
        while (root / 'hold-list').exists(): time.sleep(.01)
        value = {'sessions':[{'sessionId':sys.argv[2], 'cwd':str(root), 'title':'Synthetic'}]}
    else:
        value = {}
    if 'id' in message:
        print(json.dumps({'jsonrpc':'2.0', 'id':message['id'], 'result':value}), flush=True)
"#,
    )
    .unwrap();
    let app = fixture.open();
    let configure = |session: &str| Command::UpsertAcpRuntime {
        runtime: serde_json::from_value(serde_json::json!({
            "id":"synthetic", "name":"Synthetic", "enabled":true,
            "typeId":"acp-v1", "gatewayId":"default", "settings":{"binary":"/usr/bin/python3"}
        }))
        .unwrap(),
        execution: crate::RuntimeExecution {
            home: crate::RuntimeHome::Existing {
                path: fixture.0.to_string_lossy().into_owned(),
            },
            ..Default::default()
        },
        launch: crate::AcpLaunch {
            args: vec![
                script.to_string_lossy().into_owned(),
                fixture.0.to_string_lossy().into_owned(),
                session.into(),
            ],
            environment: Default::default(),
        },
    };
    app.execute(ClientViewId("local".into()), configure("thread"))
        .unwrap();
    fs::write(&reads, "").unwrap();
    fs::write(&gate, "hold").unwrap();
    let send = |view: &str, remote: bool, command: Command| {
        let (reply, response) = mpsc::channel();
        app.sender
            .send(Job::Execute(CommandRequest {
                view: if remote {
                    ClientView::Isolated(ClientViewId(view.into()))
                } else {
                    ClientView::Primary(ClientViewId(view.into()))
                },
                context: remote.then(ExecutionContext::default),
                command: Box::new(command),
                cancellation: None,
                queued_at: Instant::now(),
                history_completion: app.sender.clone(),
                dispatch: tracing::dispatcher::get_default(Clone::clone),
                span: tracing::Span::none(),
                reply: reply.into(),
            }))
            .unwrap();
        response
    };
    let wait_for_scan = || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while fs::metadata(&reads).unwrap().len() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        fs::metadata(&reads).unwrap().len() > 0
    };
    let local_list = send("local", false, Command::ReadConfiguration);
    let scan_started = wait_for_scan();
    let remote_list = send("remote", true, Command::ReadConfiguration);
    let activity = send(
        "remote",
        true,
        Command::ReadConversationActivity { since: 0 },
    );
    let prompt = activity.recv_timeout(Duration::from_secs(2));
    fs::remove_file(&gate).unwrap();
    assert!(scan_started, "ACP listing did not enter the gated read");
    assert!(matches!(
        prompt.unwrap().unwrap().response,
        Response::ReadConversationActivity(_)
    ));
    let read_list = |result: mpsc::Receiver<Result<ApplicationReply, Failure>>| {
        let reply = result
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        let Response::ReadConfiguration(value) = reply.response else {
            panic!("expected list response");
        };
        (reply.revision, value)
    };
    for result in [local_list, remote_list] {
        let (_, value) = read_list(result);
        assert!(
            value
                .conversations
                .iter()
                .any(|row| row.native_id == "thread")
        );
        let runtime = value
            .runtime_instances
            .iter()
            .find(|runtime| runtime.id == "synthetic")
            .unwrap();
        assert!(!runtime.settings.contains_key("acpLaunch"));
    }
    assert_eq!(fs::read_to_string(&reads).unwrap().lines().count(), 1);

    fs::write(&reads, "").unwrap();
    fs::write(&gate, "hold").unwrap();
    let list = send("local", false, Command::ReadConfiguration);
    let scan_started = wait_for_scan();
    let preview = send("remote", true, Command::ReadIndexedConversationDirectory)
        .recv_timeout(Duration::from_secs(2));
    let updated =
        send("local", false, configure("replacement")).recv_timeout(Duration::from_secs(2));
    fs::remove_file(&gate).unwrap();
    assert!(scan_started);
    let Response::ReadIndexedConversationDirectory(crate::IndexedDirectory::Complete {
        snapshot: preview,
    }) = preview.unwrap().unwrap().response
    else {
        panic!("a slow refresh must still show the installed directory");
    };
    assert!(
        preview
            .conversations
            .iter()
            .any(|row| row.native_id == "thread")
    );
    let (revision, value) = read_list(list);
    assert_eq!(revision, updated.unwrap().unwrap().revision);
    assert_eq!(value.conversations.len(), 1);
    assert_eq!(value.conversations[0].native_id, "replacement");
    assert_eq!(fs::read_to_string(reads).unwrap().lines().count(), 2);
    app.close(false).unwrap();
}

#[cfg(unix)]
#[test]
fn an_acp_agent_awaiting_sign_in_is_not_restarted_by_every_list() {
    let fixture = Fixture::new();
    let script = fixture.0.join("agent.py");
    let starts = fixture.0.join("starts");
    fs::write(
            &script,
            r#"
import json, pathlib, sys
root = pathlib.Path(sys.argv[1])
with (root / 'starts').open('a') as starts: starts.write(sys.argv[2] + '\n')
for line in sys.stdin:
    message = json.loads(line)
    if 'id' not in message: continue
    if message['method'] == 'initialize':
        reply = {'result':{'protocolVersion':1, 'agentCapabilities':{'sessionCapabilities':{'list':{}}}}}
    elif message['method'] == 'session/list':
        reply = {'error':{'code':-32000, 'message':'Authentication required'}}
    else:
        reply = {'result':{}}
    print(json.dumps({'jsonrpc':'2.0', 'id':message['id'], **reply}), flush=True)
"#,
        )
        .unwrap();
    let app = fixture.open();
    let view = || ClientViewId("local".into());
    let configure = |variant: &str| Command::UpsertAcpRuntime {
        runtime: serde_json::from_value(serde_json::json!({
            "id":"synthetic", "name":"Synthetic", "enabled":true,
            "typeId":"acp-v1", "gatewayId":"default", "settings":{"binary":"/usr/bin/python3"}
        }))
        .unwrap(),
        execution: crate::RuntimeExecution {
            home: crate::RuntimeHome::Existing {
                path: fixture.0.to_string_lossy().into_owned(),
            },
            ..Default::default()
        },
        launch: crate::AcpLaunch {
            args: vec![
                script.to_string_lossy().into_owned(),
                fixture.0.to_string_lossy().into_owned(),
                variant.into(),
            ],
            environment: Default::default(),
        },
    };
    app.execute(view(), configure("first")).unwrap();
    let list = || {
        let Ok(Response::ReadConfiguration(value)) =
            app.execute(view(), Command::ReadConfiguration)
        else {
            panic!("expected list response");
        };
        value
    };
    let started = || {
        fs::read_to_string(&starts)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let refused = |value: &crate::ConfigurationSnapshot| {
        value.history_failures.iter().any(|failure| {
            failure.runtime_id == "synthetic"
                && failure.failure.message.contains("Authentication required")
        })
    };
    assert!(refused(&list()));
    let first = started();
    assert!(first >= 1);
    for _ in 0..3 {
        assert!(refused(&list()));
    }
    assert_eq!(started(), first);
    app.execute(view(), configure("second")).unwrap();
    assert!(refused(&list()));
    assert!(started() > first);
    app.close(false).unwrap();
}

#[cfg(unix)]
#[test]
fn slow_cold_history_does_not_hold_owner_and_more_than_eight_tabs_reuse_history() {
    let fixture = Fixture::new();
    let script = fixture.0.join("agent.py");
    let gate = fixture.0.join("hold-s0");
    let started = fixture.0.join("started-s0");
    let loads = fixture.0.join("loads");
    fs::write(&script, r#"
import json, pathlib, sys, time
root = pathlib.Path(sys.argv[1])
def emit(value): print(json.dumps({'jsonrpc':'2.0', **value}), flush=True)
for line in sys.stdin:
    msg = json.loads(line); method = msg.get('method'); req = msg.get('id')
    if method == 'initialize':
        value = {'protocolVersion':1, 'agentCapabilities':{'loadSession':True, 'sessionCapabilities':{'list':{}}}}
    elif method == 'session/list':
        value = {'sessions':[{'sessionId':f's{i}', 'cwd':str(root), 'title':f'S{i}'} for i in range(11)]}
    elif method == 'session/load':
        sid = msg['params']['sessionId']
        with (root / 'loads').open('a') as f: f.write(sid + '\n')
        if sid == 's0' and (root / 'hold-s0').exists():
            (root / 'started-s0').touch()
            while (root / 'hold-s0').exists(): time.sleep(.01)
        value = {}
    else: value = {}
    if req is not None: emit({'id':req, 'result':value})
"#).unwrap();
    let app = fixture.open();
    app.execute(
        ClientViewId("local".into()),
        Command::UpsertAcpRuntime {
            runtime: serde_json::from_value(serde_json::json!({
                "id":"synthetic", "name":"Synthetic", "enabled":true,
                "typeId":"acp-v1", "gatewayId":"default", "settings":{"binary":"/usr/bin/python3"}
            }))
            .unwrap(),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: fixture.0.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
            launch: crate::AcpLaunch {
                args: vec![
                    script.to_string_lossy().into_owned(),
                    fixture.0.to_string_lossy().into_owned(),
                ],
                environment: Default::default(),
            },
        },
    )
    .unwrap();
    fs::write(&gate, "hold").unwrap();
    let read = {
        let app = app.clone();
        std::thread::spawn(move || {
            app.execute_checked(
                ClientViewId("tab-0".into()),
                ExecutionContext::default(),
                Command::ReadConversation {
                    runtime_id: "synthetic".into(),
                    conversation_id: "synthetic:s0".into(),
                },
            )
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !started.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        started.exists(),
        "cold history did not reach the synthetic delay"
    );
    let (reply, result) = mpsc::channel();
    let config_read = {
        let app = app.clone();
        std::thread::spawn(move || {
            let value = app.execute(
                ClientViewId("another-tab".into()),
                Command::ReadConfiguration,
            );
            let _ = reply.send(value);
        })
    };
    let owner_response = result.recv_timeout(Duration::from_secs(2));
    fs::remove_file(&gate).unwrap();
    assert!(
        owner_response.is_ok(),
        "unrelated owner request stalled behind history IO"
    );
    let Response::ReadConversation(crate::SnapshotResult {
        snapshot: Some(snapshot),
        composer_target_basis: Some(basis),
        ..
    }) = read.join().unwrap().unwrap().response
    else {
        panic!("remote cold open must return the execution basis with its transcript")
    };
    assert_eq!(
        basis.request.conversation_id.as_deref(),
        Some(snapshot.conversation.id.as_str())
    );
    assert_eq!(basis.default_runtime_id, snapshot.context_runtime_id);
    let Response::ReadComposerTargetBasis(separate) = app
        .execute_checked(
            ClientViewId("tab-0".into()),
            ExecutionContext::default(),
            Command::ReadComposerTargetBasis {
                request: basis.request.clone(),
                choices: None,
            },
        )
        .unwrap()
        .response
    else {
        panic!("standalone execution basis")
    };
    assert_eq!(
        serde_json::to_value(basis).unwrap(),
        serde_json::to_value(separate).unwrap()
    );
    config_read.join().unwrap();
    assert!(matches!(
        app.execute(
            ClientViewId("tab-0".into()),
            Command::SetObservedConversations {
                conversations: vec![velune_application_api::ObservedConversation {
                    runtime_id: "synthetic".into(),
                    conversation_id: "synthetic:s0".into(),
                }],
            },
        )
        .unwrap(),
        Response::SetObservedConversations
    ));
    for index in 1..11 {
        let response = app
            .execute(
                ClientViewId(format!("tab-{index}")),
                Command::ReadConversation {
                    runtime_id: "synthetic".into(),
                    conversation_id: format!("synthetic:s{index}"),
                },
            )
            .unwrap();
        assert!(matches!(response, Response::ReadConversation(_)));
    }
    let before = fs::read_to_string(&loads).unwrap().lines().count();
    assert_eq!(before, 11);
    app.execute(
        ClientViewId("tab-0".into()),
        Command::ReadSnapshotUpdate {
            runtime_id: "synthetic".into(),
            conversation_id: "synthetic:s0".into(),
            since: crate::TranscriptCursor {
                generation: 0,
                sequence: 0,
            },
        },
    )
    .unwrap();
    let after = fs::read_to_string(&loads).unwrap().lines().count();
    assert_eq!(
        after, before,
        "an observed history projection was reloaded after eight other tabs"
    );
    app.close(false).unwrap();
}
