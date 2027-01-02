use super::*;
use crate::{acp_subscription::list_models, authentication_resolver::ProviderResolver};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use velune_gateway::{Runner, RunnerLaunch, SessionIdentity};
use velune_test_support::TempRoot;

fn draft(binary: &Path) -> ProviderDraft {
    let template = crate::provider_templates()
        .into_iter()
        .find(|v| v.executable_command.as_deref() == Some("devin"))
        .unwrap();
    let ExecutionBackend::DevinCli {
        ssh_destination, ..
    } = template.execution_backend
    else {
        panic!("unexpected CLI")
    };
    ProviderDraft {
        id: "fixture-provider".into(),
        name: template.name,
        protocol: template.protocol,
        execution_backend: ExecutionBackend::DevinCli {
            binary: binary.to_str().unwrap().into(),
            ssh_destination,
        },
        request_profile: template.request_profile,
        authentication_source: template.authentication_source,
        endpoint: template.endpoint,
        quota_source: template.quota_source,
        budget: None,
        quota_limits: vec![],
        codex_client_version: None,
        models: vec![],
        enabled: true,
    }
}

fn save(
    gateways: &mut Vec<GatewayConfig>,
    provider: ProviderDraft,
    authentication: AuthenticationEdit,
) -> Result<(), Error> {
    edit_provider(
        gateways,
        "default",
        ProviderEdit::Save {
            provider,
            authentication,
            quota_authentication: None,
        },
        &|_| unreachable!(),
    )
}

#[test]
fn devin_rejects_api_credentials_and_never_reuses_a_different_execution_target() {
    let mut gateways = vec![];
    let mut provider = draft(Path::new("/opt/bin/devin"));
    assert!(
        save(
            &mut gateways,
            provider.clone(),
            AuthenticationEdit::SetApiKey {
                value: "unexpected".into()
            }
        )
        .is_err()
    );
    assert!(save(&mut gateways, provider.clone(), AuthenticationEdit::Clear).is_err());
    save(&mut gateways, provider.clone(), AuthenticationEdit::Keep).unwrap();
    let reference = gateways[0].providers[0].credential_reference();
    let mut ssh = provider.clone();
    ssh.execution_backend = ExecutionBackend::DevinCli {
        binary: "/opt/bin/devin".into(),
        ssh_destination: Some("developer@guest".into()),
    };
    save(&mut gateways, ssh, AuthenticationEdit::Keep).unwrap();
    assert_ne!(reference, gateways[0].providers[0].credential_reference());
    provider.execution_backend = ExecutionBackend::Http;
    provider.endpoint = "https://example.invalid".into();
    assert!(save(&mut gateways, provider, AuthenticationEdit::Keep).is_err());
    let mut invalid = draft(Path::new("not-an-absolute-path"));
    assert!(save(&mut gateways, invalid.clone(), AuthenticationEdit::Keep).is_err());
    invalid.execution_backend = ExecutionBackend::DevinCli {
        binary: "/opt/bin/devin".into(),
        ssh_destination: Some("-oProxyCommand=anything".into()),
    };
    assert!(save(&mut gateways, invalid, AuthenticationEdit::Keep).is_err());
}

