use super::*;
use crate::ClientView;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::Path,
    thread,
};
use velune_agent_runtime::execution as driver;
use velune_application_api::{
    AgentRuntime, AgentRuntimeCredential, CloudflareDeployRequest, CloudflareDeployResult,
    RuntimeEnvironmentSpec, RuntimeHealthCheck, RuntimeLifecycleState,
};
use velune_test_support::TempRoot;

const TRANSIENT: &str = "fixture-transient-cloudflare";
const SAVED: &str = "fixture-saved-cloudflare";

fn options(root: &TempRoot) -> Options {
    Options {
        home_directory: root.dir("app"),
        resources_directory: root.dir("resources"),
    }
}

fn view() -> ClientViewId {
    ClientViewId("cloudflare-tests".into())
}

fn runtime(endpoint: String) -> AgentRuntime {
    AgentRuntime {
        id: "runtime".into(),
        name: "Fixture".into(),
        spec: RuntimeEnvironmentSpec::CloudflareSandbox {
            endpoint_url: endpoint,
            sandbox_id: "fixture".into(),
            managed_home_root: None,
            remote_resources_directory: None,
        },
        environment_settings: Default::default(),
        built_in: false,
        enabled: true,
    }
}

fn serve(handler: impl FnOnce(TcpListener) + Send + 'static) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    (endpoint, thread::spawn(move || handler(listener)))
}

fn respond(listener: &TcpListener, path: &str, bearer: Option<&str>, status: &str, body: &str) {
    let (mut stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.split_whitespace().nth(1), Some(path));
    let mut auth = None;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("authorization")
        {
            auth = value.trim().strip_prefix("Bearer ").map(str::to_owned);
        }
    }
    assert!(auth.as_deref() == bearer, "unexpected authorization scope");
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ).unwrap();
}

