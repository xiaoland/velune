use super::*;

#[tokio::test]
async fn relay_session_share_limits_tools_to_approved_sessions_and_initiators() {
    let root = TempRoot::new("relay-scoped-client");
    let app = open(&root);
    codex_fixture(&app, &root);
    let chosen_id = create_codex(&app, &root);
    let private_id = create_codex(&app, &root);
    let net = Network::start().await;
    let (host, device) = net.host(&root).await;
    let (handler, _) = net.handler(&root, &device).await;
    app.bind_mcp_device(device.clone()).unwrap();
    let chosen = reference(&device, Object::Conversation(chosen_id.clone()));
    let hidden = reference(&device, Object::Conversation(private_id));
    let gateway = handler.client.gateway_id();
    let grant = host
        .grant_sessions(
            &gateway,
            vec![(
                SharedSession {
                    runtime_id: "codex".into(),
                    conversation_id: chosen_id,
                },
                SharedActions {
                    read: true,
                    send: true,
                    stop: true,
                },
            )],
            Arc::new(Host(app.clone())),
        )
        .unwrap();
    let client = Client::connect(handler, "owner").await;

    let found = client
        .tool("velune_find", json!({"kind":"conversations"}))
        .await
        .unwrap();
    let items = found["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{found}");
    assert_eq!(items[0]["ref"], chosen);
    assert!(!found.to_string().contains(&grant));
    assert_eq!(client.read(&chosen).await["ref"], chosen);
    let upload = json!({"conversation_ref":chosen,"name":"scoped.txt","bytes":"c2hhcmVk"});
    let file = client.tool("velune_attach", upload.clone()).await.unwrap();
    assert_eq!(
        client.read(string(&file["attachment_ref"])).await["bytes"],
        "c2hhcmVk"
    );
    let started = client
        .tool(
            "velune_submit",
            json!({
                "target":{"conversation_ref":chosen},
                "input":{"text":"await input","attachments":[file["attachment_ref"]]},
            }),
        )
        .await
        .unwrap();
    let turn = string(&started["turn_ref"]);
    let interaction = question(&client, turn).await;
    let answer = json!({"interaction_ref":interaction,"answers":{"color":["Blue"]}});
    assert_eq!(
        client
            .tool_as("other", "velune_answer", answer.clone())
            .await
            .unwrap_err()
            .code,
        Code::Unauthorized
    );
    let answer = client.tool("velune_answer", answer).await.unwrap();
    assert!(matches!(
        answer["state"].as_str(),
        Some("answering" | "answered")
    ));
    client
        .poll("velune_read", json!({"ref":turn}), |result| {
            result["state"] == "completed"
        })
        .await;

    let started = client
        .tool(
            "velune_submit",
            json!({
                "target":{"conversation_ref":chosen},"input":{"text":"await stop"},
            }),
        )
        .await
        .unwrap();
    let turn = string(&started["turn_ref"]);
    client
        .poll("velune_read", json!({"ref":turn}), |result| {
            result["interactions"]
                .as_array()
                .is_some_and(|items| !items.is_empty())
        })
        .await;
    assert_eq!(
        client
            .tool("velune_stop", json!({"ref":chosen}))
            .await
            .unwrap_err()
            .code,
        Code::Unsupported
    );
    client
        .tool("velune_stop", json!({"ref":turn}))
        .await
        .unwrap();
    client
        .poll("velune_read", json!({"ref":turn}), |result| {
            result["state"] == "cancelled"
        })
        .await;
    assert_eq!(root.read("stop.jsonl").lines().count(), 1);

    let mut hidden_upload = upload;
    hidden_upload["conversation_ref"] = json!(hidden);
    let config_ref = format!("velune://devices/{device}/config/usage_display");
    for (name, args) in [
        ("velune_read", json!({"ref":hidden})),
        (
            "velune_submit",
            json!({"target":{"conversation_ref":hidden},"input":{"text":"no access"}}),
        ),
        ("velune_attach", hidden_upload),
        ("velune_attach", json!({"name":"global.txt","bytes":"eA=="})),
        ("velune_find", json!({"kind":"schedules"})),
        (
            "velune_schedule",
            json!({"action":"create","definition":{
                "name":"Denied","prompt":"no access","rrule":"FREQ=DAILY","time_zone":"UTC","enabled":false
            }}),
        ),
        (
            "velune_discover",
            json!({"kind":"harness","source":"codex"}),
        ),
        (
            "velune_configure",
            json!({"action":"validate","ref":config_ref}),
        ),
        ("velune_read", json!({"ref":config_ref})),
    ] {
        assert_eq!(
            client.tool(name, args).await.unwrap_err().code,
            Code::Unauthorized,
            "{name}"
        );
    }
    host.revoke_session_grant(&gateway).unwrap();
    assert_eq!(
        client
            .tool("velune_read", json!({"ref":chosen}))
            .await
            .unwrap_err()
            .code,
        Code::Unauthorized
    );
    app.close(true).unwrap();
    host.close().await.unwrap();
    net.shutdown().await;
}

