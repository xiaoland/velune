use super::*;

fn params(mut args: Value, tasks: bool) -> Value {
    let mut extensions = json!({"io.modelcontextprotocol/events":{}});
    if tasks {
        extensions["io.modelcontextprotocol/tasks"] = json!({});
    }
    args["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientInfo":{"name":"standalone","version":"1"},
        "io.modelcontextprotocol/clientCapabilities":{"extensions":extensions,"elicitation":{"form":{}}}
    });
    args
}

impl Client {
    async fn modern(path: &Path) -> Self {
        let mut client = Self {
            stream: BufReader::new(velune_mcp::local_ipc::connect(path).await.unwrap()),
            next: 0,
        };
        let info = client
            .call("server/discover", params(json!({}), true))
            .await;
        for key in [
            "io.modelcontextprotocol/tasks",
            "io.modelcontextprotocol/events",
        ] {
            assert!(
                info["capabilities"]["extensions"][key].is_object(),
                "{info}"
            );
        }
        client
    }
    async fn extension(&mut self, method: &str, request: Value) -> Value {
        self.call(method, params(request, true)).await
    }
    async fn task(&mut self, turn: &Value) -> Value {
        let response = self
            .extension(
                "tools/call",
                json!({"name":"velune_track","arguments":{"turn_refs":[turn],"background":true}}),
            )
            .await;
        assert_eq!(response["resultType"], "task", "{response}");
        assert!(response["taskId"].is_string(), "{response}");
        response["taskId"].clone()
    }
    async fn status(&mut self, id: &Value) -> Value {
        self.extension("tasks/get", json!({"taskId":id})).await
    }
}

fn setup() -> (Fixture, ApplicationService, std::path::PathBuf, String) {
    let fixture = mcp_codex_fixture("ipc-tasks");
    let app = open_control_service(&fixture);
    app.bind_mcp_device("fixture-device".into()).unwrap();
    let caller = created_codex(&app, &fixture, "synthetic", None);
    let socket = fixture.0.join("ipc/mcp.sock");
    app.start_local_mcp(Some(socket.clone())).unwrap();
    (fixture, app, socket, caller)
}

