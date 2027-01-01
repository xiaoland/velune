use super::*;
use crate::config::{ModelRoute, RoutingStrategy};

#[tokio::test]
async fn local_mcp_uses_ascii_route_ids_and_short_names_but_never_localized_labels() {
    let fixture = mcp_codex_fixture("ipc-route");
    let app = open_control_service(&fixture);
    app.bind_mcp_device("fixture-device".into()).unwrap();
    let configure = |command| {
        app.execute(ClientViewId("settings".into()), command)
            .unwrap()
    };
    let provider = fixture_provider();
    configure(Command::SaveProvider {
        gateway_id: "default".into(),
        provider,
        authentication_edit: crate::AuthenticationEdit::SetApiKey {
            value: "fake".into(),
        },
        quota_authentication_edit: None,
    });
    let add_route = |key: &str| {
        configure(Command::SaveModelRoute {
            gateway_id: "default".into(),
            route: ModelRoute {
                name: "worker".into(),
                record_key: key.into(),
                members: vec!["member".into()],
                strategy: RoutingStrategy::Order,
                weights: Default::default(),
                sticky: Some(true),
                preference: None,
                standby: vec![],
                quota_limits: Default::default(),
                enabled: true,
            },
        })
    };
    add_route("route-key");
    configure(Command::UpsertRuntimeWithExecution {
        runtime: codex_control_runtime(&fixture, "synthetic"),
        execution: crate::RuntimeExecution {
            home: crate::RuntimeHome::Managed { remote_root: None },
            ..Default::default()
        },
    });
    let socket = fixture.0.join("ipc/mcp.sock");
    app.start_local_mcp(Some(socket.clone())).unwrap();
    let mut client = Client::connect(&socket).await;
    let provider_ref = "velune://devices/fixture-device/providers/synthetic";
    let provider = client
        .tool(
            "velune_read",
            json!({"ref":provider_ref,"view":"effective"}),
        )
        .await;
    assert!(provider["result"]["quota"].is_object(), "{provider}");
    let budget = json!({"action":"update","ref":provider_ref,"if_revision":provider["result"]["revision"],
        "value":{"kind":"budget","limits":[],"budget":{"freeModels":["fixture-model"]}}});
    let updated = client.tool("velune_configure", budget.clone()).await;
    assert!(updated["result"]["revision"].is_string(), "{updated}");
    let stale = client.tool("velune_configure", budget).await;
    assert!(stale["error"].is_object(), "{stale}");
    let provider = client
        .tool("velune_read", json!({"ref":provider_ref}))
        .await;
    assert_eq!(
        provider["result"]["budget"]["freeModels"],
        json!(["fixture-model"])
    );
    let parent = "velune://devices/fixture-device/routes/parent";
    let spec = json!({"name":"Parent","strategy":"smart","preference":"freeFirst",
        "members":["route-key"],"weights":{},"sticky":null});
    let create = json!({"action":"create","ref":parent,"expect_absent":"absent",
        "value":{"kind":"route","route":spec}});
    let mut conflicting = create.clone();
    conflicting["value"]["route"]["recordKey"] = json!("other");
    let rejected = client.tool("velune_configure", conflicting).await;
    assert_eq!(rejected["error"]["code"], "invalid_argument", "{rejected}");
    let saved = client.tool("velune_configure", create).await;
    assert!(saved.get("error").is_none(), "{saved}");
    let routes = client.tool("velune_find", json!({"kind":"routes"})).await;
    assert!(
        routes["result"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["ref"] == parent),
        "{routes}"
    );
    let preview = client
        .tool("velune_read", json!({"ref":parent,"view":"effective"}))
        .await;
    assert_eq!(preview["result"]["route"], spec);
    assert_eq!(preview["result"]["id"], "parent");
    assert_eq!(
        preview["result"]["preview"][0]["path"],
        json!(["parent", "route-key"]),
        "{preview}"
    );
    let runtimes = client
        .tool(
            "velune_find",
            json!({"kind":"runtimes","filters":{"runtime_id":"synthetic"}}),
        )
        .await;
    let reference = &runtimes["result"]["items"][0]["ref"];
    let catalog = client
        .tool("velune_read", json!({"ref":reference,"view":"effective"}))
        .await;
    assert!(
        catalog["result"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["model"] == "route-key"
                && m["name"] == "worker"
                && m["effort"]
                    .as_array()
                    .is_some_and(|levels| levels.iter().any(|level| level == "high"))),
        "{catalog}"
    );
    let submission = |model: &str, key: &str| {
        json!({"target":{"runtime_ref":reference,"cwd":&fixture.0},
        "input":{"text":"route test"},"options":{"model":model,"effort":"high"},"idempotency_key":key})
    };
    let bad = client
        .tool("velune_submit", submission("模型路由：worker", "label"))
        .await;
    assert_eq!(bad["error"]["code"], "invalid_argument", "{bad}");
    for model in ["worker", "route-key"] {
        let result = client.tool("velune_submit", submission(model, model)).await;
        assert!(result["result"]["turn_ref"].is_string(), "{model} {result}");
        let done = client.track(json!([result["result"]["turn_ref"]]), 5).await;
        assert_eq!(done["result"]["turns"][0]["state"], "completed", "{done}");
        assert_eq!(
            done["result"]["turns"][0]["turn_settings"]["model"], "route-key",
            "{done}"
        );
    }
    add_route("other-key");
    let rejected = client
        .tool("velune_submit", submission("worker", "ambiguous"))
        .await;
    assert_eq!(rejected["error"]["code"], "ambiguous", "{rejected}");
    assert!(
        rejected["error"]["message"]
            .as_str()
            .unwrap()
            .contains("记录 ID"),
        "{rejected}"
    );
    assert_eq!(
        rejected["error"]["details"]["candidates"],
        json!(["other-key", "route-key"])
    );
    let turns = fs::read_to_string(fixture.0.join("mcp-turns.jsonl")).unwrap();
    assert_eq!(turns.lines().count(), 2);
    for line in turns.lines() {
        let turn: Value = serde_json::from_str(line).unwrap();
        assert_eq!(turn["model"], "fixture-model");
        assert_eq!(turn["effort"], "high");
    }
    drop(client);
    app.close(true).unwrap();
}

