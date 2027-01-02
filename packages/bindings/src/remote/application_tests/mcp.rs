use super::*;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
};

struct Host {
    endpoint: Arc<VeluneRemoteEndpoint>,
    app: Arc<VeluneApplication>,
    service: ApplicationService,
}

impl Host {
    fn new(root: &TempRoot, name: &str) -> Self {
        let app = VeluneApplication::open(BindingOptions {
            home_directory: root.dir(format!("{name}-app")).display().to_string(),
            resources_directory: root.display().to_string(),
        })
        .unwrap();
        let Some(Backend::Local(service)) = app.lock().unwrap().clone() else {
            unreachable!()
        };
        crate::remote::mcp_fixture::install(
            &service,
            ClientViewId("seed".into()),
            &root.dir(name),
            name,
        );
        let endpoint =
            VeluneRemoteEndpoint::open(endpoint_options(root, name), Some(app.clone())).unwrap();
        Self {
            endpoint,
            app,
            service,
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.endpoint.shutdown();
        let _ = self.app.shutdown_stopping_work();
    }
}

struct LocalClient(BufReader<UnixStream>);

impl LocalClient {
    fn open(root: &TempRoot, service: &ApplicationService) -> Self {
        let socket = root.join("ipc/mcp.sock");
        service.start_local_mcp(Some(socket.clone())).unwrap();
        let stream = UnixStream::connect(socket).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut client = Self(BufReader::new(stream));
        client.rpc("initialize",json!({"protocolVersion":"2025-11-25","capabilities":{"tasks":{}},"clientInfo":{"name":"outside","version":"1"}}));
        writeln!(
            client.0.get_mut(),
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .unwrap();
        client
    }

    fn rpc(&mut self, method: &str, params: Value) -> Value {
        let message = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        writeln!(self.0.get_mut(), "{message}").unwrap();
        loop {
            let mut line = String::new();
            self.0.read_line(&mut line).unwrap();
            let reply: Value = serde_json::from_str(&line).unwrap();
            if reply.get("id").is_some() {
                assert!(reply["error"].is_null(), "{reply}");
                return reply["result"].clone();
            }
        }
    }

    fn extension(&mut self, method: &str, mut arguments: Value) -> Value {
        arguments["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientInfo":{"name":"outside","version":"1"},
            "io.modelcontextprotocol/clientCapabilities":{"extensions":{"io.modelcontextprotocol/tasks":{}}}
        });
        self.rpc(method, arguments)
    }