#[test]
fn cloudflare_draft_probe_uses_transient_and_matching_saved_credentials() {
    let (endpoint, server) = serve(|listener| {
        let status = r#"{"state":"running","capabilities":{"interactive_stdio":false,"detached_sessions":true}}"#;
        respond(
            &listener,
            "/v1/sandboxes/fixture/status",
            Some(TRANSIENT),
            "200 OK",
            status,
        );
        respond(
            &listener,
            "/v1/sandboxes/fixture/status",
            Some(TRANSIENT),
            "401 Unauthorized",
            TRANSIENT,
        );
        respond(
            &listener,
            "/v1/sandboxes/fixture/status",
            Some(SAVED),
            "200 OK",
            r#"{"state":"running"}"#,
        );
        respond(
            &listener,
            "/v1/sandboxes/other/status",
            None,
            "200 OK",
            status,
        );
        respond(
            &listener,
            "/v1/sandboxes/fixture/status",
            None,
            "200 OK",
            status,
        );
    });
    let root = TempRoot::new("cloudflare-draft");
    let service = ApplicationService::open(options(&root)).unwrap();
    let telemetry = velune_telemetry::ClientTelemetry::open(
        root.path(),
        velune_telemetry::TelemetryIdentity::new("test", "cloudflare").unwrap(),
        true,
        None,
    )
    .unwrap();
    let dispatch = telemetry.dispatch();
    let draft = runtime(endpoint.clone());
    let probe = |draft: AgentRuntime, bearer: Option<&str>| {
        tracing::dispatcher::with_default(&dispatch, || {
            service.execute(
                view(),
                Command::ProbeAgentRuntimeDraftWithCredential {
                    runtime: draft,
                    auth_token: bearer.map(|token| AgentRuntimeCredential::new(token.into())),
                },
            )
        })
    };
    let response = probe(draft.clone(), Some(TRANSIENT)).unwrap();
    assert!(
        !serde_json::to_string(&response)
            .unwrap()
            .contains(TRANSIENT)
    );
    let Response::ProbeAgentRuntimeDraft(report) = response else {
        panic!("wrong probe response")
    };
    assert!(report.has_auth_token);
    assert_eq!(report.health.connection, RuntimeHealthCheck::Available);
    assert!(!report.health.capabilities.interactive_stdio);
    let response = probe(draft.clone(), Some(TRANSIENT)).unwrap();
    assert!(
        !serde_json::to_string(&response)
            .unwrap()
            .contains(TRANSIENT)
    );
    let Response::ProbeAgentRuntimeDraft(report) = response else {
        panic!("wrong failed probe response")
    };
    assert!(matches!(
        report.health.connection,
        RuntimeHealthCheck::Unavailable { .. }
    ));
    let failure = probe(draft.clone(), Some("private-invalid-bearer\r\n"))
        .err()
        .unwrap();
    assert_eq!(failure.class(), FailureClass::Defect);
    assert!(!format!("{failure:?}").contains("private-invalid-bearer"));
    assert!(!root.exists("app/runtime-environment-credentials"));
    assert!(
        service
            .execute(
                view(),
                Command::ReadAgentRuntime {
                    runtime_id: draft.id.clone()
                }
            )
            .is_err()
    );

    service
        .execute(
            view(),
            Command::UpsertAgentRuntime {
                runtime: draft.clone(),
            },
        )
        .unwrap();
    service
        .execute(
            view(),
            Command::SetAgentRuntimeCredential {
                runtime_id: draft.id.clone(),
                token: AgentRuntimeCredential::new(SAVED.into()),
            },
        )
        .unwrap();
    let Response::ProbeAgentRuntimeDraft(report) =
        probe(runtime(format!("{endpoint}/")), Some("")).unwrap()
    else {
        panic!("wrong saved probe response")
    };
    assert!(report.has_auth_token);
    assert!(report.health.capabilities.interactive_stdio);
    let mut other = draft.clone();
    let RuntimeEnvironmentSpec::CloudflareSandbox { sandbox_id, .. } = &mut other.spec else {
        unreachable!()
    };
    *sandbox_id = "other".into();
    let Response::ProbeAgentRuntimeDraft(report) = probe(other, None).unwrap() else {
        panic!("wrong probe response")
    };
    assert!(!report.has_auth_token);
    let Response::ProbeAgentRuntimeDraft(report) = service
        .execute(view(), Command::ProbeAgentRuntimeDraft { runtime: draft })
        .unwrap()
    else {
        panic!("wrong legacy probe response")
    };
    assert!(!report.has_auth_token);
    server.join().unwrap();
    service.close(false).unwrap();
    assert!(telemetry.flush());
    let logs: Vec<_> = fs::read_dir(root.join("logs"))
        .unwrap()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect();
    assert!(
        logs.iter()
            .any(|log| log.contains("ProbeAgentRuntimeDraftWithCredential"))
    );
    for log in logs {
        assert!(!log.contains(TRANSIENT));
        assert!(!log.contains(SAVED));
        assert!(!log.contains("private-invalid-bearer"));
    }
}