#[tokio::test]
async fn local_mcp_uses_the_target_agents_new_session_model_unless_the_caller_selects_one() {
    use crate::config::{NewConversationChoice, RuntimeComposerChoices, TurnChoice};
    let fixture = mcp_codex_fixture("ipc-model");
    let app = open_control_service(&fixture);
    app.bind_mcp_device("fixture-device".into()).unwrap();
    let mut runtime = codex_control_runtime(&fixture, "synthetic");
    let choice = |name: &str| TurnChoice {
        model: Some(crate::ModelSelection::Native {
            provider_id: Some("openai".into()),
            model_id: name.into(),
        }),
        ..Default::default()
    };
    let configure = |runtime| {
        app.execute(
            ClientViewId("settings".into()),
            Command::UpsertRuntimeWithExecution {
                runtime,
                execution: crate::RuntimeExecution {
                    home: crate::RuntimeHome::Managed { remote_root: None },
                    ..Default::default()
                },
            },
        )
        .unwrap();
    };
    runtime
        .set_new_conversation_choice(NewConversationChoice::Chosen {
            choice: choice("fixed-for-target"),
        })
        .unwrap();
    configure(runtime.clone());
    app.execute(
        ClientViewId("settings".into()),
        Command::SetRuntimeComposerChoices {
            choices: RuntimeComposerChoices {
                runtime_id: runtime.id.clone(),
                runtime_type: runtime.type_id,
                last_chosen: choice("last-for-target"),
            },
        },
    )
    .unwrap();
    let socket = fixture.0.join("ipc/mcp.sock");
    app.start_local_mcp(Some(socket.clone())).unwrap();
    let mut client = Client::connect(&socket).await;
    let runtimes = client
        .tool(
            "velune_find",
            json!({"kind":"runtimes","filters":{"runtime_id":"synthetic"}}),
        )
        .await;
    let reference = &runtimes["result"]["items"][0]["ref"];
    let first = client.start(reference, &fixture.0, "first", "fixed").await;
    client.track(json!([first["turn_ref"]]), 5).await;
    let explicit = client
        .tool(
            "velune_submit",
            json!({"target":{"runtime_ref":reference,"cwd":&fixture.0},
               "input":{"text":"override"},"options":{"model":"synthetic-native"},
               "idempotency_key":"explicit"}),
        )
        .await;
    assert!(explicit["result"]["turn_ref"].is_string(), "{explicit}");
    client
        .track(json!([explicit["result"]["turn_ref"]]), 5)
        .await;
    runtime
        .set_new_conversation_choice(NewConversationChoice::LastChosen)
        .unwrap();
    configure(runtime);
    let draft = client.tool(
        "velune_conversation",
        json!({"action":"create_draft","runtime_ref":reference,"cwd":&fixture.0,"idempotency_key":"draft"}),
    ).await;
    assert_eq!(draft["result"]["state"], "draft", "{draft}");
    let models: Vec<Value> = fs::read_to_string(fixture.0.join("mcp-models.jsonl"))
        .unwrap()
        .lines()
        .map(|v| serde_json::from_str(v).unwrap())
        .collect();
    assert_eq!(
        models,
        ["fixed-for-target", "synthetic-native", "last-for-target"]
    );

    let follow = client
        .tool(
            "velune_submit",
            json!({"target":{"conversation_ref":first["conversation_ref"]},
               "input":{"text":"follow"},"idempotency_key":"follow"}),
        )
        .await;
    assert!(follow["result"]["turn_ref"].is_string(), "{follow}");
    let done = client.track(json!([follow["result"]["turn_ref"]]), 5).await;
    assert_eq!(done["result"]["turns"][0]["state"], "completed", "{done}");
    let turns = fs::read_to_string(fixture.0.join("mcp-turns.jsonl")).unwrap();
    let models = turns
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["model"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        models,
        ["fixed-for-target", "synthetic-native", "fixed-for-target"]
    );
    drop(client);
    app.close(true).unwrap();
}