    fn tool(&mut self, name: &str, arguments: Value) -> Value {
        let reply = self.rpc("tools/call", json!({"name":name,"arguments":arguments}));
        let payload = &reply["structuredContent"];
        assert!(payload["result"].is_object(), "{name}: {reply}");
        payload["result"].clone()
    }
}

fn pair(local: &Host, other: &Host) -> String {
    let invite = other.endpoint.create_invitation(60).unwrap();
    let pending = local.endpoint.begin_pairing(invite.encoded).unwrap();
    let id = other.endpoint.descriptor().unwrap().endpoint_id;
    other
        .endpoint
        .approve_pairing(
            pending.attempt_id,
            local.endpoint.descriptor().unwrap().endpoint_id,
        )
        .unwrap();
    local.endpoint.pairing_status(id.clone()).unwrap();
    id
}

#[test]
fn enabling_mcp_in_the_selected_devices_library_writes_its_own_helper_only() {
    use velune_application_api::{ResourceSyncState, TemplateApplyTarget, VELUNE_MCP_RESOURCE_ID};
    let root = TempRoot::new("mcp-library");
    let local = Host::new(&root, "local");
    let host = Host::new(&root, "host");
    let socket = root.join("host-ipc/mcp.sock");
    let helper = root
        .join("host/Velune.app/Contents/Helpers/velune")
        .display()
        .to_string();
    host.service
        .start_local_mcp_with_helper(Some(socket.clone()), Some(helper.clone()))
        .unwrap();
    let id = pair(&local, &host);
    let proxy = local.endpoint.connect(id, "library".into()).unwrap();
    let state = || {
        proxy
            .resource_catalog()
            .unwrap()
            .statuses
            .into_iter()
            .find(|item| {
                item.runtime_id == "synthetic" && item.template_id == VELUNE_MCP_RESOURCE_ID
            })
            .unwrap()
            .state
    };
    assert_eq!(state(), ResourceSyncState::NotEnabled);
    proxy
        .apply_resource_template(
            VELUNE_MCP_RESOURCE_ID.into(),
            vec![TemplateApplyTarget {
                runtime_id: "synthetic".into(),
                overwrite: false,
            }],
        )
        .unwrap();
    assert_eq!(state(), ResourceSyncState::Synced);
    let config = std::fs::read_to_string(root.join("host/home/.codex/config.toml")).unwrap();
    assert!(
        config.contains("velune_local")
            && config.contains(&helper)
            && config.contains(&socket.display().to_string())
    );
    assert!(!root.join("local/home/.codex/config.toml").exists());
}

#[test]
fn environment_discovery_matches_a_peers_direct_path_over_ssh_even_with_an_offline_alias() {
    use velune_application_api::runtime_catalog::{AgentRuntime, RuntimeEnvironmentSpec};
    let root = TempRoot::new("mcp-environment-alias");
    let local = Host::new(&root, "local");
    let other = Host::new(&root, "other");
    let peer = pair(&local, &other);
    let home = root.dir("ssh-user");
    std::os::unix::fs::symlink(root.join("other-app"), home.join(".velune")).unwrap();
    let ssh = root.executable(
        "ssh",
        format!(
            r#"#!/bin/sh
while [ "$#" -gt 1 ]; do shift; done
HOME='{}' exec /bin/sh -c "$1"
"#,
            home.display()
        ),
    );
    for (id, binary) in [
        ("working", ssh.display().to_string()),
        ("offline", "/usr/bin/false".to_string()),
    ] {
        local
            .app
            .upsert_agent_runtime(AgentRuntime {
                id: id.into(),
                name: "Linux".into(),
                built_in: false,
                spec: RuntimeEnvironmentSpec::Ssh {
                    binary,
                    destination: id.into(),
                    port: None,
                    managed_home_root: None,
                    remote_resources_directory: None,
                },
                environment_settings: Default::default(),
                enabled: true,
            })
            .unwrap();
    }
    let mut client = LocalClient::open(&root, &local.service);
    let listed = client.tool("velune_find", json!({"kind":"environments"}));
    assert_eq!(
        listed["unidentified"][0]["connection_id"], "offline",
        "{listed}"
    );
    assert_eq!(listed["items"].as_array().unwrap().len(), 2, "{listed}");
    let group = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["paths"].as_array().unwrap().len() == 2)
        .expect("SSH and peer local");
    assert_eq!(group["paths"][0]["connection_id"], "working");
    assert_eq!(group["paths"][1]["device_id"], peer);
    let filtered = client.tool("velune_find", json!({"kind":"environments","device":peer}));
    assert_eq!(
        filtered["items"][0]["environment_id"],
        group["environment_id"]
    );
    assert_eq!(filtered["items"][0]["paths"].as_array().unwrap().len(), 1);
    assert_eq!(filtered["unidentified"], json!([]));
}

