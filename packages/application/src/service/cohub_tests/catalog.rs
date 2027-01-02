use super::*;

#[test]
fn removing_an_agent_uses_the_exact_address_and_preserves_idempotence() {
    let operations: [fn(String) -> Command; 2] = [
        |id| Command::DeleteRuntime { id },
        |harness_id| Command::DeleteAgentHarness { harness_id },
    ];
    for operation in operations {
        let root = TempRoot::new("cohub-address-delete-matrix");
        let app = open_cohub_agent_fixture(&root);
        let view = ClientViewId("cohub-four-removal-addresses".into());
        let agent = imported_cohub_agent(&root, &app, &view);
        let execute = |command| app.execute(view.clone(), command);
        for (address, retains_account, retains_agent) in [
            ("unknown-removal-agent", true, true),
            ("cohub-1#claude@rt-old", true, true),
            (agent.id.as_str(), true, false),
            ("cohub-1", false, false),
        ] {
            execute(operation(address.into())).unwrap();
            let Response::ReadConfiguration(configuration) =
                execute(Command::ReadConfiguration).unwrap()
            else {
                panic!("expected a runtime configuration");
            };
            let contains = |id| {
                configuration
                    .runtime_instances
                    .iter()
                    .any(|runtime| runtime.id == id)
            };
            assert_eq!(contains("cohub-1"), retains_account, "{address}");
            assert_eq!(contains(&agent.id), retains_agent, "{address}");
        }
    }
}

#[test]
fn upserts_preserve_new_native_ids_and_the_cohub_registration_boundary() {
    let root = TempRoot::new("cohub-address-upsert-matrix");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-four-upsert-addresses".into());
    let agent = imported_cohub_agent(&root, &app, &view);
    let execute = |command| app.execute(view.clone(), command);
    let Response::ReadConfiguration(configuration) = execute(Command::ReadConfiguration).unwrap()
    else {
        panic!("expected a runtime configuration");
    };
    let account = configuration
        .runtime_instances
        .into_iter()
        .find(|runtime| runtime.id == "cohub-1")
        .unwrap();
    let mut native = account.clone();
    native.id = "new-runtime-fixture".into();
    native.type_id = crate::config::RuntimeKind::Acp;
    native.name = "New runtime fixture".into();
    native.enabled = false;
    native.settings = std::collections::BTreeMap::from([
        ("binary".into(), "/usr/bin/false".into()),
        (
            "agentDir".into(),
            root.dir("native-acp").to_string_lossy().into_owned(),
        ),
    ]);
    for (address, source) in [
        (account.id.as_str(), &account),
        (agent.id.as_str(), &agent),
        (&*native.id, &native),
        ("cohub-1#claude@rt-old", &agent),
    ] {
        let mut runtime = source.clone();
        runtime.id = address.into();
        let execution = crate::RuntimeExecution::default();
        let plain = execute(Command::UpsertRuntime {
            runtime: runtime.clone(),
        });
        let execution_result = execute(Command::UpsertRuntimeWithExecution { runtime, execution });
        if address == "cohub-1#claude@rt-old" {
            let Err(error) = plain else {
                panic!("an unlisted registration was imported");
            };
            assert_eq!(
                error.message,
                "Cohub 当前未列出此运行时上的这个 Harness，无法导入"
            );
            let Err(error) = execution_result else {
                panic!("an old Cohub registration accepted native execution");
            };
            assert_eq!(error.code, "cohub_registration_mismatch");
            continue;
        }
        let Response::UpsertRuntime(update) = plain.unwrap() else {
            panic!("expected a runtime update");
        };
        assert!(
            update
                .runtime_instances
                .iter()
                .any(|row| row.id == address && row.name == source.name)
        );
        if address == agent.id {
            let Err(error) = execution_result else {
                panic!("a Cohub registration accepted native execution");
            };
            assert!(
                error.message.contains(&agent.name)
                    && error.message.contains("需要 Velune 配置的运行时")
            );
        } else {
            let Response::UpsertRuntimeWithExecution(update) = execution_result.unwrap() else {
                panic!("expected an update to the execution binding");
            };
            assert!(update.runtime_instances.iter().any(|row| row.id == address));
        }
    }
    let make_acp = |id: &str| crate::config::RuntimeInstance {
        id: id.into(),
        ..native.clone()
    };
    let launch = crate::AcpLaunch {
        args: vec!["fixture-arg".into()],
        environment: Default::default(),
    };
    for address in [
        &*native.id,
        "cohub-1#claude@rt-9",
        "new-acp-runtime-fixture",
        "cohub-1#claude@rt-old",
    ] {
        let result = execute(Command::UpsertAcpRuntime {
            runtime: make_acp(address),
            execution: Default::default(),
            launch: launch.clone(),
        });
        match (address, result) {
            ("cohub-1#claude@rt-9", Err(error)) => assert!(
                error.message.contains(&agent.name)
                    && error.message.contains("需要 Velune 配置的运行时")
            ),
            ("cohub-1#claude@rt-old", Err(error)) => {
                assert_eq!(error.code, "cohub_registration_mismatch")
            }
            (_, Ok(Response::UpsertAcpRuntime(_))) => {
                let Response::ReadAcpLaunch(saved) = execute(Command::ReadAcpLaunch {
                    runtime_id: address.into(),
                })
                .unwrap() else {
                    panic!("expected an ACP launch record");
                };
                assert_eq!(saved, launch);
            }
            (_, Err(error)) => panic!("{address}: {error}"),
            (_, Ok(_)) => panic!("expected an ACP update for {address}"),
        }
    }
}

