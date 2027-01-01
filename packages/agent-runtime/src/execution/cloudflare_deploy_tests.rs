use super::*;
use crate::execution::cloudflare::tests::{read_request, reply};
use std::{net::TcpListener, os::unix::fs::PermissionsExt, thread};
use velune_test_support::TempRoot;

fn script(root: &Path, name: &str, body: &str) -> PathBuf {
    let path = root.join(name);
    fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

fn template(root: &Path) -> PathBuf {
    let path = root.join("template");
    fs::create_dir_all(path.join("src")).unwrap();
    fs::write(path.join("src/index.ts"), "export default {};\n").unwrap();
    fs::write(path.join("package-lock.json"), "{}\n").unwrap();
    fs::write(
        path.join("wrangler.jsonc"),
        r#"{
  // This is a Worker template.
  "name": "original",
  "vars": {"URL": "https://example.test/a/*b*/",},
  "containers": [
    { "class_name": "VeluneSandbox", /* keep the image */ "image": "./Dockerfile", "instance_type": "basic" },
  ],
}"#,
    ).unwrap();
    path
}

#[test]
fn preflight_reports_tool_versions_and_account_without_echoing_credentials() {
    let root = TempRoot::new("cloudflare-wrangler-preflight");
    let template = template(root.path());
    let wrangler = script(
        root.path(),
        "wrangler",
        r#"
case "$*" in
  --version) printf ' ☁️ wrangler 4.119.0\n';;
  whoami)
    printf '%s\n' 'You are logged in with an OAuth Token, associated with the email synthetic@example.test.' \
      '│ Account Name │ Account ID │' '│ Synthetic Account │ 0123456789abcdef0123456789abcdef │'
    printf '%s\n' 'oauth-token-fixture' >&2;;
  *) exit 1;;
esac
"#,
    );
    let docker = script(
        root.path(),
        "docker",
        r#"
test "$#" = 3
test "$1" = info
test "$2" = --format
test "$3" = '{{.ServerVersion}}'
printf '29.0.2\n'
"#,
    );
    let budget = ProbeBudget::new(Duration::from_secs(30));
    let environment = inspect(&template, &wrangler, &docker, &budget);
    assert_eq!(
        environment,
        CloudflareDeployEnvironment {
            wrangler_available: true,
            wrangler_version: Some("4.119.0".into()),
            authenticated: true,
            account_name: Some("Synthetic Account".into()),
            account_id: Some("0123456789abcdef0123456789abcdef".into()),
            docker_available: true,
            docker_version: Some("29.0.2".into()),
            template_available: true,
            detail: None,
        }
    );

    let wrangler = script(
        root.path(),
        "wrangler",
        r#"
if [ "$*" = '--version' ]; then printf '4.119.0\n'; exit 0; fi
printf 'synthetic@example.test oauth-token-fixture\n' >&2
exit 1
"#,
    );
    let budget = ProbeBudget::new(Duration::from_secs(30));
    let environment = inspect(&root.path().join("missing"), &wrangler, &docker, &budget);
    assert!(
        environment.wrangler_available
            && !environment.authenticated
            && !environment.template_available
    );
    let detail = environment.detail.unwrap();
    assert!(detail.contains("登录状态") && detail.contains("模板"));
    assert!(!detail.contains("synthetic@example.test") && !detail.contains("oauth-token-fixture"));
}

