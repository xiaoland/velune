use super::*;
use serde_json::{Value, json};
use velune_application_api::{
    ResourceBindingResolution, ResourceSyncState, TemplateApplyOutcome, TemplateApplyTarget,
    VELUNE_MCP_RESOURCE_ID as BUILTIN,
};

const AGENT: &str = "cage-claude";

fn open_host(root: &TempRoot) -> crate::Application {
    let mut app = open(root);
    app.runtime.bind_mcp_device("fixture-device".into());
    app.runtime
        .register_local_mcp_resource("/fake/velune".into(), root.join("mcp.sock"));
    app
}

fn configure(root: &TempRoot, core: &mut CoreRuntime) -> PathBuf {
    let guest = root.dir("guest");
    let agent_dir = guest.join(".claude");
    fs::create_dir_all(&agent_dir).unwrap();
    let cage = mock_program(
        root,
        "cage",
        &format!(
            r#"
set -eu
[ "$1" = run ] && [ "$2" = --workdir ] && [ "$3" = / ] || exit 64
shift 3
if [ "$2" = -u ]; then echo started >> '{}/tunnels'; fi
HOME='{}' exec "$@"
"#,
            guest.display(),
            guest.display()
        ),
    );
    let mut env = ssh_environment(root, "local-cage");
    env.spec = RuntimeEnvironmentSpec::ClaudeCageLocal {
        cage_binary: cage,
        managed_home_root: None,
        remote_resources_directory: None,
    };
    bind_agent(core, env, &agent_dir)
}