#[tokio::test]
async fn relay_reports_unsupported_for_v1_hosts_and_keeps_a_mixed_inbox_readable() {
    use iroh::{
        Endpoint,
        endpoint::{RelayMode, presets},
    };
    let root = TempRoot::new("relay-v1-client");
    let net = Network::start().await;
    let legacy = Endpoint::builder(presets::Minimal)
        .alpns(vec![b"velune/session-share/2".to_vec()])
        .relay_mode(RelayMode::custom([net
            .url
            .parse::<iroh::RelayUrl>()
            .unwrap()]))
        .clear_ip_transports()
        .bind()
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), legacy.online())
        .await
        .unwrap();
    let device = legacy.id().to_string();
    let (mut handler, _) = net.handler(&root, &device).await;
    let client = Client::connect(handler.clone(), "owner").await;
    let conversation = reference(&device, Object::Conversation("legacy-fixture".into()));
    let turn = reference(
        &device,
        Object::Turn {
            conversation: "legacy-fixture".into(),
            turn: "exact-turn".into(),
        },
    );
    for (name, args) in [
        ("velune_stop", json!({"ref":turn})),
        (
            "velune_submit",
            json!({"target":{"conversation_ref":conversation},"input":{"text":"no legacy write"}}),
        ),
        (
            "velune_discover",
            json!({"kind":"harness","source":"codex"}),
        ),
        ("velune_find", json!({"kind":"devices"})),
    ] {
        let (error, stream) = tokio::join!(client.tool(name, args), async {
            tokio::time::timeout(Duration::from_secs(12), async {
                let connection = legacy.accept().await.unwrap().await.unwrap();
                assert_eq!(connection.alpn(), b"velune/session-share/2");
                connection.accept_bi().await
            })
            .await
            .unwrap()
        });
        let error = error.unwrap_err();
        assert_eq!(error.code, Code::Unsupported, "{name}: {error:?}");
        assert_eq!(error.details.unwrap()["capability"], "velune/mcp/2");
        assert!(stream.is_err(), "{name} opened a legacy request stream");
    }

    let (modern, modern_id) = net.host(&root).await;
    let app = open(root.path());
    app.bind_mcp_device(modern_id.clone()).unwrap();
    modern
        .grant_session_control(&handler.client.gateway_id(), Arc::new(Host(app.clone())))
        .unwrap();
    handler.devices.insert("modern".into(), modern_id.clone());
    let mixed = Client::connect(handler, "owner").await;
    let cursor = events::encode_cursor(&BTreeMap::from([(device.clone(), 42)]));
    let (inbox, stream) = tokio::join!(
        mixed.tool(
            "velune_read",
            json!({"ref":velune_mcp::INBOX_REF,"cursor":cursor}),
        ),
        async {
            tokio::time::timeout(Duration::from_secs(12), async {
                let connection = legacy.accept().await.unwrap().await.unwrap();
                assert_eq!(connection.alpn(), b"velune/session-share/2");
                connection.accept_bi().await
            })
            .await
            .unwrap()
        }
    );
    let inbox = inbox.unwrap();
    assert!(stream.is_err(), "inbox read opened a legacy request stream");
    assert_eq!(inbox["events"], json!([]));
    assert_eq!(inbox["unavailable_devices"][0]["device_id"], device);
    assert_eq!(
        inbox["unavailable_devices"][0]["code"],
        json!(Code::Unsupported)
    );
    let next = events::decode_cursor(inbox["next_cursor"].as_str()).unwrap();
    assert_eq!(next.get(&device), Some(&42));
    assert_eq!(next.get(&modern_id), Some(&0));
    app.close(true).unwrap();
    modern.close().await.unwrap();
    legacy.close().await;
    net.shutdown().await;
}