// Isolate XDG state in a child so this test cannot discover the developer's CLI login.
#[test]
fn devin_catalog_and_saved_route_invoke_the_selected_variant() {
    let Some(home) = std::env::var_os("VELUNE_TEST_DEVIN_SUBSCRIPTION") else {
        let root = TempRoot::new("devin-subscription");
        root.executable(
            "devin",
            include_str!("../../tests/fixtures/devin-provider/fake-devin.py"),
        );
        root.write("data/devin/daily-session", "untouched");
        let result = velune_process::command(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("provider_configuration::devin_tests::devin_catalog_and_saved_route_invoke_the_selected_variant")
            .arg("--nocapture")
            .env("VELUNE_TEST_DEVIN_SUBSCRIPTION", root.path())
            .env("HOME", root.path())
            .env("XDG_DATA_HOME", root.join("data"))
            .env("DEVIN_MODEL", "must-not-win")
            .env("DEVIN_REFUSAL_FALLBACK", "unused")
            .env("DEVIN_PERMISSION_MODE", "unwanted")
            .status()
            .unwrap();
        assert!(result.success());
        let launches = fs::read_to_string(root.join("launches")).unwrap();
        assert_eq!(launches.lines().count(), 6);
        assert!(
            launches.lines().all(|path| !Path::new(path).exists()),
            "the CLI history must be private and temporary"
        );
        assert_eq!(
            fs::read_to_string(root.join("data/devin/daily-session")).unwrap(),
            "untouched"
        );
        return;
    };
    let home = PathBuf::from(home);
    let provider = draft(&home.join("devin"));
    let issue = list_models(provider.execution_backend.clone(), &[]).unwrap_err();
    assert!(issue.to_string().contains("devin auth login"), "{issue}");
    fs::write(home.join("data/devin/credentials.toml"), "synthetic").unwrap();
    let models = list_models(provider.execution_backend.clone(), &[]).unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[1].label, "Chosen Variant");
    assert!(models[1].needs_selection && models[1].reasoning_levels.is_none());
    assert!(!models[0].needs_selection);
    assert_eq!(models[0].reasoning_levels.as_ref().unwrap(), &["medium"]);
    let selected =
        list_models(provider.execution_backend.clone(), &[models[1].id.clone()]).unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(
        selected[0].reasoning_levels.as_ref().unwrap(),
        &["medium", "high"]
    );
    assert!(!selected[0].needs_selection);
    let runner = route(home.clone(), provider.clone(), &selected[0]);
    let invalid_runner = route(home.clone(), provider.clone(), &selected[0]);
    let weekly_runner = route(home, provider, &selected[0]);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let client = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap();
            let post = |runner: &Runner, prompt: &str| {
                let payload = json!({
                    "model": "velune/model/via-route",
                    "max_tokens": 24,
                    "tools": [{"type":"web_search_20250305", "name":"web_search"}],
                    "tool_choice":{"type":"auto"},
                    "output_config": {"effort":"high"},
                    "system": "synthetic instructions",
                    "messages": [{"role": "user", "content": prompt}]
                });
                client
                    .post(format!("{}/messages", runner.endpoint()))
                    .bearer_auth(runner.token())
                    .header("anthropic-version", "2023-06-01")
                    .header("content-type", "application/json")
                    .body(payload.to_string())
                    .send()
            };
            let response = post(&runner, "hello").await.unwrap();
            let status = response.status();
            let body = response.text().await.unwrap();
            assert!(status.is_success(), "{status} {body}");
            let body: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(body["content"][0]["text"], "Devin synthetic reply");

            let invalid = post(&invalid_runner, "invalid-input").await.unwrap();
            assert_eq!(invalid.status(), reqwest::StatusCode::BAD_REQUEST);
            assert!(
                invalid
                    .text()
                    .await
                    .unwrap()
                    .contains("invalid tool schema")
            );
            // The observed retryable error and a synthetic weekly exhaustion
            // both preserve their explanations. Submitted turns are never replayed.
            let limited = post(&runner, "quota").await.unwrap();
            assert_eq!(limited.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
            assert!(limited.text().await.unwrap().contains("00:12:34 UTC"));
            let weekly = post(&weekly_runner, "weekly-quota").await.unwrap();
            assert_eq!(weekly.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);
            assert!(
                weekly
                    .text()
                    .await
                    .unwrap()
                    .contains("weekly usage quota has been exhausted")
            );
        });
}