#[test]
fn harness_discovery_and_import_use_the_environment_and_agent_namespaces() {
    use velune_application_api::{AgentHarnessInput, HarnessHomePolicy};
    let root = TempRoot::new("cohub-harness-addresses");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-harness-address-matrix".into());
    let imported = imported_cohub_agent(&root, &app, &view);
    let execute = |command| app.execute(view.clone(), command);
    let mut selected = None;
    for address in [
        "local",
        "cohub-1@rt-9",
        "unknown-discovery-environment",
        "cohub-1@rt-old",
    ] {
        match (
            address,
            execute(Command::DiscoverAgentHarnesses {
                runtime_id: address.into(),
            }),
        ) {
            ("local", Ok(Response::DiscoverAgentHarnesses(items))) => {
                assert!(items.iter().all(
                    |item| item.harness.runtime_id == address && !item.harness.id.contains('#')
                ));
            }
            ("cohub-1@rt-9", Ok(Response::DiscoverAgentHarnesses(mut items))) => {
                assert_eq!(items.len(), 1);
                let item = items.remove(0);
                assert!(item.already_configured);
                assert_eq!(item.harness.id, imported.id);
                assert_eq!(item.harness.runtime_id, address);
                selected = Some(item.harness);
            }
            ("unknown-discovery-environment" | "cohub-1@rt-old", Err(error)) => {
                assert!(error.message.contains(address) && error.message.contains("找不到"))
            }
            (_, Err(error)) => panic!("discover {address}: {error}"),
            (_, Ok(_)) => panic!("unexpected discovery result for {address}"),
        }
    }
    let native = AgentHarnessInput {
        id: "installed-harness".into(),
        name: "Synthetic native harness".into(),
        enabled: false,
        type_id: crate::config::RuntimeKind::Acp,
        gateway_id: "default".into(),
        runtime_id: "local".into(),
        home: HarnessHomePolicy::Inherit,
        settings: std::collections::BTreeMap::from([
            ("binary".into(), "/usr/bin/false".into()),
            (
                "agentDir".into(),
                root.dir("native-harness").to_string_lossy().into_owned(),
            ),
        ]),
        launch: None,
    };
    execute(Command::UpsertAgentHarness {
        harness: native.clone(),
    })
    .unwrap();
    let current = selected.unwrap();
    for (address, original) in [
        (&*native.id, &native),
        (&*current.id, &current),
        ("new-harness", &native),
        ("cohub-1#claude@rt-old", &current),
    ] {
        let harness = AgentHarnessInput {
            id: address.into(),
            ..original.clone()
        };
        let result = execute(Command::UpsertAgentHarness { harness });
        match (address, result) {
            ("cohub-1#claude@rt-old", Err(error)) => assert_eq!(
                error.message,
                "Cohub 当前未列出此运行时上的这个 Harness，无法导入"
            ),
            (_, Ok(Response::UpsertAgentHarness(update))) => assert!(
                update
                    .runtime_instances
                    .iter()
                    .any(|item| item.id == address && item.name == original.name)
            ),
            (_, Err(error)) => panic!("import {address}: {error}"),
            (_, Ok(_)) => panic!("unexpected import result for {address}"),
        }
    }
}