#[tokio::test]
async fn local_mcp_devin_catalog_and_explicit_model_work_from_a_cold_start() {
    for discover in [false, true] {
        let (fixture, app, socket) = devin_service();
        let mut client = Client::connect(&socket).await;
        let runtime = "velune://devices/fixture-device/runtimes/target";
        if discover {
            let read = client
                .tool("velune_read", json!({"ref":runtime,"view":"effective"}))
                .await;
            let fact = &read["result"];
            assert_eq!(fact["effective"]["gateway"], Value::Null);
            assert_eq!(fact["providers"], json!([]));
            assert!(
                fact["permission_modes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| m["id"] == "plan")
            );
            assert_eq!(fact["permission_mode_source"], "agent_default");
            assert_eq!(fact["default_permission_mode"], "accept-edits");
            let cached = client
                .tool("velune_read", json!({"ref":runtime,"view":"effective"}))
                .await;
            assert_eq!(cached["result"]["default_permission_mode"], "accept-edits");
            assert_eq!(fact["models"][0]["model"], "native", "{read}");
            assert_eq!(fact["models"][0]["effort"], json!(["brief"]));
            assert_eq!(fact["models"][1]["model"], "configured");
            assert!(fact["models"][1].get("effort").is_none());
        }
        let submit = |model: &str| {
            json!({"target":{"runtime_ref":runtime,"cwd":&fixture.0},
            "input":{"text":"continue"},"options":{"model":model,"effort":"full","permission_mode":"plan"},"idempotency_key":model})
        };
        if discover {
            let failure = client.tool("velune_submit", submit("unknown")).await;
            assert_eq!(
                failure["error"]["details"]["candidates"],
                json!(["native", "configured"]),
                "{failure}"
            );
            assert!(!fixture.0.join("submissions").exists());
        }
        let receipt = client.tool("velune_submit", submit("configured")).await;
        assert!(receipt["result"]["turn_ref"].is_string(), "{receipt}");
        let done = client
            .track(json!([receipt["result"]["turn_ref"]]), 5)
            .await;
        assert_eq!(done["result"]["turns"][0]["state"], "completed", "{done}");
        assert_eq!(
            done["result"]["turns"][0]["turn_settings"]["model"], "configured",
            "{done}"
        );
        let settings = &done["result"]["turns"][0]["turn_settings"];
        assert_eq!(settings["effort"], "full");
        assert_eq!(settings["permission_mode"], "plan");
        assert_eq!(
            fs::read_to_string(fixture.0.join("permission")).unwrap(),
            "plan"
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("submissions")).unwrap(),
            "configured full\n"
        );
        drop(client);
        app.close(true).unwrap();
    }
}

