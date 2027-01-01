use super::*;
use crate::execution::ExecutionTarget;
#[cfg(unix)]
use crate::execution::install_resources;
use serde_json::json;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    thread,
};
use velune_process::command;

const TOKEN: &str = "fixture-private-bearer-token";

pub(in crate::execution) struct TestRequest {
    pub(in crate::execution) line: String,
    pub(in crate::execution) authorization: Option<String>,
    pub(in crate::execution) body: Vec<u8>,
}

pub(in crate::execution) fn read_request(stream: &TcpStream) -> TestRequest {
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let mut authorization = None;
    let mut length = 0;
    loop {
        let mut header = String::new();
        assert_ne!(reader.read_line(&mut header).unwrap(), 0);
        if header == "\r\n" {
            break;
        }
        let (name, value) = header.split_once(':').unwrap();
        if name.eq_ignore_ascii_case("authorization") {
            authorization = Some(value.trim().into());
        }
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    TestRequest {
        line,
        authorization,
        body,
    }
}

pub(in crate::execution) fn reply(stream: &mut TcpStream, status: &str, bytes: &[u8]) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    )
    .unwrap();
    stream.write_all(bytes).unwrap();
}

fn server(
    requests: usize,
    mut handle: impl FnMut(TestRequest, &mut TcpStream) + Send + 'static,
) -> (CloudflareSandboxTarget, thread::JoinHandle<()>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", server.local_addr().unwrap());
    let thread = thread::spawn(move || {
        let auth = format!("Bearer {TOKEN}");
        for _ in 0..requests {
            let (mut stream, _) = server.accept().unwrap();
            let request = read_request(&stream);
            assert_eq!(request.authorization.as_deref(), Some(auth.as_str()));
            handle(request, &mut stream);
        }
    });
    let target = CloudflareSandboxTarget::new(endpoint, "guest-1".into())
        .with_auth_token(Some(TOKEN.into()));
    (target, thread)
}

#[test]
fn localhost_lifecycle_observes_status_and_configuration_only_posts() {
    let settings = RuntimeEnvironmentSettings {
        timezone: Some("Asia/Hong_Kong".into()),
        locale: Some("en_US.UTF-8".into()),
        ..Default::default()
    };
    let expected_body = serde_json::to_value(&settings).unwrap();
    let calls = [
        ("GET", "status", "stopped"),
        ("POST", "start", ""),
        ("GET", "status", "running"),
        ("POST", "configure", ""),
        ("POST", "restart", ""),
        ("GET", "status", "running"),
        ("POST", "stop", ""),
        ("GET", "status", "stopped"),
    ];
    let mut calls = calls.into_iter();
    let (target, worker) = server(calls.len(), move |request, stream| {
        let (method, operation, state) = calls.next().unwrap();
        assert_eq!(
            request.line,
            format!("{method} /v1/sandboxes/guest-1/{operation} HTTP/1.1\r\n")
        );
        if operation == "configure" {
            assert_eq!(
                serde_json::from_slice::<Value>(&request.body).unwrap(),
                expected_body
            );
        } else {
            assert!(request.body.is_empty());
        }
        if method == "GET" {
            let body = json!({
                "state": state,
                "bootstrap_ready": state == "running",
                "resources_ready": state == "running",
                "compute_profile": {"cpuCores": 2},
            });
            reply(stream, "200 OK", &serde_json::to_vec(&body).unwrap());
        } else {
            reply(stream, "204 No Content", b"");
        }
    });
    let budget = ProbeBudget::new(Duration::from_secs(15));
    assert_eq!(
        target.status(&budget).unwrap().state,
        RuntimeLifecycleState::Stopped
    );
    assert_eq!(
        target
            .lifecycle(RuntimeLifecycleAction::Start, &budget)
            .unwrap()
            .state,
        RuntimeLifecycleState::Running
    );
    target.configure(&settings, &budget).unwrap();
    assert_eq!(
        target
            .lifecycle(RuntimeLifecycleAction::Restart, &budget)
            .unwrap()
            .state,
        RuntimeLifecycleState::Running
    );
    assert_eq!(
        target
            .lifecycle(RuntimeLifecycleAction::Stop, &budget)
            .unwrap()
            .state,
        RuntimeLifecycleState::Stopped
    );
    worker.join().unwrap();
}

