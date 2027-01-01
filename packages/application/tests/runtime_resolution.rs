#![cfg(unix)]

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::Path,
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use velune_application::{
    ApplicationService, ClientViewId, Command, ComposedTurn, ConversationBrowserLimits, Options,
    Response, RuntimeExecution, RuntimeHome, RuntimeTransport, config::RuntimeInstance,
    conversation::RuntimeKind,
};
use velune_application_api::{FirstTurn, FirstTurnOutcome, HarnessExecutableHealth};
use velune_test_support::{TempRoot, wait_until};

#[path = "runtime_resolution/ssh.rs"]
mod ssh;
#[path = "runtime_resolution/ssh_health.rs"]
mod ssh_health;
#[path = "runtime_resolution/startup.rs"]
mod startup;

#[allow(dead_code)]
#[path = "../../test-support/fixtures/cohub/loopback.rs"]
mod loopback;

const STATE: &str = "state/generic-config.json";

fn settled_health(app: &ApplicationService, id: &str) -> HarnessExecutableHealth {
    let mut observed = None;
    assert!(
        wait_until(Duration::from_secs(30), || {
            let Response::ReadHarnessExecutableHealth(mut health) =
                execute(app, Command::ReadHarnessExecutableHealth)
            else {
                panic!("expected executable health")
            };
            observed = health.remove(id);
            observed.is_some()
        }),
        "health check did not settle for {id}"
    );
    observed.unwrap()
}

