use super::*;
use velune_test_support::TempRoot;

fn run(core: &mut CoreRuntime, caller: McpCaller, kind: &str, args: Value) -> Result {
    core.run_mcp(
        caller,
        serde_json::from_value(json!({"type":kind,"arguments":args})).unwrap(),
        None,
        None,
    )
}

#[test]
fn observation_d02_mcp_reports_history_failure_only_inside_the_callers_scope() {
    let root = TempRoot::new("mcp-search-coverage");
    root.write(
        "cohub_history.mjs",
        r#"
import json, sys
request = json.load(sys.stdin)
if request['runtimeId'] == 'offline': sys.exit(1)
if request['operation'] == 'list':
    rows = [] if request.get('archived') else [
        {'id':'healthy:available','runtimeId':'healthy','title':{'source':'native','text':'Available'},'cwd':'/work'}]
    print(json.dumps({'projects':[], 'assignments':{}, 'conversations':rows}))
else:
    print(json.dumps({'summary':None, 'archived':False}))
"#,
    );
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("app"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.bind_mcp_device("test".into());
    core.runtime_instances = ["offline", "healthy"]
        .into_iter()
        .map(|id| RuntimeInstance {
            enabled: true,
            id: id.into(),
            name: id.into(),
            type_id: RuntimeKind::Cohub,
            gateway_id: "default".into(),
            settings: BTreeMap::from([
                ("binary".into(), "/synthetic/cohub".into()),
                ("nodeBinary".into(), "/usr/bin/python3".into()),
            ]),
        })
        .collect();
    let caller = |id: &str| {
        McpCaller::remote(
            "limited".into(),
            Scope::Sessions(BTreeMap::from([(
                id.into(),
                api::SessionAccess {
                    read: true,
                    send: false,
                    stop: false,
                },
            )])),
        )
    };
    let healthy = "healthy:missing";
    assert_eq!(
        run(
            core,
            caller(healthy),
            "find",
            json!({"kind":"conversations"})
        )
        .unwrap()["items"],
        json!([])
    );
    let offline = "offline:missing";
    let target = conversation_ref("test", offline);
    let read =
        || serde_json::from_value(json!({"type":"read","arguments":{"ref":target}})).unwrap();
    let Err(scoped) = core.prepare_mcp_history(&caller(offline), &mut read()) else {
        panic!("unavailable history was accepted for the MCP read");
    };
    let Err(denied) = core.prepare_mcp_history(&caller(healthy), &mut read()) else {
        panic!("a read outside the caller's grant was accepted");
    };
    assert_eq!(denied.code, Code::Unauthorized);
    assert!(denied.details.is_none());
    let directory = run(
        core,
        McpCaller::remote("device".into(), Scope::SessionControl),
        "find",
        json!({"kind":"conversations","filters":{"cwd":"/work"}}),
    );
    assert_eq!(scoped.code, Code::Unavailable);
    let cause = scoped.details.unwrap();
    assert!(cause["code"].is_string());
    assert!(cause["phase"].is_string());
    let directory = directory.unwrap();
    assert_eq!(directory["items"][0]["title"], "Available", "{directory}");
    assert_eq!(directory["partial"], true);
    assert_eq!(
        directory["history_gaps"]["failures"][0]["runtime_id"],
        "offline"
    );
    assert_eq!(
        run(
            core,
            McpCaller::remote("device".into(), Scope::SessionControl),
            "find",
            json!({
                "kind":"conversations","filters":{"runtime_id":"healthy","cwd":"/other"},
            })
        )
        .unwrap()["items"],
        json!([])
    );
}

#[test]
fn schedule_mcp_uses_the_desktop_definition_and_recovers_a_lost_run_receipt() {
    let root = TempRoot::new("mcp-managed-schedules");
    let options = crate::Options {
        home_directory: root.dir("app"),
        resources_directory: root.path().into(),
    };
    let mut app = crate::Application::open(options.clone()).unwrap();
    let runtime = &mut app.runtime;
    runtime.bind_mcp_device("test".into());
    runtime.runtime_instances.push(RuntimeInstance {
        enabled: true,
        id: "codex".into(),
        name: "Synthetic".into(),
        type_id: RuntimeKind::Codex166,
        gateway_id: "default".into(),
        settings: Default::default(),
    });
    let local = |id: &str| {
        McpCaller::local(Caller {
            conversation_id: id.into(),
            title: id.into(),
            runtime_id: "codex".into(),
            cwd: None,
            namespace: None,
        })
    };
    let device = || McpCaller::remote("device".into(), Scope::SessionControl);
    let definition = json!({
        "name":"Daily job","prompt":"synthetic","rrule":"FREQ=DAILY","time_zone":"Asia/Shanghai","enabled":false,
    });
    let created = run(
        runtime,
        local("codex:original"),
        "schedule",
        json!({"action":"create","definition":definition}),
    )
    .unwrap();
    let id = created["schedule_ref"].as_str().unwrap();
    assert_eq!(
        created["target"]["conversation_ref"],
        conversation_ref("test", "codex:original")
    );
    let updated = run(runtime, local("codex:editor"), "schedule", json!({
        "action":"update","schedule_ref":id,"if_revision":created["revision"],"definition":definition,
    })).unwrap();
    assert_eq!(updated["target"], created["target"]);
    assert_eq!(run(runtime, local("codex:editor"), "schedule", json!({
        "action":"update","schedule_ref":id,"if_revision":updated["revision"],"definition":definition,"target":{"kind":"current_conversation"},
    })).unwrap_err().code, Code::InvalidArgument);
    assert_eq!(
        run(
            runtime,
            device(),
            "schedule",
            json!({
                "action":"pause","schedule_ref":id,"if_revision":created["revision"],
            })
        )
        .unwrap_err()
        .code,
        Code::RevisionConflict
    );

    let paused = run(
        runtime,
        device(),
        "schedule",
        json!({
            "action":"pause","schedule_ref":id,"if_revision":updated["revision"],
        }),
    )
    .unwrap();
    let desktop = runtime
        .scheduled_tasks(ScheduledTasksOperation::List)
        .unwrap();
    assert_eq!(desktop.tasks.len(), 1);
    let task = &desktop.tasks[0];
    assert_eq!(task.status, ScheduledTaskStatus::Paused);
    assert_eq!(task.revision.to_string(), paused["revision"]);
    assert!(
        matches!(&task.target, ScheduledTarget::ExistingConversation { conversation_id, .. } if conversation_id == "codex:original")
    );

    let read = run(runtime, device(), "read", json!({"ref":id})).unwrap();
    assert_eq!(read["target"], created["target"]);
    let token = read["submission_token"].as_str().unwrap();
    let request = json!({
        "action":"run_once","schedule_ref":id,"if_revision":paused["revision"],"submission_token":token,
        "idempotency_key":"manual-run",
    });
    let accepted = run(runtime, device(), "schedule", request.clone()).unwrap();
    assert_eq!(
        run(runtime, device(), "schedule", request.clone()).unwrap(),
        accepted
    );
    assert_eq!(runtime.scheduled_tasks.active_runs().unwrap().len(), 1);

    let ledger =
        rusqlite::Connection::open(options.home_directory.join("mcp-ledger.sqlite3")).unwrap();
    ledger
        .execute(
            "UPDATE mcp_receipts SET receipt = NULL WHERE principal = 'device'",
            [],
        )
        .unwrap();
    drop(ledger);
    app.close().unwrap();
    drop(app);
    let mut app = crate::Application::open(options).unwrap();
    let runtime = &mut app.runtime;
    assert_eq!(
        run(runtime, device(), "schedule", request).unwrap(),
        accepted
    );
    let persisted = run(
        runtime,
        device(),
        "read",
        json!({"ref":accepted["run_ref"]}),
    )
    .unwrap();
    assert_eq!(persisted["schedule_ref"], id);
    assert_eq!(runtime.scheduled_tasks.runs().unwrap().len(), 1);
    run(
        runtime,
        device(),
        "schedule",
        json!({
            "action":"delete","schedule_ref":id,"if_revision":paused["revision"],
        }),
    )
    .unwrap();
    assert_eq!(
        run(runtime, device(), "read", json!({"ref":id}))
            .unwrap_err()
            .code,
        Code::NotFound
    );
    assert!(
        run(
            runtime,
            device(),
            "read",
            json!({"ref":accepted["run_ref"]})
        )
        .is_ok()
    );

    let shared = McpCaller::remote("limited".into(), Scope::Sessions(Default::default()));
    assert_eq!(
        run(runtime, shared, "find", json!({"kind":"schedules"}))
            .unwrap_err()
            .code,
        Code::Unauthorized
    );
    app.close().unwrap();
}

#[test]
fn attachment_receipts_follow_the_principal_and_the_exact_granted_conversation() {
    let root = TempRoot::new("mcp-owned-attachments");
    let options = crate::Options {
        home_directory: root.dir("app"),
        resources_directory: root.path().into(),
    };
    let mut app = crate::Application::open(options.clone()).unwrap();
    let runtime = &mut app.runtime;
    runtime.bind_mcp_device("test".into());
    let source = |id| {
        let mut session = Session::default();
        let history: ConversationSnapshot = serde_json::from_value(json!({
            "revision":1,"conversation":{"id":id,"runtimeId":"synthetic","title":{"source":"untitled"}},
            "contextRuntimeId":"synthetic","runState":"idle","messages":[],
            "transcriptItems":[],"transcriptOutline":[],"transcriptMessageIdentities":[],
            "actions":{"canSend":true,"canCancel":false,"canSwitch":true},
        })).unwrap();
        session.set_history(history);
        session
    };
    runtime.session = source("chosen");
    runtime.parked.push(source("sibling"));

    let access = |id: &str| {
        Scope::Sessions(BTreeMap::from([(
            id.into(),
            api::SessionAccess {
                read: true,
                send: true,
                stop: false,
            },
        )]))
    };
    let owner = || McpCaller::remote("same-owner".into(), access("chosen"));
    let target = conversation_ref("test", "chosen");
    let uploaded = run(runtime, owner(), "attach_file", json!({
        "file_id":"chat-file","upload":{"conversation_ref":target,"name":"test.txt","bytes":"YQ=="}
    })).unwrap();
    let id = uploaded["attachment_ref"].as_str().unwrap();
    assert_eq!(uploaded["media_type"], "text/plain");
    assert_eq!(
        run(
            runtime,
            owner(),
            "attachment_receipt",
            json!({
                "file_id":"chat-file","conversation_ref":target,
            })
        )
        .unwrap(),
        uploaded
    );
    assert_eq!(run(runtime, owner(), "attach_file", json!({
        "file_id":"chat-file","upload":{"conversation_ref":target,"name":"test.txt","bytes":"Yg=="}
    })).unwrap(), uploaded);
    assert_eq!(
        run(runtime, owner(), "read", json!({"ref":id})).unwrap()["bytes"],
        "YQ=="
    );
    assert_eq!(
        run(
            runtime,
            McpCaller::remote("same-owner".into(), access("sibling")),
            "read",
            json!({"ref":id})
        )
        .unwrap_err()
        .code,
        Code::Unauthorized
    );
    assert_eq!(
        run(
            runtime,
            McpCaller::remote("other-owner".into(), access("chosen")),
            "read",
            json!({"ref":id})
        )
        .unwrap_err()
        .code,
        Code::NotFound
    );
    assert_eq!(
        run(
            runtime,
            owner(),
            "attach",
            json!({"name":"test.txt","bytes":""})
        )
        .unwrap_err()
        .code,
        Code::Unauthorized
    );
    assert_eq!(
        run(
            runtime,
            owner(),
            "attach",
            json!({
                "name":"test.txt","bytes":"","conversation_ref":conversation_ref("test", "sibling"),
            })
        )
        .unwrap_err()
        .code,
        Code::Unauthorized
    );
    app.close().unwrap();
    drop(app);
    let mut app = crate::Application::open(options).unwrap();
    assert_eq!(
        run(&mut app.runtime, owner(), "read", json!({"ref":id})).unwrap()["bytes"],
        "YQ=="
    );
    app.close().unwrap();
}
