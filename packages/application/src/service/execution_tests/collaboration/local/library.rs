use super::*;

#[tokio::test]
async fn local_mcp_library_binds_builtin_to_an_external_agent_and_reads_back_its_status() {
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    app.bind_mcp_device("fixture-device".into()).unwrap();
    app.execute(
        ClientViewId("external".into()),
        Command::UpsertRuntimeWithExecution {
            runtime: codex_control_runtime(&fixture, "native"),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: fixture.0.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let socket = fixture.0.join("ipc/mcp.sock");
    let helper = fixture.0.join("Velune.app/Contents/Helpers/velune");
    app.start_local_mcp_with_helper(
        Some(socket.clone()),
        Some(helper.to_string_lossy().into_owned()),
    )
    .unwrap();
    let mut client = Client::connect(&socket).await;
    let tool = "velune_library";
    let id = velune_application_api::VELUNE_MCP_RESOURCE_ID;
    let result = client
        .tool(
            tool,
            json!({
                "action":"apply_template","device":"fixture-device","template_id":id,
                "targets":[{"runtime_id":"native"}],"intent":"Enable built-in MCP"
            }),
        )
        .await;
    assert_eq!(
        result["result"][0]["binding"]["kind"], "committed",
        "{result}"
    );
    let toml = fs::read_to_string(fixture.0.join("native/config.toml")).unwrap();
    assert!(toml.contains("velune_local") && toml.contains(helper.to_str().unwrap()));
    let status = client
        .tool(
            tool,
            json!({"action":"sync_status","template_id":id,"runtime_id":"native"}),
        )
        .await;
    assert_eq!(status["result"][0]["state"]["kind"], "synced", "{status}");
    let unbind = client
        .tool(
            tool,
            json!({
                "action":"resolve_binding",
                "template_id":id,
                "runtime_id":"native",
                "resolution":"unmanage"
            }),
        )
        .await;
    assert!(unbind["error"].is_null(), "{unbind}");
    assert_eq!(
        fs::read_to_string(fixture.0.join("native/config.toml")).unwrap(),
        toml
    );
}

#[tokio::test]
async fn local_mcp_library_session_actions_require_the_referenced_open_conversation() {
    let fixture = mcp_codex_fixture("ipc-library");
    let app = open_control_service(&fixture);
    app.bind_mcp_device("fixture-device".into()).unwrap();
    let id = created_codex(&app, &fixture, "synthetic", None);
    let reference = Reference::new("fixture-device", Object::Conversation(id)).to_string();
    let socket = fixture.0.join("ipc/mcp.sock");
    app.start_local_mcp(Some(socket.clone())).unwrap();
    let mut client = Client::connect(&socket).await;
    let tool = "velune_library";
    let saved = client
        .tool(
            tool,
            json!({
                "action":"create_template",
                "template":{"name":"Test",
                "content":{"kind":"instructions",
                "body":"Test"}}
            }),
        )
        .await;
    let template = &saved["result"]["summary"]["id"];
    for mode in ["enable", "disable", "inherit"] {
        let result = client
            .tool(
                tool,
                json!({
                    "action":"set_override",
                    "conversation_ref":reference,
                    "template_id":template,
                    "mode":mode
                }),
            )
            .await;
        assert_eq!(result["result"], json!({}), "{result}");
    }
    let result = client
        .tool(
            tool,
            json!({"action":"loaded_resources","conversation_ref":reference}),
        )
        .await;
    assert!(result["result"].is_array(), "{result}");
    let missing = client
        .tool(
            tool,
            json!({
                "action":"set_override",
                "conversation_ref":"velune://devices/fixture-device/conversations/missing",
                "template_id":template,
                "mode":"disable"
            }),
        )
        .await;
    assert_eq!(missing["error"]["code"], "not_found", "{missing}");
}