fn probe_fixture() -> MutexGuard<'static, ()> {
    // Run process-heavy fixtures with production probe budgets one at a time.
    // Concurrent operations within each fixture still run independently.
    static PROBES: Mutex<()> = Mutex::new(());
    PROBES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn open(root: &TempRoot) -> ApplicationService {
    let app = ApplicationService::open(Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    execute(
        &app,
        Command::SetConversationBrowserPreferences {
            preferences: velune_application_api::config::ConversationBrowserPreferences {
                // Fixtures carry no origin evidence (cold rows are unparsed).
                initiator: Some(velune_application_api::config::ConversationInitiatorFilter::All),
                ..Default::default()
            },
        },
    );
    app
}

fn execute(app: &ApplicationService, command: Command) -> Response {
    app.execute(ClientViewId("runtime-resolution".into()), command)
        .unwrap()
}

fn list(app: &ApplicationService) -> velune_application::ConfigurationSnapshot {
    let Response::ReadConfiguration(snapshot) = execute(app, Command::ReadConfiguration) else {
        panic!("expected configuration snapshot")
    };
    snapshot
}

fn instance(
    root: &TempRoot,
    id: &str,
    kind: RuntimeKind,
    binary: &Path,
    node: &Path,
) -> RuntimeInstance {
    RuntimeInstance {
        id: id.into(),
        name: id.into(),
        enabled: true,
        type_id: kind,
        gateway_id: "default".into(),
        settings: [
            ("binary".into(), binary.to_str().unwrap().into()),
            ("nodeBinary".into(), node.to_str().unwrap().into()),
            ("agentDir".into(), root.dir(id).to_str().unwrap().into()),
        ]
        .into(),
    }
}

fn save(app: &ApplicationService, runtime: RuntimeInstance) {
    execute(app, Command::UpsertRuntime { runtime });
}

fn stored(root: &TempRoot) -> Value {
    serde_json::from_str(&root.read(STATE)).unwrap()
}

fn write_stored(root: &TempRoot, data: &Value) {
    root.write(STATE, serde_json::to_vec(data).unwrap());
}

fn stage_helpers(root: &TempRoot) {
    let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../agent-runtime/resources");
    for name in velune_test_support::cohub_resources() {
        fs::copy(scripts.join(name), root.join("resources").join(name)).unwrap();
    }
    if let Some(modules) = std::env::var_os("VELUNE_TEST_RUNTIME_MODULES") {
        std::os::unix::fs::symlink(modules, root.join("resources/node_modules")).unwrap();
    }
}

#[test]
fn e1_stale_cohub_path_does_not_reach_history() {
    let node = loopback::node_binary();
    let root = TempRoot::new("resolution-e1");
    root.dir("resources");
    stage_helpers(&root);
    let server = loopback::start_mock_server(&node);
    let auth_name = format!("cohub/auth.{:x}.json", Sha256::digest(&server.base_url));
    root.write(auth_name, r#"{"accessToken":"access-token-1"}"#);
    let stale = root.join("removed/cohub.js");
    let sentinel = root.join("accessed-stale-path");
    let helper_codes = root.join("helper-codes");
    let audit = root.write("audit.cjs", format!(
        r#"
const fs = require('node:fs');
const stale = {stale};
const sentinel = {sentinel};
const codes = {codes};
for (const key of ['realpathSync', 'openSync', 'statSync', 'accessSync', 'existsSync', 'readFileSync']) {{
  const original = fs[key];
  fs[key] = function(path, ...args) {{
    if (String(path) === stale) fs.appendFileSync(sentinel, key + '\n');
    return original.call(this, path, ...args);
  }};
}}
require('node:module').syncBuiltinESMExports();
const write = process.stdout.write;
process.stdout.write = function(value, ...args) {{
  try {{
    const code = JSON.parse(String(value)).code;
    if (typeof code === "string") fs.appendFileSync(codes, code + '\n');
  }} catch {{}}
  return write.call(this, value, ...args);
}};
"#,
        stale = json!(stale),
        sentinel = json!(sentinel),
            codes = json!(helper_codes),
    ));
    let probe = velune_process::command(&node)
        .args(["--require"])
        .arg(&audit)
        .args([
            "-e",
            "try { require('node:fs').realpathSync(process.argv[1]) } catch {}",
        ])
        .arg(&stale)
        .status()
        .unwrap();
    assert!(probe.success());
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "realpathSync\n");
    fs::remove_file(&sentinel).unwrap();
    let wrapper = root.executable(
        "node",
        format!(
            "#!/bin/sh\nexec {} --require {} \"$@\"\n",
            json!(node),
            json!(audit)
        ),
    );

    let seed = TempRoot::new("resolution-e1-seed");
    let app = open(&seed);
    let mut cohub = instance(&root, "cohub", RuntimeKind::Cohub, &stale, &wrapper);
    cohub
        .settings
        .insert("apiBaseUrl".into(), server.base_url.clone());
    cohub.settings.insert("wsUrl".into(), server.ws_url.clone());
    save(&app, cohub);
    app.close(false).unwrap();
    let mut config = stored(&seed);
    config["agentHarnesses"][0]["settings"]["binary"] = json!(stale);
    write_stored(&root, &config);
    let original = fs::read(root.join(STATE)).unwrap();

    let app = open(&root);
    let listing = list(&app);
    assert_eq!(fs::read(root.join(STATE)).unwrap(), original);
    let found = listing
        .conversations
        .iter()
        .find(|row| row.native_id == "space-home/sess-1");
    assert!(
        found.is_some() && !sentinel.exists(),
        "E1 expected loopback session and no stale-path access; found={found:?}, access={:?}, helper_codes={:?}, history_failures={:?}",
        fs::read_to_string(&sentinel).ok(),
        fs::read_to_string(&helper_codes).ok(),
        listing.history_failures,
    );
    let listed = found.unwrap();
    let response = execute(
        &app,
        Command::ReadConversationHistoryPage {
            runtime_id: listed.conversation.runtime_id.clone(),
            conversation_id: listed.conversation.id.clone(),
            before: None,
            retain: false,
        },
    );
    let history = serde_json::to_string(&response).unwrap();
    assert!(
        history.contains("Hello Cohub"),
        "E1 fixture message missing"
    );
    assert!(
        !sentinel.exists(),
        "E1 history read touched the obsolete path"
    );
}

fn run_with_path(root: &TempRoot, test: &str) -> bool {
    if std::env::var_os("VELUNE_RESOLUTION_FIXTURE").is_some() {
        return true;
    }
    let status = velune_process::command(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture"])
        .env("VELUNE_RESOLUTION_FIXTURE", root.path())
        .env_remove("SHELL")
        .env(
            "PATH",
            std::env::join_paths([root.dir("first"), root.dir("second")]).unwrap(),
        )
        .status()
        .unwrap();
    assert!(status.success(), "{test} failed in its controlled PATH");
    false
}

fn health_reason<'a>(listing: &'a Value, id: &str) -> Option<&'a Value> {
    let reason = &listing["harnessExecutableHealth"][id]["reason"];
    reason.as_object()?;
    Some(reason)
}

