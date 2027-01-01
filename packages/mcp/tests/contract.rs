mod library;
use serde_json::json;
use velune_mcp::{Code, Object, Reference, Request, unique_match};

#[test]
fn references_round_trip_opaque_ids_and_reject_invalid_paths() {
    let references = [
        "runtimes/r",
        "conversations/c",
        "conversations/c/messages/m",
        "conversations/c/turns/t",
        "conversations/c/turns/t/interactions/i",
        "attachments/a",
        "schedules/s",
        "schedules/s/runs/r",
        "background-tasks/b",
        "providers/p",
        "config/section",
        "settings/remote_relay",
        "settings/mcp_gateway",
    ];
    for path in references {
        let uri = format!("velune://devices/host/{path}");
        assert_eq!(uri.parse::<Reference>().unwrap().to_string(), uri);
    }
    let special = Reference::new(
        "设备",
        Object::Message {
            conversation: "r:a/b?😺".into(),
            message: "..".into(),
        },
    );
    assert_eq!(special.to_string().parse::<Reference>().unwrap(), special);
    assert_eq!(
        "velune://me/inbox".parse::<Reference>().unwrap(),
        Reference::Inbox
    );
    assert_eq!(
        "velune://me/connection".parse::<Reference>().unwrap(),
        Reference::Connection
    );
    assert_eq!(
        Reference::Connection.to_string(),
        velune_mcp::CONNECTION_REF
    );
    for raw in [
        "velune://devices//runtimes/r",
        "velune://devices/a/runtimes/%00",
        "velune://devices/a/runtimes/%fg",
        "velune://devices/a/runtimes/%FF",
        "velune://devices/a/runtimes/r#secret",
        "velune://devices/a/conversations/c/turns/t/x",
        "velune://me/inbox?x",
        "agents://codex/session",
    ] {
        assert_eq!(
            raw.parse::<Reference>().unwrap_err().code,
            Code::InvalidArgument
        );
    }
}

#[test]
fn aliases_resolve_to_canonical_candidates_and_find_routes_by_host() {
    let a = "velune://devices/a/conversations/1".to_owned();
    let b = "velune://devices/a/conversations/2".to_owned();
    assert_eq!(unique_match(vec![a.clone(), a.clone()]).unwrap(), a);
    let error = unique_match(vec![b.clone(), a.clone()]).unwrap_err();
    assert_eq!(error.code, Code::Ambiguous);
    assert_eq!(error.details.unwrap()["candidates"], json!([a, b]));
    assert_eq!(unique_match(vec![]).unwrap_err().code, Code::NotFound);
    let request: Request = serde_json::from_value(json!({
        "type": "find", "arguments": {"kind":"conversations", "device":"b", "parent":"velune://devices/a/runtimes/r"}
    })).unwrap();
    assert_eq!(request.device().unwrap_err().code, Code::InvalidArgument);
    let alias = Request::Read(velune_mcp::Read::new("agents://codex/example".into()));
    assert_eq!(alias.device().unwrap(), None);
}

#[test]
fn a_device_can_select_an_inbox_but_cannot_redirect_a_turn_reference() {
    let read = |reference| {
        Request::Read(velune_mcp::Read {
            device: Some("b".into()),
            ..velune_mcp::Read::new(reference)
        })
    };
    assert_eq!(
        read(velune_mcp::INBOX_REF.into())
            .device()
            .unwrap()
            .as_deref(),
        Some("b")
    );
    assert_eq!(
        read("velune://devices/a/conversations/c/turns/t".into())
            .device()
            .unwrap_err()
            .code,
        Code::InvalidArgument
    );
}