#[test]
fn accepted_lifecycle_mutations_report_observed_transitional_status() {
    let mut expected = [
        ("POST", "start", "202 Accepted", ""),
        ("GET", "status", "200 OK", r#"{"state":"starting"}"#),
        ("GET", "status", "200 OK", r#"{"state":"running"}"#),
        ("POST", "stop", "202 Accepted", r#"{"state":"stopped"}"#),
        ("GET", "status", "200 OK", r#"{"state":"stopping"}"#),
        ("POST", "restart", "202 Accepted", ""),
        ("GET", "status", "200 OK", r#"{"state":"starting"}"#),
    ]
    .into_iter();
    let (target, worker) = server(expected.len(), move |request, stream| {
        let (method, operation, status, body) = expected.next().unwrap();
        assert_eq!(
            request.line,
            format!("{method} /v1/sandboxes/guest-1/{operation} HTTP/1.1\r\n")
        );
        reply(stream, status, body.as_bytes());
    });
    let budget = ProbeBudget::new(Duration::from_secs(5));
    let accepted = target
        .lifecycle(RuntimeLifecycleAction::Start, &budget)
        .unwrap();
    assert_eq!(accepted.state, RuntimeLifecycleState::Starting);
    assert_eq!(
        target.status(&budget).unwrap().state,
        RuntimeLifecycleState::Running
    );
    for (action, state) in [
        (
            RuntimeLifecycleAction::Stop,
            RuntimeLifecycleState::Stopping,
        ),
        (
            RuntimeLifecycleAction::Restart,
            RuntimeLifecycleState::Starting,
        ),
    ] {
        assert_eq!(target.lifecycle(action, &budget).unwrap().state, state);
    }
    worker.join().unwrap();
}

#[test]
fn list_and_status_decode_both_old_and_extended_worker_responses() {
    let mut calls = [
        (
            "/v1/sandboxes",
            json!({"sandboxes": [
                {"id": "guest-1", "state": "running", "updated_at_unix_ms": 1730000000000_u64,
                 "backend": "do_container", "compute_profile": {"cpuCores": 2}},
                {"id": "legacy", "state": "stopped"}
            ]}),
        ),
        ("/v1/sandboxes/guest-1/status", json!({"state": "stopped"})),
        (
            "/v1/sandboxes/guest-1/status",
            json!({"state": "running", "backend": "do_container",
            "capabilities": {"interactive_stdio": true, "detached_sessions": true}}),
        ),
    ]
    .into_iter();
    let (target, worker) = server(calls.len(), move |request, stream| {
        let (path, body) = calls.next().unwrap();
        assert_eq!(request.line, format!("GET {path} HTTP/1.1\r\n"));
        reply(stream, "200 OK", &serde_json::to_vec(&body).unwrap());
    });
    let budget = ProbeBudget::new(Duration::from_secs(5));
    let list = CloudflareSandboxTarget::list_sandboxes(&target.endpoint_url, Some(TOKEN), &budget)
        .unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, "guest-1");
    assert_eq!(list[0].backend.as_deref(), Some("do_container"));
    assert_eq!(list[0].updated_at_unix_ms, Some(1730000000000));
    assert_eq!(list[0].compute_profile.as_ref().unwrap().cpu_cores, Some(2));
    assert_eq!(list[1].state, RuntimeLifecycleState::Stopped);
    assert_eq!(list[1].updated_at_unix_ms, None);
    let old = target.status(&budget).unwrap();
    assert_eq!(old.backend, None);
    assert_eq!(old.capabilities, None);
    let current = target.status(&budget).unwrap();
    assert_eq!(current.backend.as_deref(), Some("do_container"));
    assert_eq!(
        current.capabilities,
        Some(CloudflareSandboxRemoteCapabilities {
            interactive_stdio: true,
            detached_sessions: true,
        })
    );
    worker.join().unwrap();
    assert_eq!(
        CloudflareSandboxTarget::list_sandboxes("http://example.test", Some(TOKEN), &budget)
            .unwrap_err()
            .code(),
        "invalid_target"
    );
    assert_eq!(
        CloudflareSandboxTarget::list_sandboxes(&target.endpoint_url, Some("bad\nheader"), &budget)
            .unwrap_err()
            .code(),
        "invalid_credential"
    );
}

#[test]
fn localhost_exec_transmits_argv_env_cwd_and_binary_stdin() {
    let (target, worker) = server(1, |request, stream| {
        assert_eq!(request.line, "POST /v1/sandboxes/guest-1/exec HTTP/1.1\r\n");
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(body["argv"], json!(["tool", "arg ' \" ;"]));
        assert_eq!(
            body["environment"],
            json!({
                "ADDED": "first\nsecond", "REMOVED": null, "HOME": "/guest/home",
                "TZ": "Asia/Hong_Kong",
            })
        );
        assert_eq!(body["cwd"], "/guest/work");
        let timeout = body["timeout_ms"].as_u64().unwrap();
        assert!((1..=15000).contains(&timeout));
        let input = STANDARD
            .decode(body["stdin_base64"].as_str().unwrap())
            .unwrap();
        assert_eq!(input, b"\0\xffstdin");
        let output = json!({"exit_code": 0, "stdout_base64": STANDARD.encode(&input)});
        reply(stream, "200 OK", &serde_json::to_vec(&output).unwrap());
    });
    let target = ExecutionTarget::CloudflareSandbox(target);
    let mut process = command("tool");
    process
        .arg("arg ' \" ;")
        .env("ADDED", "first\nsecond")
        .env_remove("REMOVED")
        .current_dir("/guest/work");
    assert_eq!(
        target
            .output_with_settings(
                process,
                Some(b"\0\xffstdin".to_vec()),
                Some(Path::new("/guest/home")),
                &RuntimeEnvironmentSettings {
                    timezone: Some("Asia/Hong_Kong".into()),
                    ..Default::default()
                },
            )
            .unwrap(),
        b"\0\xffstdin"
    );
    worker.join().unwrap();
    assert!(target.capabilities().interactive_stdio);
    assert!(
        target
            .prepare_interactive(command("tool"), None, &Default::default())
            .is_ok()
    );
    let err = target.prepare_helper(command("tool")).err().unwrap();
    assert_eq!(err.code(), "unsupported_stream");
}

#[cfg(unix)]
#[test]
fn localhost_exec_runs_bootstrap_for_files_and_resources() {
    use std::process::Stdio;
    use velune_test_support::TempRoot;

    let root = TempRoot::new("cloudflare-bootstrap");
    let bundle = root.dir("bundle");
    for name in include_str!("../../resource-scripts.txt").lines() {
        let script = bundle.join(name);
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(script, name).unwrap();
    }
    let directory = root.path().join("guest");
    let file = directory.join("file");
    let resources = directory.join("resources");
    let (target, worker) = server(9, move |request, stream| {
        assert_eq!(request.line, "POST /v1/sandboxes/guest-1/exec HTTP/1.1\r\n");
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let argv = body["argv"].as_array().unwrap();
        let input = STANDARD
            .decode(body["stdin_base64"].as_str().unwrap())
            .unwrap();
        let mut child = command(argv[0].as_str().unwrap())
            .args(argv[1..].iter().map(|arg| arg.as_str().unwrap()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&input).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let output = json!({"exit_code": output.status.code().unwrap(), "stdout_base64": STANDARD.encode(output.stdout)});
        reply(stream, "200 OK", &serde_json::to_vec(&output).unwrap());
    });
    let target = ExecutionTarget::CloudflareSandbox(target);
    target.create_dir_all(&directory).unwrap();
    assert!(target.is_directory(&directory).unwrap());
    target.write_file_atomic(&file, b"\0binary\xff").unwrap();
    assert_eq!(target.read_file(&file).unwrap(), b"\0binary\xff");
    assert_eq!(target.read_file_up_to(&file, Some(4)).unwrap(), b"\0bin");
    install_resources(&target, &bundle, &resources).unwrap();
    let name = include_str!("../../resource-scripts.txt")
        .lines()
        .next()
        .unwrap();
    assert_eq!(
        target.read_file(&resources.join(name)).unwrap(),
        name.as_bytes()
    );
    target.remove_dir_all(&directory).unwrap();
    assert!(!target.path_exists(&directory).unwrap());
    worker.join().unwrap();
}

#[test]
fn localhost_http_rejects_redirects_and_sanitizes_worker_errors() {
    let (target, worker) = server(3, |request, stream| {
        if request.line.contains("/exec ") {
            let body = json!({"exit_code": 23, "stdout_base64": TOKEN, "stderr": TOKEN});
            reply(stream, "200 OK", &serde_json::to_vec(&body).unwrap());
        } else if request.line.contains("/restart ") {
            reply(stream, "403 Forbidden", TOKEN.as_bytes());
        } else {
            write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://192.0.2.1/{TOKEN}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
    });
    let budget = ProbeBudget::new(Duration::from_secs(15));
    let redirect = target.status(&budget).unwrap_err();
    let rejected = target
        .lifecycle(RuntimeLifecycleAction::Restart, &budget)
        .unwrap_err();
    let nonzero = target
        .output(
            command("tool"),
            &RuntimeEnvironmentSettings::default(),
            None,
            &budget,
        )
        .unwrap_err();
    assert_eq!(redirect.code(), "http_status");
    assert_eq!(rejected.code(), "http_status");
    assert_eq!(nonzero.code(), "process_exit");
    for description in [
        format!("{target:?}"),
        serde_json::to_string(&target).unwrap(),
        redirect.to_string(),
        rejected.to_string(),
        nonzero.to_string(),
    ] {
        assert!(!description.contains(TOKEN));
    }
    worker.join().unwrap();
}

#[test]
fn localhost_http_distinguishes_accepted_mutation_from_status_failure() {
    let (target, worker) = server(2, |request, stream| {
        if request.line.starts_with("POST ") {
            reply(stream, "204 No Content", b"");
        } else {
            reply(stream, "503 Service Unavailable", TOKEN.as_bytes());
        }
    });
    let budget = ProbeBudget::new(Duration::from_secs(15));
    let error = target
        .lifecycle(RuntimeLifecycleAction::Restart, &budget)
        .unwrap_err();
    assert_eq!(error.code(), "accepted_status_unavailable");
    assert!(!error.to_string().contains(TOKEN));
    worker.join().unwrap();
}

#[test]
fn localhost_http_obeys_budget_and_response_limit() {
    let (target, worker) = server(1, |_, stream| {
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            MAX_CONTROL_BODY + 1
        )
        .unwrap();
    });
    let budget = ProbeBudget::new(Duration::from_secs(15));
    assert_eq!(target.status(&budget).unwrap_err().code(), "body_limit");
    worker.join().unwrap();

    let (target, worker) = server(1, |_, stream| {
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        assert_eq!(stream.read(&mut [0; 1]).unwrap(), 0);
    });
    let budget = ProbeBudget::new(Duration::from_millis(250));
    assert_eq!(target.status(&budget).unwrap_err().code(), "timeout");
    worker.join().unwrap();

    let budget = ProbeBudget::new(Duration::from_secs(15));
    budget.cancel();
    assert_eq!(target.status(&budget).unwrap_err().code(), "cancelled");
}

#[test]
fn cloudflare_rejects_inline_credentials_unencrypted_network_and_invalid_ids() {
    for (url, id) in [
        ("http://example.com", "valid"),
        ("http://127.0.0.2", "valid"),
        ("https://user:secret@example.com", "valid"),
        ("https://example.com?private", "valid"),
        ("https://example.com", "../other"),
    ] {
        let target = CloudflareSandboxTarget::new(url.into(), id.into());
        let error = target.validate().unwrap_err();
        assert_eq!(error.code(), "invalid_target");
        assert!(!error.to_string().contains("secret"));
    }
    let invalid_auth = CloudflareSandboxTarget::new("https://example.com".into(), "valid".into())
        .with_auth_token(Some("bad\r\nheader".into()));
    assert_eq!(
        invalid_auth.validate().unwrap_err().code(),
        "invalid_credential"
    );
}

#[test]
fn equivalent_cloudflare_endpoints_keep_one_target_identity() {
    let target = |endpoint: &str, token: &str| {
        ExecutionTarget::CloudflareSandbox(
            CloudflareSandboxTarget::new(endpoint.into(), "guest-1".into())
                .with_auth_token(Some(token.into())),
        )
    };
    let first = target("https://WORKER.example:443/base/", "first");
    let second = target("https://worker.example/base", "second");
    let different = target("https://worker.example/other", "first");
    assert_eq!(first.target_identity_key(), second.target_identity_key());
    assert_ne!(first.target_identity_key(), different.target_identity_key());
}

#[test]
fn workspace_inventory_creation_and_clone_use_bounded_exec() {
    use crate::execution::{
        WorkspaceExchangeMode, WorkspaceProvisionOutcome as Outcome,
        WorkspaceProvisionRequest as Request,
    };
    let mut call = 0;
    let (cloud, worker) = server(3, move |request, stream| {
        assert_eq!(request.line, "POST /v1/sandboxes/guest-1/exec HTTP/1.1\r\n");
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let output = match call {
            0 => {
                assert_eq!(body["argv"][0], "python3");
                assert_eq!(body["argv"][3], "/workspace");
                br#"["project a"]"#.as_slice()
            }
            1 => {
                let frame = STANDARD
                    .decode(body["stdin_base64"].as_str().unwrap())
                    .unwrap();
                let frame = frame.strip_prefix(PROGRAM.as_bytes()).unwrap();
                let line = frame.iter().position(|c| *c == b'\n').unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&frame[line + 1..]).unwrap(),
                    json!({"operation":"mkdir","path":"/workspace/project b"})
                );
                b""
            }
            2 => {
                assert_eq!(
                    body["argv"],
                    json!([
                        "git",
                        "clone",
                        "--",
                        "https://example.org/r",
                        "/workspace/r"
                    ])
                );
                assert_eq!(body["environment"]["GIT_TERMINAL_PROMPT"], "0");
                assert!((15001..=60000).contains(&body["timeout_ms"].as_u64().unwrap()));
                b""
            }
            _ => unreachable!(),
        };
        call += 1;
        reply(
            stream,
            "200 OK",
            json!({"exit_code":0,"stdout_base64":STANDARD.encode(output)})
                .to_string()
                .as_bytes(),
        );
    });
    let target = ExecutionTarget::CloudflareSandbox(cloud);
    let budget = ProbeBudget::new(Duration::from_secs(60));
    let inventory = target.list_workspaces(&budget).unwrap();
    assert_eq!(inventory[0].id, "/workspace/project a");
    assert!(inventory[0].roots[0].host_path.is_none());
    for (req, mode) in [
        (
            Request::CreateDirectory {
                name: None,
                runtime_path: "/workspace/project b".into(),
            },
            WorkspaceExchangeMode::CloudManaged,
        ),
        (
            Request::GitClone {
                name: None,
                repo_url: "https://example.org/r".into(),
                target_path: "/workspace/r".into(),
                git_ref: None,
            },
            WorkspaceExchangeMode::GitClone,
        ),
    ] {
        let Outcome::Provisioned(w) = target.provision_workspace(&req, &budget).unwrap() else {
            panic!()
        };
        assert_eq!(w.exchange_mode, mode);
    }
    worker.join().unwrap();
}

#[test]
fn executable_and_history_planning_can_compare_cloudflare_without_reading_credentials() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let reads = Arc::new(AtomicUsize::new(0));
    let scoped = |scope: &str| {
        let reads = Arc::clone(&reads);
        CloudflareSandboxTarget::new("https://example.com".into(), "guest".into())
            .with_bearer_source(scope.into(), move || {
                reads.fetch_add(1, Ordering::Relaxed);
                Ok(Some(TOKEN.into()))
            })
    };
    let target = scoped("sandbox-credential");
    assert_eq!(target, scoped("sandbox-credential"));
    assert_ne!(target, scoped("other-credential"));
    target.validate().unwrap();
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    assert!(target.auth_header().unwrap().is_some());
    assert_eq!(reads.load(Ordering::Relaxed), 1);
    assert!(
        target
            .with_auth_token(None)
            .auth_header()
            .unwrap()
            .is_none()
    );
    assert_eq!(reads.load(Ordering::Relaxed), 1);
}
