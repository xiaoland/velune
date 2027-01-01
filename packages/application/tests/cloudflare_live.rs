#![cfg(target_os = "macos")]

use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};
use velune_application::{ApplicationService, ClientViewId, Command, Options, Response};
use velune_application_api::runtime_catalog::EnvironmentAuth;
use velune_application_api::{
    CloudflareDeployRequest, RuntimeEnvironmentSettings, RuntimeHealthCheck,
    RuntimeLifecycleAction, RuntimeLifecycleState, RuntimeProbeReport, WorkspaceProvisionOutcome,
    WorkspaceProvisionRequest,
};

const SANDBOX: &str = "live-accept";
const RUNTIME: &str = "cloudflare-live-accept";

fn open() -> (ApplicationService, PathBuf, String) {
    assert_eq!(
        env::var("VELUNE_LIVE_CLOUDFLARE_ACCEPTANCE").as_deref(),
        Ok("1")
    );
    let worker = env::var("VELUNE_LIVE_CLOUDFLARE_WORKER").expect("temporary Worker name");
    assert!(
        worker
            .strip_prefix("velune-sandbox-accept-")
            .is_some_and(|suffix| {
                suffix.len() == 6 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
    );
    let home = fs::canonicalize(env::var_os("VELUNE_HOME").expect("isolated home")).unwrap();
    assert!(home.starts_with("/private/tmp"));
    assert!(
        home.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("velune-cf-live-accept.")
    );
    assert_eq!(
        fs::metadata(&home).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let template = fs::canonicalize(
        env::var_os("VELUNE_CLOUDFLARE_SANDBOX_TEMPLATE_DIR").expect("bundled template"),
    )
    .unwrap();
    assert!(template.ends_with("Velune Dev.app/Contents/Resources/cloudflare-sandbox"));
    let app = ApplicationService::open(Options {
        home_directory: home.clone(),
        resources_directory: template.parent().unwrap().into(),
    })
    .expect("open isolated application");
    (app, home, worker)
}

fn send(app: &ApplicationService, command: Command) -> Response {
    let kind = command.kind();
    app.execute(ClientViewId("cloudflare-acceptance".into()), command)
        .unwrap_or_else(|failure| panic!("{kind:?} failed ({})", failure.code))
}

fn probe(app: &ApplicationService) -> RuntimeProbeReport {
    let Response::ProbeAgentRuntime(report) = send(
        app,
        Command::ProbeAgentRuntime {
            runtime_id: RUNTIME.into(),
        },
    ) else {
        panic!("expected runtime probe report");
    };
    report
}

fn control(app: &ApplicationService, action: RuntimeLifecycleAction) -> RuntimeProbeReport {
    let Response::ControlAgentRuntime(report) = send(
        app,
        Command::ControlAgentRuntime {
            runtime_id: RUNTIME.into(),
            action,
        },
    ) else {
        panic!("expected lifecycle report");
    };
    report
}

fn await_state(
    app: &ApplicationService,
    expected: RuntimeLifecycleState,
    first: RuntimeProbeReport,
) -> RuntimeProbeReport {
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut report = first;
    while report.health.lifecycle_state != expected {
        assert!(
            Instant::now() < deadline,
            "expected {expected:?}, last lifecycle state {:?}",
            report.health.lifecycle_state,
        );
        thread::sleep(Duration::from_secs(1));
        report = probe(app);
    }
    report
}

#[test]
#[ignore = "deploys a paid Cloudflare Worker; run with the Slice 5 cleanup supervisor"]
fn cloudflare_live_application() {
    let (app, home, worker) = open();
    assert!(
        !home.join("runtime-environment-credentials").exists(),
        "deployment requires a fresh home"
    );

    let started = Instant::now();
    let Response::CloudflareDeployEnvironment(preflight) =
        send(&app, Command::InspectCloudflareDeployEnvironment)
    else {
        panic!("expected deploy preflight");
    };
    assert!(preflight.wrangler_available, "Wrangler unavailable");
    assert!(preflight.authenticated, "Wrangler login unavailable");
    assert!(preflight.docker_available, "Docker unavailable");
    assert!(preflight.template_available, "bundled template unavailable");
    eprintln!(
        "1. Bundled template preflight passed in {:.2?}",
        started.elapsed()
    );

    let started = Instant::now();
    let Response::CloudflareSandboxDeployed(deployed) = send(
        &app,
        Command::DeployCloudflareSandbox {
            request: CloudflareDeployRequest {
                worker_name: worker.clone(),
                sandbox_id: SANDBOX.into(),
                instance_type: "basic".into(),
                runtime_name: Some("CF Live Accept".into()),
                runtime_id: Some(RUNTIME.into()),
            },
        },
    ) else {
        panic!("expected deployment result");
    };
    assert!(deployed.token_saved);
    assert!(deployed.worker_name == worker);
    assert_eq!(deployed.sandbox_id, SANDBOX);
    assert_eq!(deployed.instance_type, "basic");
    let credentials = home.join("runtime-environment-credentials");
    assert_eq!(
        fs::metadata(&credentials).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let entries = fs::read_dir(credentials)
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert!(entry.file_type().unwrap().is_file());
    assert_eq!(
        entry.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    let credential: serde_json::Value =
        serde_json::from_slice(&fs::read(entry.path()).unwrap()).unwrap();
    let bearer = credential["bearer"]
        .as_str()
        .filter(|token| !token.is_empty())
        .expect("saved bearer");
    assert!(
        !fs::read_to_string(home.join("generic-config.json"))
            .unwrap()
            .contains(bearer)
    );
    let Response::ListAgentRuntimes(catalog) = send(&app, Command::ListAgentRuntimes) else {
        panic!("expected runtime catalog");
    };
    assert!(
        catalog
            .iter()
            .any(|item| item.id == deployed.runtime.id && item.auth == EnvironmentAuth::Configured)
    );
    eprintln!(
        "2. Deployment, catalog, and private credentials passed in {:.2?}",
        started.elapsed()
    );

    let started = Instant::now();
    let unauthorized = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let response = reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .no_proxy()
                .build()
                .unwrap()
                .get(format!(
                    "{}v1/sandboxes/{SANDBOX}/status",
                    deployed.endpoint_url
                ))
                .send()
                .await
                .map_err(|_| ())?;
            let status = response.status().as_u16();
            if status == 503 {
                let detail = response.text().await.map_err(|_| ())?;
                if detail.contains("sandbox_token_unconfigured") {
                    eprintln!("   Worker edge returned sandbox_token_unconfigured");
                }
            }
            Ok::<_, ()>(status)
        })
        .expect("unauthenticated request reached Worker");
    assert_eq!(unauthorized, 401);
    let Response::CloudflareSandboxes(sandboxes) = send(
        &app,
        Command::ListCloudflareSandboxes {
            endpoint_url: deployed.endpoint_url,
            auth_token: None,
            runtime_id: Some(RUNTIME.into()),
        },
    ) else {
        panic!("expected sandbox catalog");
    };
    assert!(
        sandboxes
            .iter()
            .any(|item| item.id == SANDBOX && item.backend.as_deref() == Some("do_container"))
    );
    let cold_start = Instant::now();
    let initial = control(&app, RuntimeLifecycleAction::Start);
    assert!(
        matches!(
            initial.health.lifecycle_state,
            RuntimeLifecycleState::Starting | RuntimeLifecycleState::Running
        ),
        "accepted cold start must report a pending or running container"
    );
    eprintln!(
        "   Start accepted as {:?} in {:.2?}",
        initial.health.lifecycle_state,
        cold_start.elapsed()
    );
    await_state(&app, RuntimeLifecycleState::Running, initial);
    eprintln!(
        "   Cold start reached Running in {:.2?}",
        cold_start.elapsed()
    );
    let health = probe(&app).health;
    assert!(
        health.connection == RuntimeHealthCheck::Available,
        "connection unavailable"
    );
    assert!(
        health.bootstrap == RuntimeHealthCheck::Available,
        "bootstrap unavailable"
    );
    assert!(health.capabilities.interactive_stdio);

    let settings = RuntimeEnvironmentSettings {
        timezone: Some("Asia/Shanghai".into()),
        locale: Some("en_US.UTF-8".into()),
        compute_profile: deployed.runtime.environment_settings.compute_profile,
        ..Default::default()
    };
    assert!(matches!(
        send(
            &app,
            Command::ConfigureAgentRuntime {
                runtime_id: RUNTIME.into(),
                settings: settings.clone()
            }
        ),
        Response::ConfigureAgentRuntime(_)
    ));
    let Response::ReadAgentRuntime(view) = send(
        &app,
        Command::ReadAgentRuntime {
            runtime_id: RUNTIME.into(),
        },
    ) else {
        panic!("expected saved runtime");
    };
    assert!(view.runtime.environment_settings == settings);
    let restart = Instant::now();
    let initial = control(&app, RuntimeLifecycleAction::Restart);
    await_state(&app, RuntimeLifecycleState::Running, initial);
    eprintln!(
        "   Restart after configuration reached Running in {:.2?}",
        restart.elapsed()
    );
    eprintln!(
        "3. HTTP 401, saved-auth listing, probe, start and configuration passed in {:.2?}",
        started.elapsed()
    );

    let started = Instant::now();
    let directory = "/workspace/accept-dir";
    let checkout = "/workspace/accept-git";
    for request in [
        WorkspaceProvisionRequest::CreateDirectory {
            name: None,
            runtime_path: directory.into(),
        },
        WorkspaceProvisionRequest::GitClone {
            name: None,
            repo_url: "https://github.com/octocat/Hello-World.git".into(),
            target_path: checkout.into(),
            git_ref: None,
        },
    ] {
        assert!(matches!(
            send(
                &app,
                Command::ProvisionRuntimeWorkspace {
                    runtime_id: RUNTIME.into(),
                    request
                }
            ),
            Response::RuntimeWorkspaceProvisioned(WorkspaceProvisionOutcome::Provisioned { .. })
        ));
    }
    let Response::RuntimeWorkspaceCatalog(workspaces) = send(
        &app,
        Command::ListRuntimeWorkspaces {
            runtime_id: RUNTIME.into(),
        },
    ) else {
        panic!("expected workspace catalog");
    };
    for path in [directory, checkout] {
        assert!(
            workspaces
                .workspaces
                .iter()
                .any(|workspace| { workspace.roots.iter().any(|root| root.runtime_path == path) }),
            "missing provisioned workspace {path}"
        );
    }
    eprintln!(
        "4. Directory and public Git clone listed in {:.2?}",
        started.elapsed()
    );
}

#[test]
#[ignore = "stops the explicitly provisioned Slice 5 sandbox"]
fn cloudflare_live_stop() {
    let (app, _, worker) = open();
    let Response::ReadAgentRuntime(view) = send(
        &app,
        Command::ReadAgentRuntime {
            runtime_id: RUNTIME.into(),
        },
    ) else {
        panic!("expected saved runtime");
    };
    let velune_application_api::RuntimeEnvironmentSpec::CloudflareSandbox {
        endpoint_url,
        sandbox_id,
        ..
    } = view.runtime.spec
    else {
        panic!("expected saved Cloudflare target");
    };
    let expected_host_prefix = format!("{worker}.");
    let endpoint = url::Url::parse(&endpoint_url).expect("valid saved target");
    assert!(endpoint.host_str().is_some_and(
        |host| host.starts_with(&expected_host_prefix) && host.ends_with(".workers.dev")
    ));
    assert_eq!(sandbox_id, SANDBOX);

    let started = Instant::now();
    let initial = control(&app, RuntimeLifecycleAction::Stop);
    eprintln!(
        "   Stop accepted as {:?} in {:.2?}",
        initial.health.lifecycle_state,
        started.elapsed()
    );
    await_state(&app, RuntimeLifecycleState::Stopped, initial);
    eprintln!("7. Stop converged to Stopped in {:.2?}", started.elapsed());
}
