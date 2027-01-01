use super::*;

#[tokio::test]
async fn relay_mcp_exposes_only_the_unified_directory() {
    let root = TempRoot::new("relay-directory");
    let net = Network::start().await;
    let (handler, _) = net.handler(&root, "unused-device").await;
    assert!(
        handler
            .get_info()
            .instructions
            .unwrap()
            .contains("velune://me/inbox")
    );
    let instructions = handler.get_info().instructions.unwrap();
    assert!(
        instructions.contains("intent")
            && instructions.contains("velune_send_feedback")
            && !instructions.contains("11 个工具")
    );
    let client = Client::connect(handler, "owner").await;
    let catalog = client.rpc("tools/list", json!({})).await;
    let tools = catalog["result"]["tools"].as_array().unwrap();
    let mut names = tools
        .iter()
        .map(|item| string(&item["name"]))
        .collect::<Vec<_>>();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "velune_answer",
            "velune_attach",
            "velune_configure",
            "velune_conversation",
            "velune_discover",
            "velune_find",
            "velune_library",
            "velune_read",
            "velune_schedule",
            "velune_send_feedback",
            "velune_stop",
            "velune_submit",
            "velune_watch",
        ]
    );
    for tool in tools {
        assert_eq!(
            tool["inputSchema"]["properties"]["intent"]["maxLength"],
            512
        );
        assert!(
            !tool["inputSchema"].to_string().contains("\"grant\""),
            "{tool}"
        );
    }
    let attach = tools
        .iter()
        .find(|item| item["name"] == "velune_attach")
        .unwrap();
    assert_eq!(attach["_meta"]["openai/fileParams"], json!(["file"]));
    assert!(attach["inputSchema"].get("oneOf").is_none());
    assert_eq!(
        attach["inputSchema"]["properties"]["file"]["properties"]["download_url"]["type"],
        "string"
    );
    assert_eq!(
        attach["inputSchema"]["properties"]["file"]["required"],
        json!(["download_url", "file_id"])
    );
    let templates = client.rpc("resources/templates/list", json!({})).await;
    let templates = templates["result"]["resourceTemplates"].as_array().unwrap();
    let expected = [
        "runtimes/{runtime_id}",
        "providers/{provider_id}",
        "routes/{route_id}",
        "config/{section}",
        "schedules/{schedule_id}",
        "schedules/{schedule_id}/runs/{run_id}",
        "background-tasks/{task_id}",
        "background-tasks/{task_id}{?view,cursor}",
        "attachments/{attachment_id}",
        "conversations/{conversation_id}",
        "conversations/{conversation_id}/messages/{message_id}",
        "conversations/{conversation_id}/turns/{turn_id}",
        "conversations/{conversation_id}/turns/{turn_id}/interactions/{interaction_id}",
    ];
    assert_eq!(templates.len(), expected.len());
    for path in expected {
        assert!(templates.iter().any(|item| item["uriTemplate"] ==
            format!("velune://devices/{{device_id}}/{path}")), "{path}");
    }
    let resources = client.rpc("resources/list", json!({})).await;
    let resources = resources["result"]["resources"].as_array().unwrap();
    for uri in ["velune://me/inbox", "velune://me/connection"] {
        assert!(resources.iter().any(|r| r["uri"] == uri));
    }
    let info = client
        .rpc("resources/read", json!({"uri":"velune://me/connection"}))
        .await;
    let envelope: serde_json::Value =
        serde_json::from_str(info["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(envelope["result"]["entry"], "gateway");
    let actions = envelope["result"]["actions"]["velune_library"]
        .as_array()
        .unwrap();
    assert!(actions.contains(&json!("preview")));
    for action in [
        "catalog",
        "inspect_native",
        "apply_template",
        "resolve_binding",
    ] {
        assert!(actions.contains(&json!(action)), "{action}");
    }
    assert!(!actions.contains(&json!("import_git")));
    assert!(
        !envelope["result"]["tools"]
            .as_array()
            .unwrap()
            .contains(&json!("velune_track"))
    );
    for retired in [
        "velune_devices",
        "velune_page_conversations",
        "velune_control_grant",
        "velune_operation_status",
        "velune_list_conversations",
        "velune_send_message",
        "velune_upload_chatgpt_file",
    ] {
        let reply = client
            .rpc("tools/call", json!({"name":retired,"arguments":{}}))
            .await;
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    net.shutdown().await;
}

#[tokio::test]
async fn tools_only_relay_client_completes_the_pull_workflow() {
    let root = TempRoot::new("relay-tools-only");
    write_pi_fixture(&root, "mcp-management", false);
    let app = open(&root);
    codex_fixture(&app, &root);
    runtime(
        &app,
        "pi",
        RuntimeKind::Pi,
        BTreeMap::from([
            ("binary".into(), root.join("pi").display().to_string()),
            ("nodeBinary".into(), root.join("node").display().to_string()),
            ("agentDir".into(), root.display().to_string()),
            ("sessionDir".into(), root.display().to_string()),
        ]),
    );
    let net = Network::start().await;
    let (host, device) = net.host(&root).await;
    let (handler, _) = net.handler(&root, &device).await;
    app.bind_mcp_device(device.clone()).unwrap();
    host.grant_session_control(&handler.client.gateway_id(), Arc::new(Host(app.clone())))
        .unwrap();
    let client = Client::connect(handler, "owner").await;

    let devices = client
        .tool("velune_find", json!({"kind":"devices"}))
        .await
        .unwrap();
    assert_eq!(
        devices["items"],
        json!([{"device_id":device,"name":"host"}])
    );
    let runtimes = client
        .tool("velune_find", json!({"kind":"runtimes","device":"host"}))
        .await
        .unwrap();
    let runtime = reference(&device, Object::Runtime("codex".into()));
    assert!(
        runtimes["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["ref"] == runtime)
    );
    let submit = json!({
        "target":{"runtime_ref":runtime,"cwd":root.path()},"input":{"text":"await input"},
        "idempotency_key":"tools-only-first-turn",
    });
    let first = client.tool("velune_submit", submit.clone()).await.unwrap();
    assert_eq!(first["state"], "accepted");
    assert_eq!(first["delivery"], "pull");
    assert_eq!(
        client.tool("velune_submit", submit.clone()).await.unwrap(),
        first
    );
    let mut changed = submit.clone();
    changed["input"]["text"] = json!("different request");
    assert_eq!(
        client
            .tool("velune_submit", changed)
            .await
            .unwrap_err()
            .code,
        Code::IdempotencyConflict
    );
    let original_turn = string(&first["turn_ref"]);
    let original_conversation = string(&first["conversation_ref"]);
    let interaction = question(&client, original_turn).await;
    let pending = client
        .tool("velune_read", json!({"ref":velune_mcp::INBOX_REF}))
        .await
        .unwrap();
    assert!(
        pending["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["type"] == "turn.input_required"
                && event["turn_ref"] == original_turn)
    );
    let single = client
        .tool(
            "velune_read",
            json!({"ref":velune_mcp::INBOX_REF,"device":"host"}),
        )
        .await
        .unwrap();
    assert!(
        single["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["turn_ref"] == original_turn)
    );
    let answer = client
        .tool(
            "velune_answer",
            json!({"interaction_ref":interaction,"answers":{"color":["Blue"]}}),
        )
        .await
        .unwrap();
    assert!(matches!(
        answer["state"].as_str(),
        Some("answering" | "answered")
    ));
    let completed = client
        .poll("velune_read", json!({"ref":original_turn}), |value| {
            value["state"] == "completed"
        })
        .await;
    assert_eq!(completed["turn_id"], first["turn_id"]);
    let inbox = client
        .tool(
            "velune_read",
            json!({
                "ref":velune_mcp::INBOX_REF,"cursor":pending["next_cursor"],
            }),
        )
        .await
        .unwrap();
    assert_eq!(inbox["events"].as_array().unwrap().len(), 1, "{inbox}");
    assert_eq!(inbox["events"][0]["type"], "turn.finished");
    assert_eq!(inbox["events"][0]["turn_ref"], original_turn);
    assert!(
        client
            .tool(
                "velune_read",
                json!({"ref":original_conversation,"view":"messages"})
            )
            .await
            .unwrap()
            .to_string()
            .contains("Color confirmed: Blue")
    );
    assert_eq!(root.read("mcp-turns.jsonl").lines().count(), 1);

    let pi = reference(
        &device,
        Object::Conversation(format!(
            "pi:pi-session:{}",
            velune_test_support::pi_fixture_session_id("edit")
        )),
    );
    let previous = client.read(&pi).await;
    let renamed = client.tool("velune_conversation", json!({
        "action":"rename","conversation_ref":pi,"title":"Edited by pull client","if_revision":previous["revision"],
    })).await.unwrap();
    assert_eq!(renamed["title"], "Edited by pull client");
    let archive =
        json!({"action":"archive","conversation_ref":pi,"if_revision":previous["revision"]});
    assert_eq!(
        client
            .tool("velune_conversation", archive)
            .await
            .unwrap_err()
            .code,
        Code::RevisionConflict
    );
    let refreshed = client.read(&pi).await;
    let edit = client.tool("velune_conversation", json!({
        "action":"edit_message","conversation_ref":pi,"message_id":"pi:synthetic:edited-user:0",
        "placement":"fork","expected_revision":refreshed["edit_revision"],
        "input":{"text":"pull-client replacement"},"idempotency_key":"pull-fork-edit",
    })).await.unwrap();
    assert_ne!(edit["conversation_ref"], pi);
    client
        .poll(
            "velune_read",
            json!({"ref":edit["conversation_ref"],"view":"messages"}),
            |value| value.to_string().contains("pull-client replacement"),
        )
        .await;

    let created = client.tool("velune_schedule", json!({
        "action":"create","definition":{
            "name":"Tools-only schedule","prompt":"fixture check","rrule":"FREQ=DAILY","time_zone":"UTC","enabled":false
        },"target":{"kind":"existing_conversation","conversation_ref":original_conversation},
    })).await.unwrap();
    let schedule = string(&created["ref"]);
    assert_eq!(
        client.read(schedule).await["definition"]["name"],
        "Tools-only schedule"
    );
    let run = json!({
        "action":"run_once","schedule_ref":schedule,"if_revision":created["revision"],
        "idempotency_key":"tools-only-schedule-run",
    });
    let run_once = client.tool("velune_schedule", run.clone()).await.unwrap();
    assert_eq!(run_once["run_refs"].as_array().unwrap().len(), 1);
    assert_eq!(client.tool("velune_schedule", run).await.unwrap(), run_once);

    let parent = client.tool("velune_submit", json!({
        "target":{"conversation_ref":pi},"input":{"text":"hold parent for tasks"},"notify":false
    })).await.unwrap();
    let tasks = client
        .poll(
            "velune_find",
            json!({"kind":"background_tasks","parent":pi}),
            |value| {
                value["items"]
                    .as_array()
                    .is_some_and(|items| items.len() == 2)
            },
        )
        .await;
    let items = tasks["items"].as_array().unwrap();
    let task = |title: &str| items.iter().find(|item| item["title"] == title).unwrap();
    let one = string(&task("one")["ref"]);
    let two = string(&task("two")["ref"]);
    assert_eq!(
        client
            .tool("velune_stop", json!({"ref":one}))
            .await
            .unwrap()["state"],
        "stopping"
    );
    assert_eq!(client.read(two).await["state"], "running");
    assert_eq!(
        client.read(string(&parent["turn_ref"])).await["state"],
        "accepted"
    );
    let wire = root.read("mcp-task-wire");
    let stops = wire
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|entry| entry["operation"] == "stop_task")
        .collect::<Vec<_>>();
    assert_eq!(stops, [json!({"operation":"stop_task","taskId":"one"})]);

    let attachment = client
        .tool(
            "velune_attach",
            json!({"name":"pull.txt","bytes":"cHVsbA=="}),
        )
        .await
        .unwrap();
    assert_eq!(
        client.read(string(&attachment["attachment_ref"])).await["bytes"],
        "cHVsbA=="
    );

    drop(client);
    let (handler, _) = net.handler(&root, &device).await;
    let restarted = Client::connect(handler, "owner").await;
    assert_eq!(
        restarted.tool("velune_submit", submit).await.unwrap(),
        first
    );
    assert_eq!(restarted.read(original_turn).await["state"], "completed");
    assert_eq!(
        root.read("mcp-turns.jsonl")
            .lines()
            .filter(|line| line.contains("await input"))
            .count(),
        1
    );
    assert!(!root.join("operations").exists());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match app.close(true) {
            Ok(()) => break,
            Err(error) if error.code == "busy" && tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("fixture cleanup did not finish: {error}"),
        }
    }
    host.close().await.unwrap();
    net.shutdown().await;
}