#[tokio::test]
async fn local_mcp_devin_uses_the_saved_permission_and_keeps_a_late_steer_receipt() {
    let (fixture, app, socket) = devin_service_with_permission(Some("ask"));
    let mut client = Client::connect(&socket).await;
    let runtime = json!("velune://devices/fixture-device/runtimes/target");
    let read = client
        .tool("velune_read", json!({"ref":runtime,"view":"effective"}))
        .await;
    assert_eq!(read["result"]["default_permission_mode"], "ask", "{read}");
    assert_eq!(read["result"]["permission_mode_source"], "configured");
    let task = client.start(&runtime, &fixture.0, "start", "create").await;
    assert_eq!(fixture.0.read("permission"), "ask");
    assert_eq!(fixture.0.read("submissions"), "configured full\n");
    let turn = &task["turn_ref"];
    let steer = json!({"target":{"turn_ref":turn,"policy":"steer"},
        "input":{"text":"finish first"}, "idempotency_key":"insert"});
    let receipt = client.tool("velune_submit", steer.clone()).await;
    assert_eq!(receipt["result"]["state"], "steered", "{receipt}");
    assert_eq!(client.tool("velune_submit", steer).await, receipt);
    let tracking = client.track(json!([turn]), 5).await;
    assert_eq!(
        tracking["result"]["turns"][0]["state"], "completed",
        "{tracking}"
    );
    assert_eq!(fixture.0.read("prompts"), "start\nfinish first\n");
    drop(client);
    app.close(true).unwrap();
}

#[tokio::test]
async fn local_mcp_explains_an_invalid_permission_before_creating_a_session() {
    let (fixture, app, socket) = devin_service();
    let mut client = Client::connect(&socket).await;
    let bad = json!({"target":{"runtime_ref":"velune://devices/fixture-device/runtimes/target","cwd":&fixture.0},
        "input":{"text":"continue"},"options":{"permission_mode":"read-only"},"idempotency_key":"bad-mode"});
    let result = client.tool("velune_submit", bad).await;
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("accept-edits"),
        "{result}"
    );
    assert_eq!(result["error"]["details"]["cause"]["class"], "unsupported");
    assert!(result["error"]["details"]["created_conversation_ref"].is_null());
    assert!(!fixture.0.join("prompts").exists());
    drop(client);
    app.close(true).unwrap();
}

#[tokio::test]
async fn local_mcp_effective_preserves_the_native_catalog_failure() {
    let (fixture, app, socket) = devin_service();
    std::fs::write(fixture.0.join("fail-catalog"), "").unwrap();
    let mut client = Client::connect(&socket).await;
    let read = client
        .tool(
            "velune_read",
            json!({
                "ref":"velune://devices/fixture-device/runtimes/target","view":"effective"
            }),
        )
        .await;
    let fact = &read["result"];
    assert_eq!(
        fact["model_catalog_status"], "model_catalog_unavailable",
        "{read}"
    );
    let cause = &fact["model_catalog_error"]["details"]["cause"];
    assert!(cause["code"].is_string(), "{read}");
    assert!(cause.to_string().contains("catalog unavailable"), "{read}");
    assert!(cause.to_string().contains("-32010"), "{read}");
    drop(client);
    app.close(true).unwrap();
}