fn bind_agent(core: &mut CoreRuntime, env: AgentRuntime, agent_dir: &std::path::Path) -> PathBuf {
    core.upsert_agent_runtime(env.clone()).unwrap();
    let mut claude = harness(
        AGENT,
        &env.id,
        HarnessHomePolicy::Inherit,
        "/usr/local/bin/claude".into(),
    );
    claude.type_id = RuntimeKind::ClaudeCode;
    claude
        .settings
        .insert("agentDir".into(), agent_dir.to_string_lossy().into_owned());
    core.upsert_agent_harness(claude).unwrap();
    let path = agent_dir.join(".claude.json");
    fs::write(&path, r#"{"mcpServers":{"other":{"command":"unchanged"}}}"#).unwrap();
    path
}

fn status(core: &CoreRuntime) -> ResourceSyncState {
    core.resource_sync_status()
        .unwrap()
        .into_iter()
        .find(|s| s.runtime_id == AGENT && s.template_id == BUILTIN)
        .unwrap()
        .state
}

fn native(path: &std::path::Path) -> Value {
    let file: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(file["mcpServers"]["other"]["command"], "unchanged");
    file["mcpServers"]["velune_local"].clone()
}

fn apply(core: &mut CoreRuntime) {
    let reports = core
        .apply_resource_template(
            BUILTIN.into(),
            vec![TemplateApplyTarget {
                runtime_id: AGENT.into(),
                overwrite: false,
            }],
        )
        .unwrap();
    assert!(
        matches!(
            reports[0].outcome,
            TemplateApplyOutcome::Create
                | TemplateApplyOutcome::Update
                | TemplateApplyOutcome::Unchanged
        ),
        "{:?}",
        reports[0].outcome
    );
    assert_eq!(status(core), ResourceSyncState::Synced);
}

async fn find(core: &mut CoreRuntime, entry: &Value, kind: &str) -> Value {
    let rpc = collaboration_rpc(entry["url"].as_str().unwrap());
    let params = json!({"name":"velune_find","arguments":{"kind":kind}});
    let send = rpc(1, "tools/call", params)
        .header(
            "Authorization",
            entry["headers"]["Authorization"].as_str().unwrap(),
        )
        .send();
    tokio::pin!(send);
    let response = loop {
        tokio::select! {
            sent = &mut send => break sent.unwrap(),
            _ = tokio::time::sleep(std::time::Duration::from_millis(5)) => core.serve_direct_collaboration(),
        }
    };
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    body["result"]["structuredContent"].clone()
}

async fn assert_revoked(core: &mut CoreRuntime, entry: &Value) {
    let servers = core.collaboration_servers(&ExecutionTarget::Local);
    let rpc = collaboration_rpc(&servers[0].endpoint);
    let response = rpc(1, "tools/list", json!({}))
        .header(
            "Authorization",
            entry["headers"]["Authorization"].as_str().unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn local_cage_external_mcp_scope_reopen_and_revocation() {
    let root = TempRoot::new("cage-velune-external");
    let mut app = open_host(&root);
    let core = &mut app.runtime;
    let path = configure(&root, core);
    core.upsert_agent_harness(harness(
        "host-agent",
        LOCAL_RUNTIME_ID,
        HarnessHomePolicy::Managed,
        root.join("claude").display().to_string(),
    ))
    .unwrap();
    assert_eq!(status(core), ResourceSyncState::NotEnabled);
    assert!(!root.join("guest/tunnels").exists());
    apply(core);
    let first = native(&path);
    assert_eq!(first["type"], "http");
    assert!(
        first["url"]
            .as_str()
            .unwrap()
            .starts_with("http://127.0.0.1:")
    );
    let found = find(core, &first, "runtimes").await;
    let items = found["result"]["items"].as_array().unwrap();
    let agent = |id: &str| items.iter().find(|r| r["runtime_id"] == id).unwrap();
    assert_eq!(agent(AGENT)["same_access_path"], true);
    assert_eq!(agent("host-agent")["same_access_path"], false);
    assert!(agent("host-agent")["xurl"].is_null());
    assert!(
        core.import_native_resource(
            AGENT.into(),
            crate::RuntimeResourceKind::McpServers,
            "velune_local".into()
        )
        .is_err()
    );
    assert!(find(core, &first, "settings").await["result"].is_object());
    apply(core);
    assert_eq!(root.read("guest/tunnels").lines().count(), 1);
    drop(app);

    let mut app = open_host(&root);
    let core = &mut app.runtime;
    core.sync_due_resources();
    assert_eq!(status(core), ResourceSyncState::Synced);
    let second = native(&path);
    assert!(first["headers"] != second["headers"]);
    assert_revoked(core, &first).await;
    assert!(find(core, &second, "runtimes").await["result"].is_object());
    let mut agent = core
        .agent_harnesses
        .iter()
        .find(|h| h.id == AGENT)
        .unwrap()
        .clone();
    agent.enabled = false;
    core.upsert_agent_harness(agent.clone()).unwrap();
    assert_revoked(core, &second).await;
    agent.enabled = true;
    core.upsert_agent_harness(agent).unwrap();
    core.sync_due_resources();
    assert_eq!(status(core), ResourceSyncState::Synced);
    let reenabled = native(&path);
    assert!(second["headers"] != reenabled["headers"]);
    assert!(find(core, &reenabled, "runtimes").await["result"].is_object());
    core.resolve_resource_binding(
        AGENT.into(),
        BUILTIN.into(),
        ResourceBindingResolution::Remove,
    )
    .unwrap();
    assert_eq!(status(core), ResourceSyncState::NotEnabled);
    assert!(native(&path).is_null());
    assert_revoked(core, &reenabled).await;
}

#[tokio::test]
async fn local_cage_reopen_preserves_a_user_edit_and_does_not_start_a_tunnel() {
    let root = TempRoot::new("cage-velune-drift");
    let mut app = open_host(&root);
    let path = configure(&root, &mut app.runtime);
    apply(&mut app.runtime);
    let mut changed: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let auth = changed["mcpServers"]["velune_local"]["headers"]["Authorization"]
        .as_str()
        .unwrap()
        .to_owned();
    changed["mcpServers"]["velune_local"]["url"] = json!("http://127.0.0.1:9/mcp");
    fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
    let files = app
        .runtime
        .resource_drift(AGENT.into(), BUILTIN.into())
        .unwrap();
    let file = &files[0];
    assert!(file.native.as_deref().unwrap().contains("127.0.0.1:9/"));
    assert!(!file.native.as_deref().unwrap().contains(&auth));
    assert!(!file.library.as_deref().unwrap().contains(&auth));
    drop(app);
    let edited =
        r#"{"mcpServers":{"other":{"command":"unchanged"},"velune_local":{"command":"edited"}}}"#;
    fs::write(&path, edited).unwrap();
    let mut app = open_host(&root);
    app.runtime.sync_due_resources();
    assert!(matches!(
        status(&app.runtime),
        ResourceSyncState::Drifted { .. }
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);
    assert_eq!(root.read("guest/tunnels").lines().count(), 1);
}

#[tokio::test]
async fn external_mcp_uses_the_environment_route_for_ssh_and_remote_cage() {
    for cage in [false, true] {
        let root = TempRoot::new("ssh-velune-external");
        let mut app = open_host(&root);
        let core = &mut app.runtime;
        let binary = mock_program(
            &root,
            "ssh",
            r#"
set -eu
mode=exec
while [ "$#" -gt 0 ]; do
  case "$1" in
    -M) mode=master ;;
    -S) shift; socket="$1" ;;
    -R) shift; echo "${1##*:}"; exit ;;
  esac
  remote="$1"; shift
done
if [ "$mode" = master ]; then
  touch "$socket"
  exec /bin/sleep 60
fi
HOME="${0%/*}/guest" exec /bin/sh -c "$remote"
"#,
        );
        let mut env = ssh_environment(&root, "remote-guest");
        if cage {
            env.spec = RuntimeEnvironmentSpec::ClaudeCage {
                binary,
                destination: "remote.example.invalid".into(),
                port: None,
                cage_binary: None,
                profile_or_instance: None,
                managed_home_root: None,
                remote_resources_directory: None,
                allow_host_loopback_tunnel: true,
            };
        }
        let path = bind_agent(core, env, &root.dir("guest/.claude"));
        assert_eq!(status(core), ResourceSyncState::NotEnabled);
        apply(core);
        let server = native(&path);
        assert_eq!(server["type"], "http");
        let result = find(core, &server, "runtimes").await;
        assert!(
            result["result"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["runtime_id"] == AGENT && v["same_access_path"] == true)
        );
        assert!(find(core, &server, "settings").await["result"].is_object());
    }
}