#[test]
fn cloudflare_catalog_scopes_saved_bearer_to_normalized_endpoint() {
    const CATALOG: &str = r#"{"sandboxes":[{"id":"fixture","state":"running","updated_at_unix_ms":12,"compute_profile":{"instanceType":"basic"},"backend":"containers"}]}"#;
    let (endpoint, server) = serve(|listener| {
        respond(
            &listener,
            "/worker/v1/sandboxes",
            Some(TRANSIENT),
            "200 OK",
            CATALOG,
        );
        respond(
            &listener,
            "/worker/v1/sandboxes",
            Some(SAVED),
            "200 OK",
            CATALOG,
        );
        respond(
            &listener,
            "/other/v1/sandboxes",
            None,
            "401 Unauthorized",
            "{}",
        );
    });
    let (other_origin, other) = serve(|listener| {
        respond(
            &listener,
            "/worker/v1/sandboxes",
            None,
            "401 Unauthorized",
            "{}",
        );
    });
    let root = TempRoot::new("cloudflare-catalog");
    let service = ApplicationService::open(options(&root)).unwrap();
    let worker = format!("{endpoint}/worker");
    let list = |endpoint_url: String, bearer: Option<&str>, id: Option<&str>| {
        service.execute(
            view(),
            Command::ListCloudflareSandboxes {
                endpoint_url,
                auth_token: bearer.map(|token| AgentRuntimeCredential::new(token.into())),
                runtime_id: id.map(str::to_owned),
            },
        )
    };
    let response = list(worker.clone(), Some(TRANSIENT), None).unwrap();
    assert!(
        !serde_json::to_string(&response)
            .unwrap()
            .contains(TRANSIENT)
    );
    let Response::CloudflareSandboxes(items) = response else {
        panic!("wrong catalog response")
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, "fixture");
    assert_eq!(items[0].state, RuntimeLifecycleState::Running);
    assert_eq!(items[0].updated_at_unix_ms, Some(12));
    assert_eq!(items[0].backend.as_deref(), Some("containers"));
    assert_eq!(
        items[0]
            .compute_profile
            .as_ref()
            .unwrap()
            .instance_type
            .as_deref(),
        Some("basic")
    );
    assert!(!root.exists("app/runtime-environment-credentials"));
    let runtime = runtime(worker.clone());
    let id = runtime.id.clone();
    service
        .execute(view(), Command::UpsertAgentRuntime { runtime })
        .unwrap();
    service
        .execute(
            view(),
            Command::SetAgentRuntimeCredential {
                runtime_id: id.clone(),
                token: AgentRuntimeCredential::new(SAVED.into()),
            },
        )
        .unwrap();
    let response = list(format!("{worker}/"), None, Some(&id)).unwrap();
    assert!(matches!(response, Response::CloudflareSandboxes(_)));
    for mismatch in [
        format!("{endpoint}/other"),
        format!("{other_origin}/worker"),
    ] {
        let error = list(mismatch, None, Some(&id)).err().unwrap();
        assert_eq!(error.code, "http_status");
        assert!(!format!("{error:?}").contains(SAVED));
    }
    let error = list(
        "https://account:password@example.test".into(),
        Some(TRANSIENT),
        None,
    )
    .err()
    .unwrap();
    assert_eq!(error.class(), FailureClass::Defect);
    assert!(!format!("{error:?}").contains(TRANSIENT));
    server.join().unwrap();
    other.join().unwrap();
    service.close(false).unwrap();
}

#[cfg(unix)]
#[test]
fn cloudflare_inspect_honors_template_override_including_missing_path() {
    const OVERRIDE: &str = "VELUNE_CLOUDFLARE_SANDBOX_TEMPLATE_DIR";
    const FIXTURE: &str = "VELUNE_TEST_CLOUDFLARE_PREFLIGHT";
    if let Some(path) = std::env::var_os(FIXTURE) {
        let root = TempRoot::new("cloudflare-inspection");
        let service = ApplicationService::open(options(&root)).unwrap();
        let Response::CloudflareDeployEnvironment(env) = service
            .execute(view(), Command::InspectCloudflareDeployEnvironment)
            .unwrap()
        else {
            panic!("wrong preflight response")
        };
        assert!(env.wrangler_available && env.authenticated && env.docker_available);
        assert_eq!(env.wrangler_version.as_deref(), Some("4.119.0"));
        assert_eq!(env.account_name.as_deref(), Some("Fixture Account"));
        assert_eq!(env.docker_version.as_deref(), Some("29.0.0"));
        assert_eq!(env.template_available, Path::new(&path).is_dir());
        assert_eq!(env.detail.is_none(), env.template_available);
        service.close(false).unwrap();
        return;
    }

    let root = TempRoot::new("cloudflare-inspection-tools");
    root.executable(
        "bin/wrangler",
        r#"#!/bin/sh
case "$1" in
  --version) printf 'wrangler 4.119.0\n' ;;
  whoami) printf '| Fixture Account | 00000000000000000000000000000000 |\n' ;;
  *) exit 2 ;;