#[cfg(feature = "server")]
fn check_tool_catalog<B: velune_mcp::server::Backend>(tools: &[rmcp::model::Tool], backend: &B) {
    let names: std::collections::BTreeSet<_> =
        tools.iter().map(|tool| tool.name.as_ref()).collect();
    assert_eq!(
        names,
        [
            "velune_find",
            "velune_read",
            "velune_submit",
            "velune_answer",
            "velune_watch",
            "velune_stop",
            "velune_conversation",
            "velune_schedule",
            "velune_discover",
            "velune_configure",
            "velune_library",
            "velune_attach",
            "velune_send_feedback",
        ]
        .into()
    );
    assert!(
        names
            .iter()
            .all(|name| backend.router().get(name).is_some())
    );
    let find = tools
        .iter()
        .find(|tool| tool.name == "velune_find")
        .unwrap();
    assert_eq!(
        find.input_schema["$defs"]["FindKind"]["enum"],
        json!([
            "devices",
            "runtimes",
            "providers",
            "routes",
            "settings",
            "conversations",
            "schedules",
            "background_tasks"
        ])
    );
    let configure = tools
        .iter()
        .find(|tool| tool.name == "velune_configure")
        .unwrap();
    let limits = &configure.input_schema["$defs"]["RouteSpec"]["properties"]["quotaLimits"];
    assert_eq!(limits["additionalProperties"]["type"], "array");
    let submit = tools
        .iter()
        .find(|tool| tool.name == "velune_submit")
        .unwrap();
    let once = &submit.input_schema["$defs"]["Options"]["properties"]["ignore_daily_limit"];
    assert_eq!(once["type"], "boolean");
    assert_eq!(once["default"], false);
    let credential = &configure.input_schema["$defs"]["RelayCredentialInput"];
    assert_eq!(credential["additionalProperties"], false);
    assert_eq!(credential["properties"]["token"]["writeOnly"], true);
    assert_eq!(credential["properties"]["token_file"]["writeOnly"], true);
    let watch = tools
        .iter()
        .find(|tool| tool.name == "velune_watch")
        .unwrap();
    assert_eq!(
        watch.input_schema["required"],
        json!(["turn_ref", "enabled"])
    );
}

#[cfg(feature = "server")]
fn check_tool_schemas<B: velune_mcp::server::Backend>(tools: Vec<rmcp::model::Tool>) {
    for tool in tools {
        assert_eq!(tool.input_schema["properties"]["intent"]["maxLength"], 512);
        assert!(
            !tool
                .input_schema
                .get("required")
                .and_then(|v| v.as_array())
                .is_some_and(|a| a.contains(&json!("intent")))
        );
        assert_eq!(
            velune_mcp::server::with_intent(tool.clone()).input_schema,
            tool.input_schema
        );
        if tool.name == "velune_attach" {
            let file = velune_mcp::server::gateway_upload::<B>().attr;
            assert_eq!(
                file.input_schema["properties"]["intent"],
                tool.input_schema["properties"]["intent"]
            );
            assert_eq!(
                serde_json::to_value(file).unwrap()["_meta"]["openai/fileParams"],
                json!(["file"])
            );
        }
        if tool.name == "velune_send_feedback" {
            let a = serde_json::to_value(&tool).unwrap();
            for hint in ["readOnlyHint", "destructiveHint", "idempotentHint"] {
                assert_eq!(a["annotations"][hint], false);
            }
            assert_eq!(a["inputSchema"]["required"], json!(["category", "message"]));
        }
        assert!(!tool.input_schema.contains_key("grant"));
        assert_eq!(tool.input_schema["type"], "object");
        let branches = match tool.name.as_ref() {
            "velune_configure" => Some(5),
            "velune_library" => Some(22),
            "velune_conversation" => Some(7),
            "velune_schedule" => Some(6),
            _ => None,
        };
        if let Some(branches) = branches {
            let variants = tool.input_schema["oneOf"].as_array().unwrap();
            assert_eq!(variants.len(), branches);
            if tool.name == "velune_library" {
                let action = |name: &str| {
                    &variants
                        .iter()
                        .find(|v| v["properties"]["action"]["const"] == name)
                        .unwrap()["properties"]
                };
                let defs = &tool.input_schema["$defs"];
                library::check_inputs(&tool);
                let create = &action("create_template")["template"];
                let save = &action("save_template")["template"];
                for template in [create, save] {
                    assert_eq!(template["type"], "object");
                    assert!(template["properties"].get("origin").is_none());
                    assert_eq!(
                        template["properties"]["content"]["$ref"],
                        "#/$defs/ResourceTemplateContent"
                    );
                }
                assert!(
                    !create["required"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("id"))
                );
                assert!(save["required"].as_array().unwrap().contains(&json!("id")));
                assert!(
                    defs["ResourceTemplateContent"]["oneOf"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|b| b["properties"]["kind"]["const"] == "hook")
                );
                assert_eq!(
                    defs["TemplateSkillFile"]["properties"]["bytes"]["type"],
                    "string"
                );
                let rule = &action("save_rule")["rule"]["properties"];
                assert_eq!(rule["template_ids"]["items"]["type"], "string");
                assert_eq!(defs["AssemblyEffect"]["enum"], json!(["enable", "disable"]));
                assert!(defs["AssemblyCondition"]["properties"]["runtime_id"].is_object());
                assert!(action("preview")["context"]["properties"]["agent_kind"].is_object());
                assert_eq!(
                    defs["AssemblyOverride"]["properties"]["template_id"]["type"],
                    "string"
                );
            }
            for branch in variants {
                assert_eq!(
                    branch["properties"]["intent"],
                    tool.input_schema["properties"]["intent"]
                );
                assert!(
                    !branch["required"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("intent"))
                );
            }
            assert!(
                variants
                    .iter()
                    .all(|branch| branch["additionalProperties"] == false)
            );
            if !matches!(tool.name.as_ref(), "velune_conversation" | "velune_library") {
                assert!(variants.iter().any(|branch| {
                    branch["required"]
                        .as_array()
                        .is_some_and(|keys| keys.contains(&json!("if_revision")))
                }));
            }
        } else {
            assert_eq!(tool.input_schema["additionalProperties"], false);
        }
    }
}