fn route(
    home: PathBuf,
    mut provider: ProviderDraft,
    chosen: &velune_application_api::SubscriptionModel,
) -> Runner {
    provider.models.push(velune_application_api::ProviderModel {
        record_key: "route-member".into(),
        provider_model_id: chosen.id.clone(),
        nickname: chosen.label.clone(),
        icon: None,
        context_window: None,
        max_output_tokens: None,
        reasoning_levels: chosen.reasoning_levels.clone(),
        request_parameters: None,
    });
    let mut gateways = vec![];
    save(&mut gateways, provider, AuthenticationEdit::Keep).unwrap();
    edit_provider(
        &mut gateways,
        "default",
        ProviderEdit::SaveRoute {
            route: ModelRoute {
                record_key: "via-route".into(),
                name: "Subscription route".into(),
                members: vec!["route-member".into()],
                strategy: RoutingStrategy::Order,
                weights: Default::default(),
                sticky: Some(true),
                preference: None,
                standby: vec![],
                quota_limits: Default::default(),
                enabled: true,
            },
        },
        &|_| unreachable!(),
    )
    .unwrap();
    let snapshot = serde_json::to_value(&gateways[0]).unwrap();
    assert_eq!(
        snapshot["providers"][0]["authentication"],
        json!({"material":{"kind":"devinCli"},"generation":1})
    );
    let gateway: GatewayConfig = serde_json::from_value(snapshot).unwrap();
    gateway.validate().unwrap();
    let options = crate::Options {
        home_directory: home.clone(),
        resources_directory: home,
    };
    let resolver = ProviderResolver::capture(&gateway, &options);
    Runner::start(
        gateway.to_gateway_config().unwrap(),
        RunnerLaunch::new(resolver),
        Some(SessionIdentity {
            namespace: "test".into(),
            id: "session".into(),
        }),
    )
    .unwrap()
}

// Run only with an explicitly selected account copy, binary and model. The
// canary is generated after the first request so only tool continuation can
// supply it. Never log account data, tool payloads or free-form replies.
#[test]
#[ignore = "requires an isolated Devin login and a live model request"]
fn live_devin_route_round_trips_a_tool_result() {
    let binary = PathBuf::from(std::env::var_os("VELUNE_LIVE_DEVIN_BINARY").expect("CLI path"));
    let model = std::env::var("VELUNE_LIVE_DEVIN_MODEL").expect("model ID");
    let data = PathBuf::from(std::env::var_os("XDG_DATA_HOME").expect("isolated CLI data"));
    assert!(data.is_absolute() && data.join("devin/credentials.toml").is_file());
    let home = TempRoot::new("live-devin-gateway");
    let provider = draft(&binary);
    let models = list_models(provider.execution_backend.clone(), &[]).unwrap();
    let selected = models
        .iter()
        .find(|m| m.id == model)
        .expect("model must be advertised");
    let runner = route(home.path().to_owned(), provider, selected);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let client = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(110))
                .build()
                .unwrap();
            let send = |messages: Value| {
                let payload = json!({
                    "model": "velune/model/via-route",
                    "max_tokens": 96,
                    "output_config": {"effort":"high"},
                    "system": "Return the exact contents with no extra text. Follow any subsequent formatting instructions.",
                    "tools": [{
                        "name":"read", "description":"Read a file from the project workspace.",
                        "input_schema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}
                    }],
                    "messages": messages
                });
                client
                    .post(format!("{}/messages", runner.endpoint()))
                    .bearer_auth(runner.token())
                    .header("anthropic-version", "2023-06-01")
                    .header("content-type", "application/json")
                    .body(payload.to_string())
                    .send()
            };
            let user = json!({"role":"user","content":"Read /project/marker.txt and return its contents as instructed."});
            let first = send(json!([user])).await.unwrap();
            assert!(first.status().is_success(), "initial request failed with {}", first.status());
            let first: Value = serde_json::from_slice(&first.bytes().await.unwrap()).unwrap();
            let call = first["content"].as_array().unwrap().iter()
                .find(|item| item["type"] == "tool_use" && item["name"] == "read")
                .expect("expected a read through the caller tool bridge");
            assert_eq!(call["input"]["path"], "/project/marker.txt");
            let mut nonce = [0_u8; 5];
            getrandom::fill(&mut nonce).unwrap();
            let token = nonce.iter().map(|b| format!("{b:02x}")).collect::<String>();
            let response = send(json!([
                user,
                {"role":"assistant","content":first["content"]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":call["id"],"content":token}]},
                {"role":"user","content":"Correction: prefix the exact file contents with VELUNE: without spaces or extra text."}
            ])).await.unwrap();
            assert!(response.status().is_success(), "continuation failed with {}", response.status());
            let response: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
            let reply = response["content"].as_array().unwrap().iter()
                .filter_map(|block| block["text"].as_str()).collect::<String>();
            assert!(reply.contains(&format!("VELUNE:{token}")), "missing steered canary (tool result present: {}, correction present: {})",reply.contains(&token),reply.contains("VELUNE:"));
            println!("Verified {} subscription models, route, tool call and continuation", models.len());
        });
}