#[test]
fn browser_filter_retains_saved_native_ids_and_rejects_derived_agent_ids() {
    let root = TempRoot::new("cohub-address-browser-filter");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-browser-filter-addresses".into());
    let agent = imported_cohub_agent(&root, &app, &view);
    let execute = |command| app.execute(view.clone(), command);
    let mut saved = None;
    for address in [
        "cohub-1",
        "unknown-filter-agent",
        &agent.id,
        "cohub-1#claude@rt-old",
    ] {
        let result = execute(Command::SetConversationBrowserPreferences {
            preferences: crate::config::ConversationBrowserPreferences {
                runtime_id: Some(address.into()),
                ..Default::default()
            },
        });
        match (address, result) {
            (
                "cohub-1" | "unknown-filter-agent",
                Ok(Response::SetConversationBrowserPreferences(configuration)),
            ) => {
                saved = Some(address);
                assert_eq!(
                    configuration
                        .conversation_browser_preferences
                        .runtime_id
                        .as_deref(),
                    saved
                );
            }
            ("cohub-1#claude@rt-9", Err(error)) => assert!(
                error.message.contains(&agent.name)
                    && error.message.contains("需要 Velune 配置的运行时")
            ),
            ("cohub-1#claude@rt-old", Err(error)) => {
                assert_eq!(error.code, "cohub_registration_mismatch")
            }
            (_, Err(error)) => panic!("{address}: {error}"),
            (_, Ok(_)) => panic!("unexpected browser filter result for {address}"),
        }
        let Response::ReadConfiguration(configuration) =
            execute(Command::ReadConfiguration).unwrap()
        else {
            panic!("expected a configuration snapshot");
        };
        assert_eq!(
            configuration
                .conversation_browser_preferences
                .runtime_id
                .as_deref(),
            saved
        );
    }
}

#[test]
fn load_more_expands_only_the_group_of_a_current_conversation_source() {
    use velune_application_api::{
        ConversationBrowserGrouping, ConversationBrowserLimits, ConversationBrowserPreferences,
        ConversationGroupKey,
    };
    for address in [
        "cohub-1",
        "cohub-1#claude@rt-9",
        "unknown-page-agent",
        "cohub-1#claude@rt-old",
    ] {
        let root = TempRoot::new("cohub-browser-page-addresses");
        root.write("many-history", b"");
        fs::write(
            root.join("cohub_history.mjs"),
            include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
        )
        .unwrap();
        let app = open_cohub_agent_fixture(&root);
        let view = ClientViewId("cohub-four-pagination-addresses".into());
        import_cohub_fixture_agent(&root, &app, &view);
        let execute = |command| app.execute(view.clone(), command);
        execute(Command::SetConversationBrowserLimits {
            limits: ConversationBrowserLimits { page: 1, total: 5 },
        })
        .unwrap();
        let Response::SetConversationBrowserPreferences(initial) =
            execute(Command::SetConversationBrowserPreferences {
                preferences: ConversationBrowserPreferences {
                    grouping: ConversationBrowserGrouping::Runtime,
                    ..Default::default()
                },
            })
            .unwrap()
        else {
            panic!("expected grouped conversations");
        };
        let key = ConversationGroupKey::Runtime {
            runtime_id: "cohub-1".into(),
        };
        let loaded = |snapshot: crate::ConfigurationSnapshot| {
            let group = snapshot
                .conversation_groups
                .iter()
                .find(|group| group.key == key)
                .unwrap();
            assert_eq!(group.total, 5);
            group.loaded
        };
        assert_eq!(loaded(initial), 1);
        match (
            address,
            execute(Command::LoadMoreConversations {
                group: ConversationGroupKey::Runtime {
                    runtime_id: address.into(),
                },
            }),
        ) {
            ("unknown-page-agent", Err(error)) => {
                assert!(error.message.ends_with("（代理地址：unknown-page-agent）"))
            }
            ("cohub-1#claude@rt-old", Err(error)) => {
                assert_eq!(error.code, "cohub_registration_mismatch")
            }
            ("cohub-1" | "cohub-1#claude@rt-9", Ok(Response::LoadMoreConversations(snapshot))) => {
                assert_eq!(loaded(snapshot), 2)
            }
            (_, Err(error)) => panic!("{address}: {error}"),
            (_, Ok(_)) => panic!("unexpected pagination for {address}"),
        }
    }
}