#[test]
fn network_environment_identity_groups_paths_without_retargeting_agent_refs() {
    use velune_application_api::EnvironmentIdentityChange;
    let root = TempRoot::new("mcp-environment-routes");
    let local = Host::new(&root, "local");
    let other = Host::new(&root, "other");
    let peer = pair(&local, &other);
    let proxy = local
        .endpoint
        .connect(peer.clone(), "environment-settings".into())
        .unwrap();
    let mut client = LocalClient::open(&root, &local.service);
    let find = json!({"kind":"environments"});
    let separate = client.tool("velune_find", find.clone());
    assert_eq!(separate["items"].as_array().unwrap().len(), 2, "{separate}");
    let here = local
        .app
        .identify_agent_runtime("local".into(), None)
        .unwrap();
    let there = proxy.identify_agent_runtime("local".into(), None).unwrap();
    assert_ne!(here, there);
    let change = EnvironmentIdentityChange {
        expected: there.clone(),
        replacement: Some(here.clone()),
    };
    assert_eq!(
        proxy
            .identify_agent_runtime("local".into(), Some(change.clone()))
            .unwrap(),
        here
    );
    assert!(
        proxy
            .identify_agent_runtime("local".into(), Some(change))
            .is_err()
    );
    let combined = client.tool("velune_find", find.clone());
    assert_eq!(combined["items"].as_array().unwrap().len(), 1, "{combined}");
    let paths = combined["items"][0]["paths"].as_array().unwrap();
    assert_eq!(paths.len(), 2);
    let path = paths.iter().find(|p| p["device_id"] == peer).unwrap();
    let agent = path["runtimes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["runtime_id"] == "synthetic")
        .unwrap();
    assert_eq!(agent["name"], "other");
    let receipt = client.tool("velune_submit", json!({"target":{"runtime_ref":agent["ref"],"cwd":root.join("other")},"input":{"text":"check path"},"idempotency_key":"grouped-route"}));
    assert!(
        receipt["turn_ref"].as_str().unwrap().contains(&peer),
        "{receipt}"
    );
    let new_id = proxy
        .identify_agent_runtime(
            "local".into(),
            Some(EnvironmentIdentityChange {
                expected: here.clone(),
                replacement: None,
            }),
        )
        .unwrap();
    assert_ne!(new_id, here);
    let split = client.tool("velune_find", find);
    assert_eq!(split["items"].as_array().unwrap().len(), 2, "{split}");
    let status = client.tool(
        "velune_track",
        json!({"turn_refs":[receipt["turn_ref"]],"max_wait_secs":8}),
    );
    assert_eq!(status["turns"][0]["state"], "completed", "{status}");
}

#[test]
fn outside_session_routes_by_device_without_switching_views_or_configuring_a_gateway() {
    let root = TempRoot::new("mcp-pair");
    let local = Host::new(&root, "local");
    let other = Host::new(&root, "other");
    let mut client = LocalClient::open(&root, &local.service);
    let find_devices = json!({"kind":"devices"});
    assert_eq!(
        client.tool("velune_find", find_devices.clone())["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let id = pair(&local, &other);
    let devices = client.tool("velune_find", find_devices);
    assert!(
        devices["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|host| host["device_id"] == id),
        "{devices}"
    );
    let runtimes = client.tool(
        "velune_find",
        json!({"kind":"runtimes","device":id,"filters":{"runtime_id":"synthetic"}}),
    );
    let target = &runtimes["items"][0];
    assert_eq!(target["name"], "other", "{runtimes}");
    assert_eq!(target["same_access_path"], false);
    let key = "cross-device";
    let submit = json!({"target":{"runtime_ref":target["ref"],"cwd":root.join("other")},"input":{"text":"check this"},"idempotency_key":key});
    let receipt = client.tool("velune_submit", submit.clone());
    assert_eq!(client.tool("velune_submit", submit), receipt);
    let turn = &receipt["turn_ref"];
    assert!(turn.as_str().unwrap().contains(&id), "{receipt}");
    let status = client.tool(
        "velune_track",
        json!({"turn_refs":[turn],"max_wait_secs":8}),
    );
    assert_eq!(status["ready"], json!([turn]), "{status}");
    assert_eq!(status["turns"][0]["state"], "completed", "{status}");
    let inbox = client.tool(
        "velune_read",
        json!({"ref":velune_mcp::INBOX_REF,"device":id}),
    );
    assert_eq!(inbox["events"][0]["turn_ref"], *turn, "{inbox}");
    for request in [
        json!({"ref":velune_mcp::INBOX_REF}),
        json!({"ref":velune_mcp::INBOX_REF,"device":id,"cursor":inbox["next_cursor"]}),
    ] {
        assert_eq!(client.tool("velune_read", request)["events"], json!([]));
    }
    let recovered = client.tool(
        "velune_track",
        json!({"device":id,"idempotency_key":key,"max_wait_secs":0}),
    );
    assert_eq!(recovered["ready"], json!([turn]), "{recovered}");
    let history = client.tool(
        "velune_find",
        json!({"kind":"turns","device":id,"filters":{"history":true}}),
    );
    assert_eq!(history["items"][0]["turn_ref"], *turn);
    assert_eq!(
        client.tool(
            "velune_find",
            json!({"kind":"turns","filters":{"history":true}})
        )["items"],
        json!([])
    );
    assert_eq!(
        std::fs::read_to_string(root.join("other/turns.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(!root.join("local/turns.jsonl").exists());

    let mut tasks = LocalClient(BufReader::new(
        UnixStream::connect(root.join("ipc/mcp.sock")).unwrap(),
    ));
    tasks
        .0
        .get_ref()
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    tasks.extension("server/discover", json!({}));
    let task = tasks.extension(
        "tools/call",
        json!({"name":"velune_track","arguments":{"turn_refs":[turn],"background":true}}),
    );
    let result = tasks.extension("tasks/get", json!({"taskId":task["taskId"]}));
    assert_eq!(
        result["result"]["structuredContent"]["result"]["turns"][0]["ref"], *turn,
        "{result}"
    );
    local
        .endpoint
        .set_device_enabled(id.clone(), false)
        .unwrap();
    let hidden = client.tool("velune_find", json!({"kind":"devices"}));
    assert_eq!(hidden["items"].as_array().unwrap().len(), 1);
    let read = client.rpc(
        "tools/call",
        json!({"name":"velune_read","arguments":{"ref":turn}}),
    );
    assert!(read["structuredContent"]["error"].is_object(), "{read}");
}

#[test]
fn distributed_resource_updates_the_bound_peer_and_keeps_unrelated_resources_separate() {
    use velune_application_api::{
        ResourceBindingResolution, ResourceSyncState, ResourceTemplate, ResourceTemplateContent,
        TemplateApplyTarget, VELUNE_MCP_RESOURCE_ID,
    };
    let root = TempRoot::new("shared-resources");
    let local = Host::new(&root, "local");
    let other = Host::new(&root, "host");
    let peer = pair(&local, &other);
    let source = local.endpoint.descriptor().unwrap().endpoint_id;
    let proxy = local
        .endpoint
        .connect(peer, "shared-library".into())
        .unwrap();
    let save = |id: &str, body: &str| {
        local
            .app
            .save_resource_template(ResourceTemplate {
                id: id.into(),
                name: "Guidelines".into(),
                content: ResourceTemplateContent::Instructions { body: body.into() },
                origin: None,
            })
            .unwrap()
            .summary
    };
    let first = save("", "first");
    let read = || local.app.read_resource_template(first.id.clone()).unwrap();
    let targets = || {
        vec![TemplateApplyTarget {
            runtime_id: "synthetic".into(),
            overwrite: false,
        }]
    };
    let editor = || proxy.configuration_editor().unwrap().application;
    let send = |version, selection| {
        let current = editor();
        current.resource_catalog().unwrap();
        current.distribute_resource_template(source.clone(), read(), version, selection)
    };
    let mut builtin = read();
    builtin.id = VELUNE_MCP_RESOURCE_ID.into();
    assert!(
        proxy
            .distribute_resource_template(source.clone(), builtin, None, targets())
            .is_err()
    );
    let received = send(None, targets()).unwrap();
    let copy = received.summary;
    assert_ne!(copy.id, first.id);
    assert_eq!(copy.version, first.version);
    let origin = copy.origin.as_ref().unwrap();
    assert_eq!(origin.device_id, source);
    assert_eq!(origin.template_id, first.id);
    let peer_file = root.join("host/home/.codex/AGENTS.md");
    let body = || std::fs::read_to_string(&peer_file).unwrap();
    assert_eq!(body(), "first", "{:#?}", received.reports);
    assert!(!root.join("local/home/.codex/AGENTS.md").exists());
    let other_version = save(&first.id, "second");
    let updated = send(Some(copy.version.clone()), targets()).unwrap();
    assert_eq!(
        updated.reports.len(),
        1,
        "a refresh must not reapply the same binding"
    );
    assert_eq!(updated.summary.id, copy.id);
    assert_eq!(updated.summary.version, other_version.version);
    assert_eq!(body(), "second");
    assert!(send(Some(copy.version), vec![]).is_err());
    let mut attempted = proxy.read_resource_template(copy.id.clone()).unwrap();
    attempted.origin = None;
    assert!(editor().save_resource_template(attempted).is_err());
    save(&first.id, "automatic update");
    let automatic = send(Some(updated.summary.version), vec![]).unwrap();
    assert_eq!(body(), "automatic update");
    std::fs::write(&peer_file, "outside edits").unwrap();
    let latest = save(&first.id, "third");
    send(Some(automatic.summary.version), vec![]).unwrap();
    assert_eq!(body(), "outside edits");
    let catalog = proxy.resource_catalog().unwrap();
    assert!(
        catalog
            .statuses
            .iter()
            .any(|s| s.template_id == copy.id
                && matches!(s.state, ResourceSyncState::Drifted { .. }))
    );
    editor()
        .resolve_resource_binding(
            "synthetic".into(),
            copy.id.clone(),
            ResourceBindingResolution::Unmanage,
        )
        .unwrap();
    assert_eq!(body(), "outside edits");
    assert!(
        !proxy
            .list_resource_templates()
            .unwrap()
            .iter()
            .any(|s| s.id == copy.id)
    );
    assert!(send(Some(latest.version), vec![]).is_err());
    let independent = editor()
        .save_resource_template(ResourceTemplate {
            id: String::new(),
            name: "Guidelines".into(),
            origin: None,
            content: ResourceTemplateContent::Instructions {
                body: "independent".into(),
            },
        })
        .unwrap()
        .summary;
    assert!(send(None, targets()).is_err());
    assert_eq!(
        proxy
            .read_resource_template(independent.id)
            .unwrap()
            .content,
        ResourceTemplateContent::Instructions {
            body: "independent".into()
        }
    );
}

#[test]
fn distributed_scope_keeps_a_session_only_copy_until_the_last_rule_is_removed() {
    use velune_application_api::{
        AssemblyCondition, AssemblyContext, AssemblyEffect, AssemblyRule, ResourceTemplate,
        ResourceTemplateContent,
    };
    let root = TempRoot::new("scoped-resources");
    let local = Host::new(&root, "local");
    let other = Host::new(&root, "host");
    let peer = pair(&local, &other);
    let source = local.endpoint.descriptor().unwrap().endpoint_id;
    let proxy = local.endpoint.connect(peer, "scope".into()).unwrap();
    let editor = || proxy.configuration_editor().unwrap().application;
    let saved = local
        .app
        .save_resource_template(ResourceTemplate {
            id: String::new(),
            name: "review".into(),
            origin: None,
            content: ResourceTemplateContent::Instructions {
                body: "scoped".into(),
            },
        })
        .unwrap()
        .summary;
    let dir = "/repo";
    let rule = AssemblyRule {
        id: "one-project".into(),
        name: "Review".into(),
        condition: AssemblyCondition {
            project: Some(dir.into()),
            runtime_id: Some("synthetic".into()),
            ..Default::default()
        },
        effect: AssemblyEffect::Enable,
        template_ids: vec![saved.id.clone()],
    };
    let peer_file = root.join("host/home/.codex/AGENTS.md");
    let before = std::fs::read(&peer_file).ok();
    let app = editor();
    app.resource_catalog().unwrap();
    let mut invalid = rule.clone();
    invalid.condition.runtime_id = Some("missing".into());
    let initial = app.list_resource_templates().unwrap();
    assert!(
        app.distribute_resource_rule(
            source.clone(),
            local.app.read_resource_template(saved.id.clone()).unwrap(),
            invalid
        )
        .is_err()
    );
    assert_eq!(app.list_resource_templates().unwrap(), initial);
    let app = editor();
    app.resource_catalog().unwrap();
    let received = app
        .distribute_resource_rule(
            source,
            local.app.read_resource_template(saved.id.clone()).unwrap(),
            rule.clone(),
        )
        .unwrap();
    let copy = received.summary;
    assert_ne!(copy.id, saved.id);
    assert!(received.reports.is_empty());
    let catalog = proxy.resource_catalog().unwrap();
    assert!(
        catalog
            .rules
            .iter()
            .any(|r| r.id == rule.id && r.template_ids == [copy.id.clone()])
    );
    for (agent, path, expected) in [
        ("synthetic", dir, true),
        ("other", dir, false),
        ("synthetic", "/elsewhere", false),
    ] {
        let preview = proxy
            .preview_assembly(
                AssemblyContext {
                    runtime_id: Some(agent.into()),
                    project: Some(path.into()),
                    ..Default::default()
                },
                vec![],
            )
            .unwrap();
        assert_eq!(
            preview
                .iter()
                .any(|d| d.template_id == copy.id && d.enabled),
            expected
        );
    }
    editor().delete_assembly_rule(rule.id).unwrap();
    assert!(
        !proxy
            .list_resource_templates()
            .unwrap()
            .iter()
            .any(|s| s.id == copy.id)
    );
    assert_eq!(std::fs::read(peer_file).ok(), before);
}

#[path = "mcp/model_observations.rs"]
mod model_observations;
#[path = "mcp/resource_observations.rs"]
mod resource_observations;