fn fixture_provider() -> crate::ProviderDraft {
    let mut provider = crate::ProviderDraft {
        id: "synthetic".into(),
        name: "Fixture".into(),
        protocol: crate::config::Protocol::Responses,
        endpoint: "http://127.0.0.1:9/v1".into(),
        execution_backend: crate::config::ExecutionBackend::Http,
        request_profile: crate::config::RequestProfile::Native,
        codex_client_version: None,
        authentication_source: crate::ProviderAuthenticationSource::ApiKey,
        quota_source: crate::config::ProviderQuotaSource::None,
        budget: None,
        quota_limits: vec![],
        models: vec![],
        enabled: true,
    };
    provider.models.push(velune_application_api::ProviderModel {
        record_key: "member".into(),
        provider_model_id: "fixture-model".into(),
        nickname: String::new(),
        icon: None,
        context_window: None,
        max_output_tokens: None,
        reasoning_levels: Some(vec!["high".into()]),
        request_parameters: None,
    });
    provider
}

#[tokio::test]
async fn local_mcp_previews_and_transfers_limits_without_losing_the_provider_balance() {
    let fixture = mcp_codex_fixture("mcp-quota");
    let app = open_control_service(&fixture);
    app.bind_mcp_device("fixture-device".into()).unwrap();
    let mut provider = fixture_provider();
    provider.endpoint = "https://api.openai.com/v1".into();
    let setup = |cmd| app.execute(ClientViewId("settings".into()), cmd).unwrap();
    setup(Command::SaveProvider {
        gateway_id: "default".into(),
        provider,
        authentication_edit: crate::AuthenticationEdit::SetApiKey {
            value: "fixture-only".into(),
        },
        quota_authentication_edit: None,
    });
    setup(Command::SaveModelRoute {
        gateway_id: "default".into(),
        route: serde_json::from_value(json!({
            "name":"worker","recordKey":"worker","members":["member"],"strategy":"smart",
            "preference":"freeFirst","weights":{},"sticky":false
        }))
        .unwrap(),
    });
    let socket = fixture.0.join("ipc/mcp.sock");
    app.start_local_mcp(Some(socket.clone())).unwrap();
    let mut c = Client::connect(&socket).await;
    let p = "velune://devices/fixture-device/providers/synthetic";
    let r = "velune://devices/fixture-device/routes/worker";
    let read = |key: &str| json!({"ref":key,"view":"effective"});
    let initial = c.tool("velune_read", read(p)).await;
    assert_eq!(
        initial["result"]["billing"]["service"], "openAi",
        "{initial}"
    );
    assert_eq!(initial["result"]["billing"]["configured"], false);
    assert_eq!(initial["result"]["can_report_usd_balance"], false);
    assert!(!initial.to_string().contains("fixture-only"));
    let mut draft = json!({"action":"preview","ref":p,"value":{"kind":"budget","budget":{
        "credits":{"reserveCents":100,"balanceCents":15610,"asOfMs":1234}
    }}});
    let missing = c.tool("velune_configure", draft.clone()).await;
    assert_eq!(
        missing["error"]["details"]["missing_model_ids"],
        json!(["fixture-model"]),
        "{missing}"
    );
    draft["value"]["budget"]["rates"] = json!([{"modelId":"fixture-model","inputCentsPerMillion":200,"outputCentsPerMillion":1000}]);
    let commit = |value: Value, rev: &Value| json!({"action":"update","ref":p,"if_revision":rev,"value":value});
    let saved = c
        .tool(
            "velune_configure",
            commit(draft["value"].clone(), &initial["result"]["revision"]),
        )
        .await;
    assert_eq!(saved["result"]["changes"][0]["field"], "budget", "{saved}");
    let rule = json!({"windowId":"window:604800","maxUsedPercent":100,"dailyPercent":14});
    let update = commit(
        json!({"kind":"budget","limits":[rule]}),
        &saved["result"]["revision"],
    );
    let applied = c.tool("velune_configure", update).await;
    let move_rule =
        json!({"kind":"move_limit","window_id":"window:604800","route_id":"worker","to":"route"});
    let preview = c
        .tool(
            "velune_configure",
            json!({"action":"preview","ref":p,"value":move_rule}),
        )
        .await;
    let dry = &preview["result"];
    assert_eq!(dry["saved"], false, "{preview}");
    assert_eq!(dry["revision"], applied["result"]["revision"]);
    assert_eq!(dry["credit_protection"]["spendable_cents"], 15510);
    let row = &dry["routes"][0]["preview"][0];
    assert_eq!(row["limits"][0]["source_ref"], r, "{preview}");
    assert_eq!(row["provider_ref"], p);
    assert_eq!(row["model_id"], "fixture-model");
    let unchanged = c.tool("velune_read", read(p)).await;
    assert_eq!(unchanged["result"]["limits"][0]["dailyPercent"], 14);
    assert_eq!(
        unchanged["result"]["budget"]["credits"]["reserveCents"],
        100
    );
    let request = commit(move_rule, &dry["revision"]);
    let moved = c.tool("velune_configure", request.clone()).await;
    assert_eq!(moved["result"]["changes"], dry["changes"], "{moved}");
    assert_eq!(moved["result"]["routes"][0]["ref"], r);
    assert_eq!(
        moved["result"]["credit_protection"],
        dry["credit_protection"]
    );
    assert_eq!(dry["changes"].as_array().unwrap().len(), 2);
    let stale = c.tool("velune_configure", request).await;
    assert_eq!(stale["error"]["code"], "revision_conflict", "{stale}");
    let now = c.tool("velune_read", read(p)).await;
    assert_eq!(now["result"]["limits"], json!([]));
    assert_eq!(now["result"]["credit_protection"]["balance_cents"], 15610);
    let route = c.tool("velune_read", read(r)).await;
    assert_eq!(
        route["result"]["route"]["quotaLimits"]["synthetic"][0]["dailyPercent"],
        14
    );
    let new_rule = commit(
        json!({"kind":"budget","limits":[rule],"budget":{"credits":{"reserveCents":500}}}),
        &now["result"]["revision"],
    );
    let changed = c.tool("velune_configure", new_rule).await;
    let conflict=c.tool("velune_configure",commit(json!({"kind":"move_limit","window_id":"window:604800","route_id":"worker","to":"provider"}),&changed["result"]["revision"])).await;
    assert!(conflict["error"].is_object(), "{conflict}");
    let kept = c.tool("velune_read", read(p)).await;
    assert_eq!(kept["result"]["limits"][0]["dailyPercent"], 14);
    assert_eq!(
        kept["result"]["credit_protection"]["spendable_cents"],
        15110
    );
    let kept = c.tool("velune_read", read(r)).await;
    assert_eq!(
        kept["result"]["route"]["quotaLimits"]["synthetic"][0]["dailyPercent"],
        14
    );
    let validated = c
        .tool("velune_configure", json!({"action":"validate","ref":r}))
        .await;
    assert_eq!(
        validated["result"]["last_validation"]["result"], "gateway_configuration_valid",
        "{validated}"
    );
    let expired = c
        .tool(
            "velune_configure",
            json!({"action":"preview","ref":p,
                "value":{"kind":"budget","budget":{"credits":{"expiresAtMs":2000}}}
            }),
        )
        .await;
    assert_eq!(
        expired["result"]["credit_protection"]["state"], "expired",
        "{expired}"
    );
    assert!(expired["result"]["credit_protection"]["balance_cents"].is_null());
    let bad = c
        .tool(
            "velune_configure",
            json!({"action":"preview","ref":r,"value":{"kind":"route",
        "route":{"name":"worker","members":["missing"],"strategy":"smart","weights":{}}}}),
        )
        .await;
    assert!(bad["error"].is_object(), "{bad}");
    let clear = c
        .tool(
            "velune_configure",
            commit(
                json!({"kind":"budget","clear_budget":true}),
                &kept["result"]["revision"],
            ),
        )
        .await;
    assert_eq!(
        clear["result"]["changes"].as_array().unwrap().len(),
        1,
        "{clear}"
    );
    let protected = c.tool("velune_read", read(p)).await;
    assert!(protected["result"]["budget"].is_null());
    assert_eq!(protected["result"]["limits"][0]["dailyPercent"], 14);
    drop(c);
    app.close(true).unwrap();
}