#[test]
fn e2_pinned_failures_never_execute_the_path_decoy() {
    let _probe = probe_fixture();
    let parent = TempRoot::new("resolution-e2-path");
    if !run_with_path(&parent, "e2_pinned_failures_never_execute_the_path_decoy") {
        return;
    }
    let path = std::path::PathBuf::from(std::env::var_os("VELUNE_RESOLUTION_FIXTURE").unwrap());
    let decoy = path.join("first/claude");
    let hit = path.join("decoy-hit");
    fs::write(
        &decoy,
        format!("#!/bin/sh\n: > {}\nprintf '2.1.300\\n'\n", json!(hit)),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&decoy, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(velune_process::command(&decoy).status().unwrap().success() && hit.exists());
    fs::remove_file(&hit).unwrap();

    let sandbox = TempRoot::new("resolution-e2");
    let dangling = sandbox.join("dangling-entry");
    std::os::unix::fs::symlink(sandbox.join("removed-symlink-target"), &dangling).unwrap();
    let rows = [
        (
            "missing",
            sandbox.join("missing-entry"),
            "pinned_path_missing",
        ),
        (
            "unexecutable",
            sandbox.write("mode-600", "#!/bin/sh\nexit 0\n"),
            "not_executable",
        ),
        (
            "outdated",
            sandbox.executable("outdated-entry", "#!/bin/sh\nprintf '1.0.0\\n'\n"),
            "version_out_of_range",
        ),
        (
            "directory",
            sandbox.dir("directory-entry"),
            "not_executable",
        ),
        ("dangling", dangling, "pinned_path_missing"),
    ];
    let app = open(&sandbox);
    for (id, binary, _) in &rows {
        let mut runtime = instance(
            &sandbox,
            id,
            RuntimeKind::ClaudeCode,
            binary,
            Path::new("/unused-node"),
        );
        runtime.settings.remove("nodeBinary");
        save(&app, runtime);
    }
    let observed = rows
        .iter()
        .map(|(id, _, _)| serde_json::to_value(settled_health(&app, id)).unwrap())
        .collect::<Vec<_>>();
    assert!(!hit.exists(), "E2 unexpectedly ran PATH decoy");
    for ((id, binary, code), reason) in rows.iter().zip(&observed) {
        assert_eq!(
            reason["reason"]["kind"],
            json!(code),
            "E2 {id}: observed {observed:?}"
        );
        let reason = &reason["reason"];
        assert_eq!(reason["path"], json!(binary));
        if *id == "outdated" {
            assert_eq!(reason["detected"], "1.0.0");
            assert!(
                reason["supported"]
                    .as_str()
                    .is_some_and(|range| !range.is_empty())
            );
        }
    }
}

#[test]
fn e3_search_uses_only_the_first_executable() {
    let _probe = probe_fixture();
    let parent = TempRoot::new("resolution-e3-path");
    if !run_with_path(&parent, "e3_search_uses_only_the_first_executable") {
        return;
    }
    let path = std::path::PathBuf::from(std::env::var_os("VELUNE_RESOLUTION_FIXTURE").unwrap());
    let first = path.join("first/claude");
    let second = path.join("second/claude");
    let hit = path.join("second-hit");
    use std::os::unix::fs::PermissionsExt;
    for (executable, body) in [
        (&first, "#!/bin/sh\nprintf '1.0.0\\n'\n".into()),
        (
            &second,
            format!("#!/bin/sh\n: > {}\nprintf '2.1.300\\n'\n", json!(hit)),
        ),
    ] {
        fs::write(executable, body).unwrap();
        fs::set_permissions(executable, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let sandbox = TempRoot::new("resolution-e3");
    let app = open(&sandbox);
    let mut runtime = instance(
        &sandbox,
        "search",
        RuntimeKind::ClaudeCode,
        Path::new("search"),
        Path::new("/unused-node"),
    );
    runtime.settings.remove("nodeBinary");
    let saved = app.execute(
        ClientViewId("runtime-resolution".into()),
        Command::UpsertRuntime { runtime },
    );
    assert!(
        saved.is_ok(),
        "E3 explicit search intent was rejected: {:?}",
        saved.err()
    );
    let health = serde_json::to_value(settled_health(&app, "search")).unwrap();
    let reason = &health["reason"];
    assert_eq!(reason["kind"], "version_out_of_range");
    assert_eq!(reason["path"], json!(first));
    assert_eq!(reason["detected"], "1.0.0");
    assert!(!hit.exists(), "E3 ran the later candidate");
    fs::remove_file(first).unwrap();
    list(&app);
    assert!(wait_until(Duration::from_secs(8), || {
        matches!(settled_health(&app, "search"), HarnessExecutableHealth::Available { resolved }
            if resolved.iter().any(|entry| entry.source == velune_application_api::ExecutableSource::Search
                && entry.version.as_deref() == Some("2.1.300") && Path::new(&entry.path) == second))
    }));
    assert!(hit.exists(), "E3 success must execute the sole candidate");
    assert_eq!(
        stored(&sandbox)["agentHarnesses"][0]["settings"]["binary"],
        "search"
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum D06Intent {
    Fixed,
    SearchBinary,
    SearchNode,
}

#[test]
fn e4_golden_configuration_preserves_other_settings() {
    let root = TempRoot::new("resolution-e4");
    let seed = TempRoot::new("resolution-e4-seed");
    let app = open(&seed);
    for kind in RuntimeKind::ALL {
        let mut runtime = instance(
            &root,
            kind.id(),
            kind,
            &root.join("old/binary"),
            &root.join("node"),
        );
        runtime.enabled = false;
        runtime.settings.insert("untouched".into(), "golden".into());
        if kind == RuntimeKind::ClaudeCode {
            runtime.settings.insert("nodeBinary".into(), String::new());
        }
        save(&app, runtime);
    }
    app.close(false).unwrap();
    let mut golden = stored(&seed);
    let mut expected = golden.clone();
    for runtime in expected["agentHarnesses"].as_array_mut().unwrap() {
        if runtime["typeId"] == "cohub-10" {
            runtime["settings"]
                .as_object_mut()
                .unwrap()
                .remove("binary");
        }
    }
    for runtime in golden["agentHarnesses"].as_array_mut().unwrap() {
        if runtime["typeId"] == "cohub-10" {
            runtime["settings"]["binary"] = json!(root.join("old/binary"));
        }
    }
    write_stored(&root, &golden);
    let bytes = fs::read(root.join(STATE)).unwrap();
    let app = open(&root);
    let listing = list(&app);
    assert_eq!(fs::read(root.join(STATE)).unwrap(), bytes);
    let mut cohub_fields = Vec::new();
    for ty in listing
        .runtime_types
        .iter()
        .filter(|ty| ty.id == RuntimeKind::Cohub)
    {
        cohub_fields.extend(
            ty.fields
                .iter()
                .filter(|field| field.required)
                .map(|field| field.key.as_str()),
        );
    }
    execute(
        &app,
        Command::SetConversationBrowserLimits {
            limits: ConversationBrowserLimits {
                page: 11,
                total: 123,
            },
        },
    );
    assert_eq!(fs::read(root.join(STATE)).unwrap(), bytes);
    let unrelated = listing
        .runtime_instances
        .iter()
        .find(|runtime| runtime.type_id == RuntimeKind::Acp)
        .unwrap()
        .clone();
    save(&app, unrelated);
    let after = stored(&root);
    assert_eq!(
        after["agentHarnesses"], expected["agentHarnesses"],
        "E4 save must strip only the obsolete Cohub binary"
    );
    assert_eq!(
        cohub_fields,
        ["nodeBinary"],
        "E4 single Cohub executable requirement"
    );
    assert!(
        listing
            .runtime_instances
            .iter()
            .filter(|runtime| runtime.type_id == RuntimeKind::Cohub)
            .all(|runtime| !runtime.settings.contains_key("binary")),
        "E4 read projection must ignore Cohub binary"
    );
}

#[test]
fn e6_history_failures_are_typed_through_the_public_snapshot() {
    let _probe = probe_fixture();
    let root = TempRoot::new("resolution-e6");
    let app = open(&root);
    let mut runtime = instance(
        &root,
        "cage-ssh",
        RuntimeKind::Acp,
        &root.join("missing-bridge"),
        Path::new("/unused-node"),
    );
    runtime.settings.remove("nodeBinary");
    save(&app, runtime);
    let snapshot = serde_json::to_value(list(&app)).unwrap();
    let failures = snapshot["historyFailures"].as_array().unwrap();
    let node = loopback::node_binary();
    let probe = |family: &str, path: &Path| {
        velune_agent_runtime::version::probe_installation(family, path, Some(&node))
            .version
            .unwrap_err()
            .code()
    };
    let inventory = [
        ("entrypoint_missing", probe("pi", &root.join("missing-pi"))),
        (
            "package_missing",
            probe("pi", &root.executable("orphan/pi", "#!/usr/bin/env node\n")),
        ),
        (
            "launcher_unsupported",
            probe("pi", &root.executable("launcher/pi", "#!/bin/sh\nexit 0\n")),
        ),
        ("invalid_package", {
            root.write("bad-package/package.json", "{");
            probe(
                "pi",
                &root.executable("bad-package/pi", "#!/usr/bin/env node\n"),
            )
        }),
        ("installation_resolution_failed", {
            let wrapper = root.executable(
                "bad-probe-node",
                "#!/bin/sh\nprintf '{\"error\":\"fixture_unrecognized\"}\\n'\n",
            );
            velune_agent_runtime::version::probe_installation(
                "pi",
                &root.join("unused-pi"),
                Some(&wrapper),
            )
            .version
            .unwrap_err()
            .code()
        }),
        ("unsupported", probe("acp", &root.join("acp"))),
        (
            "version_probe_failed",
            probe(
                "claude-code",
                &root.executable("claude", "#!/bin/sh\nexit 2\n"),
            ),
        ),
    ];
    for (expected, observed) in inventory {
        assert_eq!(observed, expected, "E6 invalid synthetic probe fixture");
    }
    eprintln!("E6 version.rs probe inventory: {inventory:?}");

    assert!(
        failures
            .iter()
            .any(|failure| failure["runtimeId"] == "cage-ssh"),
        "E6 negative fixture must fail history: {failures:?}"
    );
    let uncoded = failures
        .iter()
        .filter(|failure| {
            ["code", "phase"]
                .iter()
                .any(|field| failure["failure"][field].as_str().is_none_or(str::is_empty))
        })
        .count();
    assert_eq!(uncoded, 0, "E6 untyped history failures: {failures:?}");

    let node_probe = |error: &str| {
        root.executable(
        format!("node-{error}"),
        format!("#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'v24.0.0\\n'; else printf '%s\\n' '{}'; fi\n", json!({"error": error})),
    )
    };
    let pi = root.executable("fixture-pi", "#!/usr/bin/env node\n");
    let cases = [
        ("entrypoint_missing", "sdk_entrypoint_missing"),
        ("package_missing", "sdk_source_not_found"),
        ("launcher_unsupported", "sdk_launcher_unsupported"),
        ("invalid_package", "invalid_sdk_manifest"),
        ("installation_resolution_failed", "fixture_unrecognized"),
    ];
    for (code, native) in cases {
        let runtime = instance(&root, code, RuntimeKind::Pi, &pi, &node_probe(native));
        save(&app, runtime);
        settled_health(&app, code);
    }
    let mut exited = instance(
        &root,
        "probe-failed",
        RuntimeKind::ClaudeCode,
        &root.executable("exit-2", "#!/bin/sh\nexit 2\n"),
        Path::new("/unused"),
    );
    exited.settings.remove("nodeBinary");
    save(&app, exited);
    settled_health(&app, "probe-failed");
    let snapshot = serde_json::to_value(list(&app)).unwrap();
    for (code, _) in cases {
        let reason = health_reason(&snapshot, code).unwrap();
        assert_eq!(reason["kind"], "installation_invalid");
        assert_eq!(reason["code"], code);
    }
    assert_eq!(
        health_reason(&snapshot, "probe-failed").unwrap()["kind"],
        "version_probe_failed"
    );
    let untyped = snapshot["historyFailures"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|failure| {
            ["code", "phase"]
                .iter()
                .any(|field| failure["failure"][field].as_str().is_none_or(str::is_empty))
        })
        .count();
    assert_eq!(
        untyped, 0,
        "E6 history failures must carry reasons: {snapshot:?}"
    );
    eprintln!("E6 uncoded_history_failures={untyped}");
}

#[test]
fn node_and_installation_failures_keep_details_in_background_health() {
    let _probe = probe_fixture();
    let root = TempRoot::new("resolution-node");
    let node = loopback::node_binary();
    let old_node = root.executable("old-node", "#!/bin/sh\nprintf 'v21.3.1\\n'\n");
    let pi = root.executable("orphan/pi", "#!/usr/bin/env node\n");
    let app = open(&root);
    for (id, executable, expected) in [
        ("node-outdated", old_node, "node_version_unsupported"),
        ("node-missing", root.join("missing-node"), "node_missing"),
        ("package-missing", node, "installation_invalid"),
    ] {
        let runtime = instance(&root, id, RuntimeKind::Pi, &pi, &executable);
        let Response::UpsertRuntime(_) = execute(&app, Command::UpsertRuntime { runtime }) else {
            panic!("expected save receipt")
        };
        let health = serde_json::to_value(settled_health(&app, id)).unwrap();
        let reason = &health["reason"];
        assert_eq!(reason["kind"], expected, "{reason:?}");
        if id == "package-missing" {
            assert_eq!(reason["code"], "package_missing");
            assert_eq!(reason["path"], json!(pi));
        } else {
            assert_eq!(reason["field"], "nodeBinary");
            assert_eq!(reason["path"], json!(executable));
        }
    }
}