esac
"#,
    );
    root.executable("bin/docker", "#!/bin/sh\nprintf '29.0.0\\n'\n");
    root.write("override/wrangler.jsonc", "{}");
    root.write("override/src/index.ts", "export {};");
    for template in [root.join("override"), root.join("missing")] {
        let status = velune_process::command(std::env::current_exe().unwrap())
            .args(["--exact", "service::cloudflare_provisioning::tests::cloudflare_inspect_honors_template_override_including_missing_path"])
            .env(FIXTURE, &template)
            .env(OVERRIDE, &template)
            .env("PATH", root.join("bin"))
            .env("HOME", root.path())
            .status().unwrap();
        assert!(status.success());
    }
}

fn open_with_deploy(root: &TempRoot, deploy: DeployCloudflare) -> ApplicationService {
    let options = options(root);
    let (sender, receiver) = mpsc::channel();
    let owner_sender = sender.clone();
    let (native_user_messages, _) = broadcast::channel(1);
    let subscription = native_user_messages.downgrade();
    let (event_changes, mcp_events) = tokio::sync::watch::channel(());
    let queued_handoff_cancellations = Arc::new(Mutex::new(BTreeMap::new()));
    let owner_cancellations = queued_handoff_cancellations.clone();
    let (ready, initialized) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("cloudflare-fixture-owner".into())
        .spawn(move || {
            let mut application = Application::open(options).unwrap();
            application.runtime.native_user_messages = Some(native_user_messages);
            application.runtime.set_mcp_event_changes(event_changes);
            let mut owner = Owner::new(
                application,
                owner_sender,
                owner_cancellations,
                HistoryWorkers::start().unwrap(),
                CatalogWorker::start().unwrap(),
            );
            owner.cloudflare_jobs.deploy = deploy;
            ready
                .send(owner.waker(crate::local::OwnerEvent::Sessions))
                .unwrap();
            owner.run(receiver, None);
        })
        .unwrap();
    ApplicationService {
        sender,
        session_waker: initialized.recv().unwrap(),
        native_user_messages: subscription,
        mcp_events,
        queued_handoff_cancellations,
    }
}

fn deploy_command(runtime_id: Option<&str>) -> Command {
    Command::DeployCloudflareSandbox {
        request: CloudflareDeployRequest {
            worker_name: "velune-fixture".into(),
            sandbox_id: "isolated".into(),
            instance_type: "basic".into(),
            runtime_name: None,
            runtime_id: runtime_id.map(str::to_owned),
        },
    }
}