#[test]
fn cohub_catalogs_share_spaces_and_invalidate_on_configuration_and_logout() {
    let root = TempRoot::new("cohub-space-catalog-cache");
    fs::write(
        root.join("cohub_history.mjs"),
        r#"
import json, pathlib, sys, time
root = pathlib.Path(__file__).parent
request = json.load(sys.stdin)
if request["operation"] == "models":
    space = request.get("spaceId", "home")
    with (root / "reads").open("a") as log:
        log.write(space + "\n")
    if space == "retry" and not (root / "failed").exists():
        (root / "failed").touch()
        raise RuntimeError("temporary catalog failure")
    if space == "slow":
        (root / "slow-entered").touch()
        deadline = time.monotonic() + 10
        while not (root / "release-slow").exists() and time.monotonic() < deadline:
            time.sleep(.01)
    endpoint = request["apiBaseUrl"] or "original"
    result = {"models":[{"id":space, "name":space+" "+endpoint}]}
elif request["operation"] == "list":
    result = {"defaultProjectId":"landing", "projects":[], "assignments":{}, "conversations":[]}
elif request["operation"] == "list_active":
    result = {"activeConversationIds":[]}
else:
    raise AssertionError(request["operation"])
print(json.dumps(result))
"#,
    )
    .unwrap();
    fs::write(
        root.join("cohub_auth.mjs"),
        r#"
import json, sys
request = json.load(sys.stdin)
assert request["operation"] == "logout"
print(json.dumps({"configured":False, "endpoint":request["apiBaseUrl"],
                  "canLogin":True, "canLogout":False}))
"#,
    )
    .unwrap();
    let app = ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let save = |endpoint: Option<&str>| {
        let mut settings = serde_json::json!({
            "binary":"/usr/bin/false","nodeBinary":root.executable("cohub-python-node", velune_test_support::COHUB_PYTHON_NODE),"agentDir":root.to_path_buf(),
        });
        if let Some(endpoint) = endpoint {
            settings["apiBaseUrl"] = endpoint.into();
        }
        app.execute(ClientViewId("catalog-settings".into()), Command::UpsertRuntime {
            runtime: serde_json::from_value(serde_json::json!({
                "id":"cloud","name":"Cohub","enabled":true,"typeId":"cohub-10","gatewayId":"default",
                "settings":settings,
            })).unwrap(),
        }).unwrap();
    };
    let read_catalog = |view: &str, conversation_id: Option<&str>| {
        app.execute(
            ClientViewId(view.into()),
            Command::ReadRuntimeModels {
                runtime_id: "cloud".into(),
                conversation_id: conversation_id.map(str::to_owned),
                project: None,
                model_id: None,
                mode: Default::default(),
            },
        )
        .map(|response| match response {
            Response::ReadRuntimeModels(models) => models,
            _ => panic!("Cohub models response"),
        })
    };
    let read = |view, conversation_id| {
        read_catalog(view, conversation_id)
            .map(|models| models.retained_models().unwrap_or_default()[0].name.clone())
    };
    let now = Instant::now();
    let clock = |elapsed| {
        app.sender
            .send(Job::ExecutableContinuation(Box::new(move |owner| {
                owner.application.runtime.set_catalog_clock((
                    now + Duration::from_secs(elapsed),
                    1000 + elapsed as i64 * 1000,
                ));
            })))
            .unwrap();
    };
    clock(0);
    save(None);
    assert_eq!(read("first", Some("cloud:a/one")).unwrap(), "a original");
    assert_eq!(read("second", Some("cloud:a/two")).unwrap(), "a original");
    assert_eq!(read("second", Some("cloud:b/one")).unwrap(), "b original");
    assert_eq!(read("first", None).unwrap(), "home original");
    assert_eq!(read("second", None).unwrap(), "home original");
    let failed = read_catalog("retry", Some("cloud:retry/one")).unwrap();
    assert!(failed.last_good.is_none() && failed.failure.is_some() && failed.attempt.is_none());
    assert_eq!(
        read_catalog("retry", Some("cloud:retry/one")).unwrap(),
        failed
    );
    clock(1);
    assert_eq!(
        read("retry", Some("cloud:retry/one")).unwrap(),
        "retry original"
    );
    let requests = || fs::read_to_string(root.join("reads")).unwrap();
    assert_eq!(requests(), "a\nb\nhome\nretry\nretry\n");

    let endpoint = "https://different.example";
    save(Some(endpoint));
    assert_eq!(
        read("first", Some("cloud:a/one")).unwrap(),
        format!("a {endpoint}")
    );
    app.execute(
        ClientViewId("catalog-settings".into()),
        Command::LogoutRuntimeAuthentication {
            runtime_id: "cloud".into(),
        },
    )
    .unwrap();
    assert_eq!(
        read("second", Some("cloud:a/two")).unwrap(),
        format!("a {endpoint}")
    );
    assert_eq!(requests(), "a\nb\nhome\nretry\nretry\na\na\n");

    std::thread::scope(|scope| {
        let slow = scope.spawn(|| read("slow", Some("cloud:slow/one")));
        until(|| root.join("slow-entered").exists().then_some(()));
        let (reply, result) = mpsc::channel();
        scope.spawn(move || {
            reply.send(read("fast", Some("cloud:fast/one"))).unwrap();
        });
        let fast = result.recv_timeout(Duration::from_secs(3));
        assert_eq!(fast.unwrap().unwrap(), format!("fast {endpoint}"));
        save(Some("https://replacement.example"));
        fs::write(root.join("release-slow"), "").unwrap();
        let error = slow
            .join()
            .unwrap()
            .expect_err("old endpoint result installed");
        assert_eq!(crate::Failure::from(error).class(), FailureClass::Stale);
        assert_eq!(
            read("slow", Some("cloud:slow/one")).unwrap(),
            "slow https://replacement.example"
        );
    });
}