#[test]
fn deploy_uploads_secret_in_first_version_from_stdin() {
    let root = TempRoot::new("cloudflare-wrangler-deploy");
    let template = template(root.path());
    for stale in [".wrangler", "node_modules"] {
        fs::create_dir(template.join(stale)).unwrap();
        fs::write(template.join(stale).join("stale"), "obsolete").unwrap();
    }
    for private in [".env.local", ".dev.vars"] {
        fs::write(template.join(private), "fixture-private-source").unwrap();
    }
    let npm = script(
        root.path(),
        "npm",
        r#"
test "$#" = 3
test "$1" = ci && test "$2" = --no-audit && test "$3" = --no-fund
test ! -e node_modules && test ! -e .wrangler && test ! -e .env.local && test ! -e .dev.vars
test -f src/index.ts
mkdir node_modules
"#,
    );
    let wrangler = script(
        root.path(),
        "wrangler",
        r#"
test "$#" = 3
test "$1" = deploy
test "$2" = --secrets-file
test "$3" = /dev/stdin
test -z "${VELUNE_SANDBOX_TOKEN:-}"
test "$WRANGLER_LOG_SANITIZE" = true
test -d node_modules
test ! -e ../worker-secrets.json
umask 077
cat "$3" > "$0.observed-secret"
printf 'Deployment log\n  https://another.account.workers.dev\n  https://new-worker.account.workers.dev\n'
"#,
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let local = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let captured = root.path().join("wrangler.observed-secret");
    let observed = captured.clone();
    let service = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let req = read_request(&stream);
        assert_eq!(req.line, "GET /v1/sandboxes/sandbox_1/status HTTP/1.1\r\n");
        assert_eq!(
            req.authorization.unwrap(),
            format!("Bearer {}", observed_secret(&captured))
        );
        reply(
            &mut stream,
            "200 OK",
            br#"{"state":"stopped","backend":"do_container"}"#,
        );
    });
    let staging_root = root.path().join("staging");
    let request = CloudflareDeployRequest {
        worker_name: "new-worker".into(),
        sandbox_id: "sandbox_1".into(),
        instance_type: "standard-1".into(),
        template_dir: template.clone(),
        staging_root: staging_root.clone(),
        wrangler_binary: Some(wrangler),
        npm_binary: Some(npm),
    };
    let outcome = deploy(
        &request,
        &ProbeBudget::new(Duration::from_secs(30)),
        |endpoint| {
            assert_eq!(endpoint.as_str(), "https://new-worker.account.workers.dev/");
            let staged = staging_root.join("new-worker");
            assert_eq!(
                fs::metadata(&staged).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert!(!staged.join("worker-secrets.json").exists());
            let config: Value =
                serde_json::from_slice(&fs::read(staged.join("project/wrangler.jsonc")).unwrap())
                    .unwrap();
            assert_eq!(config["name"], "new-worker");
            assert_eq!(config["containers"][0]["instance_type"], "standard-1");
            assert_eq!(config["containers"][0]["class_name"], "VeluneSandbox");
            assert_eq!(config["containers"][0]["image"], "./Dockerfile");
            assert_eq!(config["vars"]["URL"], "https://example.test/a/*b*/");
            local
        },
    )
    .unwrap();
    service.join().unwrap();
    assert_eq!(
        outcome.endpoint_url,
        "https://new-worker.account.workers.dev/"
    );
    assert_eq!(outcome.worker_name, "new-worker");
    assert_eq!(outcome.sandbox_id, "sandbox_1");
    assert_eq!(outcome.instance_type, "standard-1");
    assert_eq!(outcome.bearer_token, observed_secret(&observed));
    assert!(!format!("{outcome:?}").contains(&outcome.bearer_token));
    assert!(!staging_root.join("new-worker").exists());
    assert!(
        fs::read_to_string(template.join("wrangler.jsonc"))
            .unwrap()
            .contains("\"original\"")
    );
}

fn observed_secret(path: &Path) -> String {
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let secrets: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let token = secrets["VELUNE_SANDBOX_TOKEN"].as_str().unwrap();
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
    token.into()
}

#[test]
fn deploy_retries_one_registry_manifest_eof_with_the_same_secret() {
    let root = TempRoot::new("cloudflare-wrangler-retry");
    let wrangler = script(
        root.path(),
        "wrangler",
        r#"
test "$*" = 'deploy --secrets-file /dev/stdin'
if test ! -f first-input; then
    cat "$3" > first-input
    printf '%s\n' 'Put "https://registry.cloudflare.com/v2/account/image/manifests/tag": EOF' >&2
    exit 1
fi
test ! -f second-input
cat "$3" > second-input
cmp first-input second-input
printf 'https://new-worker.account.workers.dev\n'
"#,
    );
    let output = deploy_version(
        &wrangler,
        root.path(),
        "synthetic-bearer",
        &ProbeBudget::new(Duration::from_secs(30)),
        &failure_request(root.path()),
    )
    .unwrap();
    assert_eq!(
        deployed_endpoint(&output, "new-worker").unwrap().host_str(),
        Some("new-worker.account.workers.dev")
    );
    assert!(!registry_manifest_eof(
        b"Put \"https://registry.cloudflare.com/v2/account/image/blobs/tag\": EOF"
    ));
    assert!(!registry_manifest_eof(
        b"Put \"https://registry.cloudflare.com/v2/account/image/manifests/tag\": denied"
    ));
}

#[test]
fn invalid_identifiers_endpoints_and_preexisting_staging_fail_closed() {
    for url in [
        "https://new-worker.account.workers.dev.evil.test",
        "https://another.account.workers.dev",
        "https://secret@new-worker.account.workers.dev",
        "https://new-worker.account.workers.dev/?secret=token",
        "http://new-worker.account.workers.dev",
        "https://new-worker.account.workers.dev/preview",
    ] {
        assert_eq!(
            deployed_endpoint(url, "new-worker").unwrap_err().code(),
            "deploy_endpoint"
        );
    }
    let root = TempRoot::new("cloudflare-wrangler-validation");
    let template = template(root.path());
    let staging_root = root.path().join("staging");
    fs::create_dir_all(staging_root.join("new-worker")).unwrap();
    fs::write(staging_root.join("new-worker/sentinel"), "keep").unwrap();
    let mut request = CloudflareDeployRequest {
        worker_name: "../new-worker".into(),
        sandbox_id: "sandbox".into(),
        instance_type: "lite".into(),
        template_dir: template,
        staging_root: staging_root.clone(),
        wrangler_binary: None,
        npm_binary: None,
    };
    let budget = ProbeBudget::new(Duration::from_secs(30));
    assert_eq!(
        deploy_cloudflare_sandbox(&request, &budget)
            .unwrap_err()
            .code(),
        "invalid_input"
    );
    request.worker_name = "new-worker".into();
    request.sandbox_id = "with space".into();
    assert_eq!(
        deploy_cloudflare_sandbox(&request, &budget)
            .unwrap_err()
            .code(),
        "invalid_input"
    );
    request.sandbox_id = "sandbox".into();
    request.instance_type = "large".into();
    assert_eq!(
        deploy_cloudflare_sandbox(&request, &budget)
            .unwrap_err()
            .code(),
        "invalid_input"
    );
    request.instance_type = "lite".into();
    assert_eq!(
        deploy_cloudflare_sandbox(&request, &budget)
            .unwrap_err()
            .code(),
        "staging"
    );
    assert_eq!(
        fs::read_to_string(staging_root.join("new-worker/sentinel")).unwrap(),
        "keep"
    );
}