#[tokio::test]
async fn local_mcp_tasks_survive_reconnect_and_only_answer_the_initiators_business_question() {
    let (fixture, app, socket, caller) = setup();
    let mut plain = Client::connect(&socket).await;
    let runtime = json!("velune://devices/fixture-device/runtimes/synthetic");
    let job = plain
        .start(&runtime, &fixture.0, "await input", "task")
        .await;
    let turn = &job["turn_ref"];
    let mut client = Client::modern(&socket).await;
    let cancelled = client.task(turn).await;
    let id = client.task(turn).await;
    client
        .extension("tasks/cancel", json!({"taskId":cancelled}))
        .await;
    drop(client);
    let mut client = Client::modern(&socket).await;
    assert_eq!(client.status(&cancelled).await["status"], "cancelled");
    let native = NativeCaller::new(&fixture, caller.split_once(':').unwrap().1);
    let denied = native
        .rpc("tasks/get", params(json!({"taskId":id}), true))
        .await;
    assert_eq!(denied["error"]["code"], -32602, "{denied}");
    let waiting = plain.track(json!([turn]), 4).await;
    assert_eq!(
        waiting["result"]["turns"][0]["state"], "accepted",
        "{waiting}"
    );
    let poll = client
        .extension(
            "tools/call",
            json!({"name":"velune_track","arguments":{"turn_refs":[turn],"max_wait_secs":0}}),
        )
        .await;
    assert_eq!(
        poll["structuredContent"]["result"]["turns"][0]["interactions"],
        waiting["result"]["turns"][0]["interactions"],
        "{poll}"
    );
    assert!(poll["taskId"].is_null(), "{poll}");
    for args in [
        json!({"turn_refs":[turn]}),
        json!({"turn_refs":[turn], "max_wait_secs":1}),
    ] {
        let result = client
            .extension(
                "tools/call",
                json!({"name":"velune_track","arguments":args}),
            )
            .await;
        assert!(result["taskId"].is_null(), "{result}");
        assert!(
            result["structuredContent"]["result"]["turns"].is_array()
                || result["resultType"] == "input_required",
            "{result}"
        );
    }
    let status = client.status(&id).await;
    assert_eq!(status["status"], "input_required", "{status}");
    let forms = status["inputRequests"].as_object().unwrap();
    assert_eq!(forms.len(), 1, "{status}");
    let (key, request) = forms.iter().next().unwrap();
    assert_eq!(request["method"], "elicitation/create");
    assert_eq!(
        request["params"]["requestedSchema"]["required"],
        json!(["color"])
    );
    let catalog = client.extension("events/list", json!({})).await;
    let event = &catalog["events"][0]["name"];
    assert_eq!(event, "velune.turn.changed");
    let mut p = json!({"name":event,"arguments":{"turn_ref":turn}});
    let initial = client.extension("events/poll", p.clone()).await;
    p["cursor"] = initial["cursor"].clone();
    let unchanged = client.extension("events/poll", p.clone()).await;
    assert_eq!(unchanged["events"], json!([]), "{unchanged}");
    let wrong = params(
        json!({"taskId":id,"inputResponses":{"wrong":{"action":"accept","content":{"color":"Blue"}}}}),
        true,
    );
    client.send("tasks/update", wrong).await;
    assert!(client.frame().await["error"].is_object());
    let answer = json!({"taskId":id,"inputResponses":{(key):{"action":"accept","content":{"color":"Blue"}}}});
    client.extension("tasks/update", answer.clone()).await;
    client.send("tasks/update", params(answer, true)).await;
    assert!(client.frame().await["error"].is_object());
    let terminal = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let status = client.status(&id).await;
            if status["status"] == "completed" {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let fact = &terminal["result"]["structuredContent"]["result"]["turns"][0];
    assert_eq!(
        fact["latest_assistant_message"]["text"], "Color confirmed: Blue\n",
        "{terminal}"
    );
    assert_eq!(client.status(&cancelled).await["status"], "cancelled");
    assert_eq!(fixture.0.read("answer.jsonl").lines().count(), 1);
    let changed = client.extension("events/poll", p).await;
    assert_eq!(
        changed["events"][0]["data"]["state"], "completed",
        "{changed}"
    );
    drop(client);
    drop(plain);
    app.close(false).unwrap();
    let app = open_control_service(&fixture);
    app.bind_mcp_device("fixture-device".into()).unwrap();
    app.start_local_mcp(Some(socket.clone())).unwrap();
    let mut client = Client::modern(&socket).await;
    assert_eq!(client.status(&id).await, terminal);
    drop(client);
    app.close(false).unwrap();
}

#[tokio::test]
async fn local_mcp_inline_form_rejects_swapped_target_and_replay() {
    let (fixture, app, socket, _) = setup();
    let mut plain = Client::connect(&socket).await;
    let runtime = json!("velune://devices/fixture-device/runtimes/synthetic");
    let job = plain
        .start(&runtime, &fixture.0, "await input", "inline")
        .await;
    let mut client = Client::modern(&socket).await;
    let turn = &job["turn_ref"];
    let mut args =
        json!({"name":"velune_track","arguments":{"turn_refs":[turn],"max_wait_secs":5}});
    let form = client.call("tools/call", params(args.clone(), false)).await;
    assert_eq!(form["resultType"], "input_required", "{form}");
    let key = form["inputRequests"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap();
    args["requestState"] = form["requestState"].clone();
    args["inputResponses"] = json!({(key):{"action":"accept","content":{"color":"Red"}}});
    let mut spoof = args.clone();
    spoof["name"] = json!("velune_stop");
    spoof["arguments"] = json!({"ref":turn});
    let denied = client.call("tools/call", params(spoof, false)).await;
    assert_eq!(denied["isError"], true, "{denied}");
    let mut swapped = args.clone();
    swapped["arguments"]["turn_refs"] = json!([job["conversation_ref"]]);
    let rejected = client.call("tools/call", params(swapped, false)).await;
    assert_eq!(rejected["isError"], true, "{rejected}");
    let done = client.call("tools/call", params(args.clone(), false)).await;
    assert_ne!(done["isError"], true, "{done}");
    let replay = client.call("tools/call", params(args, false)).await;
    assert_eq!(replay["isError"], true, "{replay}");
    let fact = &done["structuredContent"]["result"]["turns"][0];
    assert!(
        fact["interactions"]
            .as_array()
            .is_some_and(|items| items.iter().all(|item| item["ref"] != *key)),
        "form reply reopened the question: {done}"
    );
    let final_turn = plain.after_color_answer(turn).await;
    assert_eq!(
        final_turn["result"]["turns"][0]["latest_assistant_message"]["text"],
        "Color confirmed: Red\n",
        "{final_turn}"
    );
    assert_eq!(fixture.0.read("answer.jsonl").lines().count(), 1);
    drop(client);
    drop(plain);
    app.close(false).unwrap();
}