#[cfg(feature = "server")]
#[tokio::test]
async fn tool_and_resource_deliver_the_same_envelope_through_rmcp() {
    use rmcp::{
        ClientHandler, RoleClient, RoleServer, ServerHandler,
        model::{CallToolRequestParams, ReadResourceRequestParams},
        service::serve_directly,
    };
    use velune_mcp::{
        Error, Result,
        server::{Backend, Handler},
    };

    struct Fixture;
    impl Backend for Fixture {
        fn router(&self) -> &'static velune_mcp::server::ToolRouter<Self> {
            static ROUTES: std::sync::LazyLock<velune_mcp::server::ToolRouter<Fixture>> =
                std::sync::LazyLock::new(velune_mcp::server::routes);
            &ROUTES
        }
        async fn execute(
            &self,
            request: Request,
            _: &rmcp::service::RequestContext<RoleServer>,
        ) -> Result {
            match request {
                Request::Read(read) if read.reference == "velune://me/inbox" => Ok(
                    json!({"ref": read.reference, "events":[], "next_cursor":"42",
                              "has_more":false, "gap":true, "earliest_cursor":"42"}),
                ),
                Request::Read(read)
                    if read.reference == "velune://devices/d/background-tasks/t"
                        && read.view == Some(velune_mcp::View::Output)
                        && read.cursor.as_deref() == Some("background-1") =>
                {
                    Ok(
                        json!({"ref":read.reference,"output":{"state":"ready","text":"test output"}}),
                    )
                }
                Request::Watch(watch) => Ok(json!({
                    "turn_ref": watch.turn_ref, "watching": watch.enabled, "auto_wake": watch.auto_wake,
                    "delivery": "pull", "cursor": "42",
                })),
                _ => Err(Error::new(Code::NotFound, "fixture missing")),
            }
        }
    }

    let handler = Handler(Fixture);
    let (server_io, client_io) = tokio::io::duplex(16 * 1024);
    let info = handler.get_info();
    assert!(info.instructions.as_ref().unwrap().contains("intent"));
    assert!(
        info.instructions
            .as_ref()
            .unwrap()
            .contains("velune_send_feedback")
    );
    let server = serve_directly::<RoleServer, _, _, _, _>(handler, server_io, Some(().get_info()));
    let client = serve_directly::<RoleClient, _, _, _, _>((), client_io, Some(info.into()));
    let tools = client.list_tools(None).await.unwrap();
    check_tool_catalog(&tools.tools, &Fixture);
    let watch = client
        .call_tool(
            CallToolRequestParams::new("velune_watch").with_arguments(
                json!({"turn_ref":"velune://devices/d/conversations/c/turns/t","enabled":true})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(watch).unwrap()["structuredContent"]["result"]["auto_wake"],
        true
    );
    check_tool_schemas::<Fixture>(tools.tools);
    let templates = client.list_resource_templates(None).await.unwrap();
    assert!(
        templates
            .resource_templates
            .iter()
            .any(|t| t.uri_template.contains("/interactions/"))
    );
    assert_eq!(templates.resource_templates.len(), 13);
    for suffix in [
        "/runtimes/{runtime_id}",
        "/conversations/{conversation_id}",
        "/messages/{message_id}",
        "/turns/{turn_id}",
        "/interactions/{interaction_id}",
        "/providers/{provider_id}",
        "/routes/{route_id}",
        "/config/{section}",
        "/attachments/{attachment_id}",
        "/schedules/{schedule_id}",
        "/runs/{run_id}",
        "/background-tasks/{task_id}",
        "/background-tasks/{task_id}{?view,cursor}",
    ] {
        assert!(
            templates
                .resource_templates
                .iter()
                .any(|template| template.uri_template.ends_with(suffix))
        );
    }
    for (tool, payload, expected) in [
        (
            "velune_conversation",
            json!({"action":"create_draft","runtime_ref":"velune://devices/d/runtimes/r"}),
            "not_found",
        ),
        (
            "velune_conversation",
            json!({"action":"rename","conversation_ref":"velune://devices/d/conversations/c",
            "title":"new","message_id":"belongs to edit"}),
            "invalid_argument",
        ),
        (
            "velune_conversation",
            json!({"action":"edit_message","conversation_ref":"velune://devices/d/conversations/c",
            "message_id":"m","placement":"in_place","input":{"text":"replacement"}}),
            "invalid_argument",
        ),
        (
            "velune_schedule",
            json!({"action":"run_once","schedule_ref":"velune://devices/d/schedules/s","if_revision":"4"}),
            "not_found",
        ),
        (
            "velune_schedule",
            json!({"action":"confirm_handover","schedule_ref":"velune://devices/d/schedules/s"}),
            "invalid_argument",
        ),
        (
            "velune_attach",
            json!({"name":"test.txt","bytes":"dGVzdA=="}),
            "not_found",
        ),
        (
            "velune_attach",
            json!({"name":"test.txt","path":"/tmp/test.txt"}),
            "invalid_argument",
        ),
        ("velune_discover", json!({"kind":"harness"}), "not_found"),
        (
            "velune_discover",
            json!({"kind":"runtime"}),
            "invalid_argument",
        ),
        (
            "velune_configure",
            json!({"action":"update","ref":"velune://devices/d/runtimes/r",
            "value":{"kind":"harness","name":"updated"}}),
            "invalid_argument",
        ),
        (
            "velune_configure",
            json!({"action":"update","ref":"velune://devices/d/runtimes/r",
            "if_revision":"123","value":{"kind":"harness","name":"updated"}}),
            "not_found",
        ),
        (
            "velune_configure",
            json!({"action":"create","ref":"velune://devices/d/providers/p",
            "expect_absent":"absent","value":{"kind":"provider","name":"p","protocol":"responses",
                "endpoint":"https://example.invalid","models":[],"api_key":"synthetic"}}),
            "invalid_argument",
        ),
    ] {
        let result = client
            .call_tool(
                CallToolRequestParams::new(tool)
                    .with_arguments(payload.as_object().unwrap().clone()),
            )
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap()["structuredContent"]["error"]["code"],
            expected
        );
    }
    for uri in ["velune://me/inbox", "velune://me/connection"] {
        let tool = client
            .call_tool(
                CallToolRequestParams::new("velune_read")
                    .with_arguments(json!({"ref": uri}).as_object().unwrap().clone()),
            )
            .await
            .unwrap();
        let resource = client
            .read_resource(ReadResourceRequestParams::new(uri))
            .await
            .unwrap();
        let resource = serde_json::to_value(resource).unwrap();
        let text = resource["contents"][0]["text"].as_str().unwrap();
        let tool = serde_json::to_value(tool).unwrap();
        assert_eq!(
            tool["structuredContent"],
            serde_json::from_str::<serde_json::Value>(text).unwrap()
        );

        if uri == "velune://me/connection" {
            let report = &tool["structuredContent"]["result"];
            assert_eq!(report["entry"], "server");
            assert_eq!(report["server_version"], velune_mcp::server::VERSION);
            assert!(
                report["actions"]["velune_library"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("preview"))
            );
        } else {
            let page: velune_mcp::InboxPage =
                serde_json::from_value(tool["structuredContent"]["result"].clone()).unwrap();
            assert!(page.gap && !page.has_more);
            assert_eq!(page.earliest_cursor.as_deref(), Some("42"));
        }
    }
    let output_uri = "velune://devices/d/background-tasks/t?view=output&cursor=background-1";
    let output = client
        .read_resource(ReadResourceRequestParams::new(output_uri))
        .await
        .unwrap();
    let output = serde_json::to_value(output).unwrap();
    assert_eq!(output["contents"][0]["uri"], output_uri);
    let body: serde_json::Value =
        serde_json::from_str(output["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["result"]["output"]["text"], "test output");

    let uri = "velune://me/inbox";
    let invalid = client.call_tool(CallToolRequestParams::new("velune_submit")
        .with_arguments(json!({"target":{"conversation_ref":uri, "runtime_ref":uri},"input":{"text":"hello"}})
            .as_object().unwrap().clone())).await.unwrap();
    assert_eq!(
        serde_json::to_value(invalid).unwrap()["structuredContent"]["error"]["code"],
        "invalid_argument"
    );
    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
}

#[test]
fn thin_event_contract_uses_only_fact_fields() {
    use velune_mcp::{Event, EventKind, Recipient, TerminalState};
    let question = Event {
        event_id: "d:1".into(),
        sequence: 1,
        revision: 1,
        turn_ref: "velune://devices/d/conversations/c/turns/t".into(),
        conversation_ref: "velune://devices/d/conversations/c".into(),
        kind: EventKind::InputRequired {
            interaction_ref: "velune://devices/d/conversations/c/turns/t/interactions/i".into(),
            recipient: Recipient::Initiator,
        },
    };
    let encoded = serde_json::to_value(&question).unwrap();
    assert_eq!(
        encoded,
        json!({
            "event_id":"d:1", "sequence":1, "revision":1, "type":"turn.input_required",
            "turn_ref":question.turn_ref, "conversation_ref":question.conversation_ref,
            "interaction_ref":"velune://devices/d/conversations/c/turns/t/interactions/i",
            "recipient":"initiator"
        })
    );
    assert_eq!(serde_json::from_value::<Event>(encoded).unwrap(), question);
    let finished = Event {
        kind: EventKind::Finished {
            terminal_state: TerminalState::Cancelled,
        },
        ..question
    };
    let encoded = serde_json::to_value(finished).unwrap();
    assert_eq!(encoded["type"], "turn.finished");
    assert_eq!(encoded["terminal_state"], "cancelled");
    assert_eq!(encoded.as_object().unwrap().len(), 7);
    assert!(velune_mcp::inbox_sequence(Some("-1")).is_err());
}

#[test]
fn management_routes_by_device_and_preserves_grant_domains() {
    for (request, device, configuration, session_control, writes) in [
        (
            json!({"type":"conversation","arguments":{"action":"archive","conversation_ref":"velune://devices/d/conversations/c"}}),
            Some("d"),
            false,
            true,
            true,
        ),
        (
            json!({"type":"schedule","arguments":{"action":"create","definition":{"name":"x","prompt":"p","rrule":"FREQ=DAILY","time_zone":"UTC","enabled":false},"target":{"kind":"new_conversation","runtime_ref":"velune://devices/d/runtimes/r"}}}),
            Some("d"),
            false,
            true,
            true,
        ),
        (
            json!({"type":"read","arguments":{"ref":"velune://devices/d/schedules/s/runs/r"}}),
            Some("d"),
            false,
            true,
            false,
        ),
        (
            json!({"type":"discover","arguments":{"kind":"schedule","source":"velune://devices/d/runtimes/r"}}),
            Some("d"),
            false,
            true,
            false,
        ),
        (
            json!({"type":"find","arguments":{"kind":"background_tasks","parent":"velune://devices/d/conversations/c"}}),
            Some("d"),
            false,
            false,
            false,
        ),
        (
            json!({"type":"stop","arguments":{"ref":"velune://devices/d/background-tasks/b"}}),
            Some("d"),
            false,
            false,
            true,
        ),
        (
            json!({"type":"find","arguments":{"kind":"providers"}}),
            None,
            true,
            false,
            false,
        ),
        (
            json!({"type":"attach","arguments":{"conversation_ref":"velune://devices/d/conversations/c","name":"a","bytes":""}}),
            Some("d"),
            false,
            false,
            true,
        ),
    ] {
        let request: Request = serde_json::from_value(request).unwrap();
        assert_eq!(request.device().unwrap().as_deref(), device);
        assert_eq!(
            request.requires_configuration(),
            configuration,
            "{request:?}"
        );
        assert_eq!(
            request.requires_device_sessions(),
            session_control,
            "{request:?}"
        );
        assert_eq!(request.mutates(), writes, "{request:?}");
    }
}

#[test]
fn route_limits_and_single_turn_options_survive_transport_independently() {
    let limits = json!({"sub": [{"windowId":"weekly","maxUsedPercent":90,"dailyPercent":14}]});
    let args = json!({
        "action":"create", "ref":"velune://devices/d/routes/worker", "expect_absent":"absent",
        "value":{"kind":"route","route":{"name":"worker","strategy":"smart","members":["leaf"],"quotaLimits":limits}}
    });
    let request: Request =
        serde_json::from_value(json!({"type":"configure","arguments":args})).unwrap();
    let saved = serde_json::to_value(request).unwrap();
    assert_eq!(
        saved["arguments"]["value"]["route"]["quotaLimits"]["sub"][0]["dailyPercent"],
        14
    );
    for bypass in [true, false] {
        let mut input = json!({"model":"worker"});
        if bypass {
            input["ignore_daily_limit"] = true.into();
        }
        let opts: velune_mcp::Options = serde_json::from_value(input.clone()).unwrap();
        assert_eq!(opts.ignore_daily_limit, bypass);
        let output = serde_json::to_value(opts).unwrap();
        assert_eq!(
            output.get("ignore_daily_limit"),
            input.get("ignore_daily_limit")
        );
    }
}

#[test]
fn routing_scope_and_session_permissions_are_independent() {
    use velune_mcp::{RequestAccess, Scope, SessionAccess, SessionAction};
    let runtime = "velune://devices/d/runtimes/r";
    let sessions = Scope::Sessions(
        [(
            "c".into(),
            SessionAccess {
                read: true,
                send: false,
                stop: true,
            },
        )]
        .into(),
    );
    for (arguments, expected, configuration, control) in [
        (json!({"ref":runtime}), RequestAccess::Discovery, true, true),
        (
            json!({"ref":runtime,"view":"effective"}),
            RequestAccess::Configuration,
            true,
            false,
        ),
        (
            json!({"ref":"velune://devices/d/schedules/s"}),
            RequestAccess::DeviceSessions,
            false,
            true,
        ),
        (
            json!({"ref":"velune://devices/d/conversations/c"}),
            RequestAccess::Session,
            false,
            true,
        ),
    ] {
        let request: Request =
            serde_json::from_value(json!({"type":"read","arguments":arguments})).unwrap();
        let access = request.remote_access().unwrap();
        assert_eq!(access, expected);
        assert!(Scope::Device.permits_request(access));
        assert_eq!(
            Scope::DeviceConfiguration.permits_request(access),
            configuration
        );
        assert_eq!(Scope::SessionControl.permits_request(access), control);
        assert_eq!(
            sessions.permits_request(access),
            matches!(access, RequestAccess::Session | RequestAccess::Discovery)
        );
    }
    assert!(sessions.permits_session("c", SessionAction::Read));
    assert!(!sessions.permits_session("c", SessionAction::Send));
    assert!(sessions.permits_session("c", SessionAction::Stop));
    assert!(!sessions.permits_session("other", SessionAction::Read));
    assert!(!Scope::DeviceConfiguration.permits_session("c", SessionAction::Read));
    assert!(
        serde_json::from_value::<SessionAccess>(json!({
            "read":true, "send":false, "stop":true, "extra":true
        }))
        .is_err()
    );
}

#[test]
fn preview_accepts_only_gateway_drafts_and_cannot_mutate_configuration() {
    use velune_mcp::{Configure, Request};
    let preview = |value: serde_json::Value| {
        serde_json::from_value::<Configure>(
            json!({"action":"preview","ref":"velune://devices/a/providers/sub","value":value}),
        )
    };
    let value = json!({"kind":"move_limit","route_id":"worker","window_id":"weekly","to":"route"});
    let request = Request::Configure(preview(value).unwrap());
    assert!(!request.mutates());
    assert!(preview(json!({"kind":"provider","name":"new"})).is_err());
    assert!(
        preview(json!({"kind":"budget","budget":{"credits":{"reserveCents":100,"reserve":0}}}))
            .is_err()
    );
}