fn failure_request(root: &Path) -> CloudflareDeployRequest {
    CloudflareDeployRequest {
        worker_name: "new-worker".into(),
        sandbox_id: "sandbox".into(),
        instance_type: "basic".into(),
        template_dir: template(root),
        staging_root: root.join("staging"),
        wrangler_binary: Some(root.join("wrangler")),
        npm_binary: Some(script(root, "npm", "exit 0")),
    }
}

#[test]
fn wrangler_exit_preserves_both_streams_and_redacts_the_generated_bearer() {
    let root = TempRoot::new("cloudflare-wrangler-failure");
    let request = failure_request(root.path());
    script(
        root.path(),
        "wrangler",
        r#"
secret=$(cat "$3")
token=$(printf '%s' "$secret" | tr -cd '0-9a-f')
umask 077
printf '%s' "$secret" > "$0.observed-secret"
# Exceed the capture limit before printing the actionable error.
head -c 270000 /dev/zero | tr '\000' x >&2
printf '\n\033[31mCloudflare API request failed\033[0m\nAuthentication: Bearer %s\n' "$token" >&2
printf '\033]8;;https://example.test\007Container image rejected\033]8;;\033\\\n%s\n' "$secret"
exit 42
"#,
    );
    let error = deploy_cloudflare_sandbox(&request, &ProbeBudget::new(Duration::from_secs(30)))
        .unwrap_err();
    assert_eq!(error.code(), "process_exit");
    let detail = error.to_string();
    let token = observed_secret(&root.path().join("wrangler.observed-secret"));
    for expected in [
        "wrangler deploy",
        "42",
        "new-worker",
        "basic",
        "Cloudflare API request failed",
        "Authentication: Bearer [REDACTED]",
        "Container image rejected",
        r#""VELUNE_SANDBOX_TOKEN":"[REDACTED]""#,
    ] {
        assert!(detail.contains(expected), "missing {expected}");
    }
    assert!(!detail.contains(&token));
    assert!(!detail.contains(['\x1b', '\x07']));
    assert!(detail.len() < DIAGNOSTIC_LIMIT + 256);
}

#[test]
fn npm_exit_preserves_stderr() {
    let root = TempRoot::new("cloudflare-npm-failure");
    let request = failure_request(root.path());
    script(
        root.path(),
        "npm",
        "printf '%s\\n' 'npm error ELOCKVERIFY' >&2; exit 23",
    );
    let error = deploy_cloudflare_sandbox(&request, &ProbeBudget::new(Duration::from_secs(30)))
        .unwrap_err();
    assert_eq!(error.code(), "process_exit");
    let detail = error.to_string();
    assert!(
        detail.contains("npm ci")
            && detail.contains("23")
            && detail.contains("npm error ELOCKVERIFY")
    );
}

#[test]
fn cli_spawn_timeout_and_cancellation_preserve_the_cause() {
    let root = TempRoot::new("cloudflare-cli-unfinished");
    let request = failure_request(root.path());
    let budget = ProbeBudget::new(Duration::from_secs(30));
    let invoke = |program: &Path, budget: &ProbeBudget| {
        run(
            program,
            &["ci"],
            None,
            None,
            budget,
            "npm ci",
            Some((&request, None)),
        )
        .unwrap_err()
    };
    let error = invoke(&root.path().join("missing"), &budget);
    assert_eq!(error.code(), "spawn");
    assert!(error.to_string().contains("No such file or directory"));

    let cli = script(root.path(), "npm", "exit 19");
    let error = invoke(&cli, &ProbeBudget::new(Duration::ZERO));
    assert_eq!(error.code(), "timeout");
    assert!(error.to_string().contains("运行时辅助进程超时"));
    budget.cancel();
    let error = invoke(&cli, &budget);
    assert_eq!(error.code(), "cancelled");
    assert!(error.to_string().contains("取消"));
}
