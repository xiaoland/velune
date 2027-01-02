use super::*;

fn drain_until(core: &mut CoreRuntime, ready: impl Fn(&CoreRuntime) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        core.drain_runtime().unwrap();
        if ready(core) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Pi maintenance did not reach the expected confirmed state"
        );
        std::thread::yield_now();
    }
}

#[test]
fn pi_compaction_keeps_the_existing_turn_failed_pause() {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!(
        "velune-maintenance-queue-{:x}",
        u64::from_le_bytes(nonce)
    ));
    std::fs::create_dir(&root).unwrap();
    let helper = root.join("rpc.py");
    std::fs::write(&helper, r#"
import json, pathlib, sys, threading, time
root = pathlib.Path(__file__).parent
history = {'messages':[{'id':'source-user','role':'user','content':'source history'}]}
lock = threading.Lock()
def emit(value):
    with lock:
        print(json.dumps(value), flush=True)
def complete(request):
    while not (root / 'release').exists(): time.sleep(.005)
    emit({'type':'compaction_end','aborted':False,'result':{}})
    emit({'type':'response','id':request['id'],'command':'compact','success':True,'data':{}})
for line in sys.stdin:
    request = json.loads(line)
    command = request['type']
    data = {}
    if command == 'compact':
        emit({'type':'compaction_start'})
        threading.Thread(target=complete, args=(request,), daemon=True).start()
        continue
    if command == 'get_commands': data = {'commands':[]}
    elif command == 'prompt':
        if request.get('message','').startswith('/velune-projection-sync '):
            token = request['message'].split(' ',1)[1]
            assert token == request['id']
            messages = history['messages']
            emit({'type':'extension_ui_request','method':'setStatus','statusKey':'velune.session-metadata',
                  'statusText':json.dumps({'requestId':token,'snapshotVersion':1,'messages':messages,
                      'messageIds':[m['id'] for m in messages],'identityConfirmations':[],
                      'sessionFile':str(root/'session.jsonl'),'name':'Synthetic','cwd':str(root)})})
        else:
            with (root / 'sent').open('a') as output:
                output.write(request['message'] + '\n')
        data = {'disposition':'handled'}
    elif command == 'get_messages': data = history
    emit({'type':'response','id':request['id'],'command':command,'success':True,'data':data})
"#).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut application.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "pi".into(),
        name: "Synthetic Pi".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: String::new(),
        settings: Default::default(),
    }];
    let config: PiConfig = serde_json::from_value(json!({
        "execution":{"kind":"local"}, "os_home":root,
        "binary":"/usr/bin/python3", "node_binary":"/usr/bin/python3", "rpc_entry":helper,
    }))
    .unwrap();
    let client = pi::Client::spawn(config.clone()).unwrap();
    let conversation_id = format!("pi:{}", root.join("session.jsonl").display());
    let mut projection = PiProjection::new(ConversationSummary {
        initiator: None,
        native_read_state: None,
        id: conversation_id.clone(),
        runtime_id: "pi".into(),
        title: crate::conversation::ConversationTitle::Untitled,
        cwd: Some(root.to_string_lossy().into_owned()),
        created_at_unix_ms: None,
        updated_at_unix_ms: None,
        native_activity: None,
        content_version: None,
        can_rename: false,
        can_delete: false,
        parent_conversation_id: None,
        fork_parent_id: None,
    });
    projection.snapshot.as_mut().unwrap().messages = serde_json::from_value(json!([
            {"id":"source-user","role":"user","completed":true,"blocks":[{"kind":"text","text":"source history"}]}
        ])).unwrap();
    let mut session = pi::PiSession::new(config);
    session.start(client, projection);
    core.session.install_execution(
        ActiveState::Pi(Box::new(session)),
        execution::SessionExecution::native(
            core.resolve_runtime_address("pi")
                .configured_instance()
                .unwrap()
                .clone(),
        ),
    );
    core.session.model_selection = Some(None);
    assert!(
        core.session.work_pending(),
        "startup discovery is not settled"
    );
    drain_until(core, |core| !core.session.work_pending());
    assert_eq!(
        core.native_snapshot().unwrap().messages[0].id,
        "source-user"
    );
    core.session.send_queue.paused = Some(QueuePause::TurnFailed);
    core.compact_conversation("pi", None).unwrap();
    core.send_queue(
        &conversation_id,
        SendQueueOperation::Add {
            source_runtime_id: "pi".into(),
            target_runtime_id: "pi".into(),
            selection: None,
            turn: ComposedTurn {
                ignore_daily_limit: false,
                text: "queued after maintenance".into(),
                attachments: vec![],
                effort: None,
                permission_mode: None,
            },
        },
    )
    .unwrap();
    std::fs::write(root.join("release"), "release").unwrap();
    drain_until(core, |core| !core.session.compacting);
    assert_eq!(core.session.send_queue.turns.len(), 1);
    assert!(!root.join("sent").exists());
    assert_eq!(core.session.send_queue.paused, Some(QueuePause::TurnFailed));
    core.shutdown_active().unwrap();
    application.close_stopping_work().unwrap();
    drop(application);
    std::fs::remove_dir_all(root).unwrap();
}