fn fixture_deploy(
    request: &driver::CloudflareDeployRequest,
    budget: &ProbeBudget,
) -> driver::Result<driver::CloudflareDeployOutcome> {
    assert_eq!(thread::current().name(), Some("velune-cloudflare"));
    fs::create_dir_all(&request.staging_root).unwrap();
    assert_eq!(
        request.staging_root.file_name().unwrap(),
        "cloudflare-deploy-staging"
    );
    assert!(request.template_dir.join("wrangler.jsonc").is_file());
    fs::write(request.staging_root.join("started"), []).unwrap();
    while !request.staging_root.join("finish").exists() {
        if budget.finished() {
            return Err(driver::Error::Execution {
                code: "cancelled",
                detail: "fixture cancelled".into(),
            });
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(driver::CloudflareDeployOutcome {
        endpoint_url: "https://velune-fixture.example.workers.dev/".into(),
        worker_name: request.worker_name.clone(),
        sandbox_id: request.sandbox_id.clone(),
        instance_type: request.instance_type.clone(),
        bearer_token: SAVED.into(),
    })
}

#[test]
fn cloudflare_deploy_keeps_owner_available_then_commits_catalog_and_private_credential() {
    let root = TempRoot::new("cloudflare-deploy");
    let service = open_with_deploy(&root, fixture_deploy);
    let command = deploy_command(Some("new-cloud"));
    let writer = service.clone();
    let deploy = thread::spawn(move || writer.execute(view(), command));
    let staging = Path::new("app/cloudflare-deploy-staging");
    assert!(root.wait_for(staging.join("started"), Duration::from_secs(5)));

    let (ready, read) = mpsc::channel();
    let impact = service.shutdown_impact().unwrap();
    let refused = service.close(false).unwrap_err();
    let reader = service.clone();
    let check_owner = thread::spawn(move || {
        let _ = ready.send(reader.execute(view(), Command::ListAgentRuntimes));
    });
    let before = read.recv_timeout(Duration::from_secs(2));
    root.touch(staging.join("finish"));
    check_owner.join().unwrap();
    let Response::ListAgentRuntimes(entries) =
        before.expect("owner blocked on deployment").unwrap()
    else {
        panic!("wrong catalog response")
    };
    assert!(entries.iter().all(|runtime| runtime.id != "new-cloud"));

    let response = deploy.join().unwrap().unwrap();
    assert_eq!(
        impact.stopping_work_count, 0,
        "部署需要等待，不能通过停止会话退出"
    );
    assert!(refused.message.contains("Cloudflare 沙箱正在部署"));
    assert!(refused.message.contains("velune-fixture"));
    let work_ids = refused.diagnostics.shutdown_work_ids();
    assert_eq!(work_ids.len(), 1);
    assert!(!refused.message.contains(&work_ids[0]));
    assert_eq!(
        impact
            .blocking_failure
            .as_ref()
            .map(|failure| failure.message.as_str()),
        Some(refused.message.as_str())
    );
    assert!(!serde_json::to_string(&response).unwrap().contains(SAVED));
    let Response::CloudflareSandboxDeployed(result) = response else {
        panic!("wrong deploy response")
    };
    let CloudflareDeployResult {
        runtime,
        token_saved,
        ..
    } = result;
    assert!(token_saved);
    assert_eq!(runtime.id, "new-cloud");
    assert_eq!(runtime.name, "velune-fixture");
    assert_eq!(
        runtime
            .environment_settings
            .compute_profile
            .as_ref()
            .unwrap()
            .instance_type
            .as_deref(),
        Some("basic")
    );
    let directory = root.join("app/runtime-environment-credentials");
    let paths = fs::read_dir(&directory)
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(paths.len(), 1);
    let path = paths[0].path();
    assert!(fs::read_to_string(&path).unwrap().contains(SAVED));
    assert!(!root.read("app/generic-config.json").contains(SAVED));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    let conflict = service
        .execute(view(), deploy_command(Some(&runtime.id)))
        .err()
        .unwrap();
    assert_eq!(conflict.class(), FailureClass::Stale);
    service.close(false).unwrap();
    let restarted = ApplicationService::open(options(&root)).unwrap();
    let Response::ReadAgentRuntime(saved) = restarted
        .execute(
            view(),
            Command::ReadAgentRuntime {
                runtime_id: runtime.id.clone(),
            },
        )
        .unwrap()
    else {
        panic!("wrong runtime response")
    };
    assert_eq!(saved.runtime, runtime);
    assert_eq!(
        saved.auth,
        velune_application_api::runtime_catalog::EnvironmentAuth::Configured
    );
    restarted.close(false).unwrap();
}

#[test]
fn cloudflare_deploy_handles_validation_cancellation_and_failed_publication() {
    let root = TempRoot::new("cloudflare-deploy-errors");
    let service = open_with_deploy(&root, fixture_deploy);
    let staging = Path::new("app/cloudflare-deploy-staging");
    let Command::DeployCloudflareSandbox { mut request } = deploy_command(None) else {
        unreachable!()
    };
    request.instance_type = "unsupported".into();
    let invalid = service
        .execute(view(), Command::DeployCloudflareSandbox { request })
        .err()
        .unwrap();
    assert_eq!(invalid.class(), FailureClass::Defect);
    assert!(!root.exists(staging));

    let cancellation = crate::SubmissionCancellation::default();
    let flag = cancellation.clone();
    let writer = service.clone();
    let deploy = thread::spawn(move || {
        writer.submit(
            ClientView::Primary(view()),
            deploy_command(None),
            Some(flag),
        )
    });
    assert!(root.wait_for(staging.join("started"), Duration::from_secs(5)));
    cancellation.cancel();
    let cancelled = deploy.join().unwrap().err().unwrap();
    assert_eq!(cancelled.code, "cancelled");
    assert!(!root.exists("app/runtime-environment-credentials"));

    root.touch(staging.join("finish"));
    fs::create_dir(crate::repository::commit_failure_path(
        &root.join("app/generic-config.json"),
    ))
    .unwrap();
    let failed = service.execute(view(), deploy_command(None)).err().unwrap();
    assert_eq!(failed.code, "cloudflare_deploy_catalog");
    assert!(!format!("{failed:?}").contains(SAVED));
    assert_eq!(
        fs::read_dir(root.join("app/runtime-environment-credentials"))
            .unwrap()
            .count(),
        0
    );
    assert!(
        service
            .execute(
                view(),
                Command::ReadAgentRuntime {
                    runtime_id: "cloudflare-velune-fixture".into()
                }
            )
            .is_err()
    );
    fs::remove_dir(crate::repository::commit_failure_path(
        &root.join("app/generic-config.json"),
    ))
    .unwrap();
    fs::remove_dir(root.join("app/runtime-environment-credentials")).unwrap();
    root.touch("app/runtime-environment-credentials");
    let failed = service.execute(view(), deploy_command(None)).err().unwrap();
    assert_eq!(failed.code, "cloudflare_deploy_catalog");
    assert!(
        service
            .execute(
                view(),
                Command::ReadAgentRuntime {
                    runtime_id: "cloudflare-velune-fixture".into()
                }
            )
            .is_err()
    );
    fs::remove_file(root.join("app/runtime-environment-credentials")).unwrap();
    let Response::CloudflareSandboxDeployed(result) =
        service.execute(view(), deploy_command(None)).unwrap()
    else {
        panic!("wrong retry response")
    };
    assert_eq!(result.runtime.id, "cloudflare-velune-fixture");
    let Response::CloudflareSandboxDeployed(second) =
        service.execute(view(), deploy_command(None)).unwrap()
    else {
        panic!("wrong second response")
    };
    assert_eq!(second.runtime.id, "cloudflare-velune-fixture-2");
    service.close(false).unwrap();
}

#[test]
fn cloudflare_deploy_failure_preserves_driver_diagnostics_across_the_owner_reply() {
    const DETAIL: &str = "wrangler deploy 执行失败（Worker：velune-fixture，exit status: 42）\n\
        stderr：\n✘ Cloudflare API request failed\n  Container image rejected [code: 10004]\n\
        stdout：\nBuilding container for velune-fixture";
    let root = TempRoot::new("cloudflare-deploy-diagnostic");
    let service = open_with_deploy(&root, |_, _| {
        Err(driver::Error::Execution {
            code: "process_exit",
            detail: DETAIL.into(),
        })
    });
    let Err(error) = service.execute(view(), deploy_command(None)) else {
        panic!("the CLI failure was reported as success");
    };
    assert_eq!(error.class(), FailureClass::Unavailable);
    assert_eq!(error.code, "process_exit");
    assert_eq!(error.message, DETAIL);
    service.close(false).unwrap();
}

#[test]
fn cloudflare_deploy_intent_waits_for_prior_deploy() {
    use crate::service::intent_tests::enqueue;

    let root = TempRoot::new("cloudflare-deploy-queue");
    let service = open_with_deploy(&root, fixture_deploy);
    let first = enqueue(&service, &view(), deploy_command(Some("first-cloud")));
    let staging = Path::new("app/cloudflare-deploy-staging");
    assert!(root.wait_for(staging.join("started"), Duration::from_secs(5)));
    let second = enqueue(&service, &view(), deploy_command(Some("second-cloud")));
    service.execute(view(), Command::ListAgentRuntimes).unwrap();
    root.touch(staging.join("finish"));

    for (reply, name) in [(first, "first-cloud"), (second, "second-cloud")] {
        let Response::CloudflareSandboxDeployed(result) = reply
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap()
            .response
        else {
            panic!("expected the deployment receipt for {name}");
        };
        assert_eq!(result.runtime.id, name);
    }
    service.close(false).unwrap();
}
