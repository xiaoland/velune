#![cfg(unix)]

use reqwest::{Client, Response, StatusCode};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};
use velune_ai::{NativeErrorKind, OperationFuture};
use velune_ai_provider::acp_cli::{Launch, Process};
use velune_gateway::{
    CredentialMaterial, CredentialRecovery, CredentialResolutionError, CredentialResolver,
    CredentialTarget, ExecutionBackend, ExecutionBackends, GatewayConfig, ModelRoute, Protocol,
    ProviderDefinition, ProviderModel, RequestCapabilities, RequestProfile, ResolvedCredential,
    RoutingStrategy, Runner, RunnerLaunch, SessionIdentity,
};

const GATEWAY_ID: &str = "antigravity-fixture";
const PRIMARY: &str = "primary";
const BACKUP: &str = "backup";
const ROUTE: &str = "subscriptions";
const ALTERNATE_ROUTE: &str = "subscription-models";

struct FixtureLaunch {
    account: &'static str,
    scenario: &'static str,
    cwd: PathBuf,
}

impl Launch for FixtureLaunch {
    #[expect(
        clippy::disallowed_methods,
        reason = "test fixture without a GUI host; the console-hiding helper is private to ai-provider"
    )]
    fn prepare(
        &self,
        loopback_mcp: String,
        system: String,
    ) -> OperationFuture<Result<Process, NativeErrorKind>> {
        let cwd = self.cwd.clone();
        let account = self.account;
        let scenario = self.scenario;
        Box::pin(async move {
            fs::File::create(cwd.join("launch")).unwrap();
            if scenario == "text" {
                assert!(
                    loopback_mcp.is_empty(),
                    "text-only requests must not require an MCP tunnel"
                );
            }
            let script = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/antigravity/fake_agy.py");
            let mut command = Command::new("python3");
            command
                .env_clear()
                .current_dir(&cwd)
                .args(["-I", "-B"])
                .arg(script)
                .args([account, scenario, "trace.ndjson"]);
            let mut profile = velune_ai_provider::acp_cli::SessionProfile::antigravity(&system);
            if scenario == "steer" {
                profile.supports_mid_turn_prompts =
                    Some(|caps| caps["_meta"]["fixture/steer"] == true);
            }
            Ok(Process {
                profile,
                command,
                input_prefix: Vec::new(),
                cwd: cwd.to_str().unwrap().into(),
                mcp_endpoint: loopback_mcp,
                guard: None,
            })
        })
    }
}

struct Fixtures(BTreeMap<String, Arc<FixtureLaunch>>);

impl CredentialResolver for Fixtures {
    fn resolve(
        &self,
        reference: String,
        target: CredentialTarget,
    ) -> OperationFuture<Result<ResolvedCredential, CredentialResolutionError>> {
        assert_eq!(target.execution_backend, ExecutionBackend::AcpCli);
        assert_eq!(target.protocol, Protocol::Messages);
        assert!(target.endpoint.is_empty());
        let launch = self.0.get(&reference).cloned();
        Box::pin(async move {
            let launch = launch.ok_or(CredentialResolutionError::Unavailable)?;
            Ok(ResolvedCredential {
                material: CredentialMaterial::AcpCli { launch },
                recovery: CredentialRecovery::None,
                request_capabilities: RequestCapabilities::default(),
            })
        })
    }
}

fn provider(account: &str, model: &str) -> ProviderDefinition {
    ProviderDefinition {
        id: account.into(),
        name: account.into(),
        protocol: Protocol::Messages,
        execution_backend: ExecutionBackend::AcpCli,
        request_profile: RequestProfile::Native,
        endpoint: String::new(),
        credential_ref: Some(format!("fixture-{account}")),
        models: vec![ProviderModel {
            record_key: account.into(),
            provider_model_id: model.into(),
            nickname: String::new(),
            icon: None,
            context_window: None,
            max_output_tokens: None,
            reasoning_levels: None,
            request_parameters: BTreeMap::new(),
        }],
        budget: None,
        quota_limits: Vec::new(),
        codex_client_version: None,
        enabled: true,
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let mut random = [0_u8; 16];
        getrandom::fill(&mut random).unwrap();
        let path = std::env::temp_dir().join(format!(
            "velune-ACP-fixture-{:032x}",
            u128::from_ne_bytes(random)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Gateway {
    runner: Runner,
    backends: ExecutionBackends,
    client: Client,
    session: Option<SessionIdentity>,
    scratch: Scratch,
}

impl Gateway {
    fn start(scenario: &'static str) -> Self {
        Self::start_with_session(scenario, Some("antigravity"), ExecutionBackends::default())
    }

    fn start_with_session(
        scenario: &'static str,
        session_id: Option<&str>,
        backends: ExecutionBackends,
    ) -> Self {
        let scratch = Scratch::new();
        let mut providers = vec![
            provider(PRIMARY, "claude-test-medium"),
            provider(BACKUP, "gemini-4-argon-medium"),
        ];
        let mut alternate_model = providers[0].models[0].clone();
        alternate_model.record_key = "alternate".into();
        alternate_model.provider_model_id = "gemini-test".into();
        providers[0].models.insert(0, alternate_model);
        let fixtures = [PRIMARY, BACKUP]
            .into_iter()
            .map(|account| {
                let cwd = scratch.0.join(account);
                fs::create_dir(&cwd).unwrap();
                (
                    format!("fixture-{account}"),
                    Arc::new(FixtureLaunch {
                        account,
                        scenario: if account == PRIMARY { scenario } else { "text" },
                        cwd,
                    }),
                )
            })
            .collect();
        let config = GatewayConfig {
            id: GATEWAY_ID.into(),
            name: "Antigravity fixture".into(),
            providers,
            routes: [
                (ROUTE, vec![PRIMARY.into(), BACKUP.into()]),
                (
                    ALTERNATE_ROUTE,
                    vec!["alternate".into(), PRIMARY.into(), BACKUP.into()],
                ),
            ]
            .into_iter()
            .map(|(key, members)| ModelRoute {
                record_key: key.into(),
                name: key.into(),
                members,
                strategy: RoutingStrategy::Order,
                sticky: Some(false),
                preference: None,
                standby: vec![],
                quota_limits: Default::default(),
                weights: BTreeMap::new(),
                enabled: true,
            })
            .collect(),
        };
        let session = session_id.map(|id| SessionIdentity {
            namespace: "tests".into(),
            id: id.into(),
        });
        let runner = Runner::start(
            config,
            RunnerLaunch {
                backends: backends.clone(),
                ..RunnerLaunch::new(Arc::new(Fixtures(fixtures)))
            },
            session.clone(),
        )
        .unwrap();
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(90))
            .build()
            .unwrap();
        Self {
            runner,
            backends,
            client,
            session,
            scratch,
        }
    }

    async fn messages(&self, record_key: &str, messages: Value, tools: &[Value]) -> Response {
        self.client
            .post(format!("{}/messages", self.runner.endpoint()))
            .bearer_auth(self.runner.token())
            .header("anthropic-version", "2023-06-01")
            .json(&json!({
                "model": format!("velune/model/{record_key}"),
                "max_tokens": 64,
                "stream": true,
                "messages": messages,
                "tools": tools,
            }))
            .send()
            .await
            .unwrap()
    }

    fn launched(&self, account: &str) -> bool {
        self.scratch.0.join(account).join("launch").exists()
    }

    fn trace(&self, account: &str) -> Vec<Value> {
        let path = self.scratch.0.join(account).join("trace.ndjson");
        match fs::read_to_string(path) {
            Ok(data) => data
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("cannot read fake agy trace: {error}"),
        }
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        if let Some(session) = &self.session {
            self.backends.cancel_session(GATEWAY_ID, session);
        }
    }
}

fn user_turn() -> Value {
    json!([{"role": "user", "content": "fixture prompt"}])
}

async fn events(response: Response) -> Vec<Value> {
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    body.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn assert_delta(events: &[Value], text: &str) {
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "content_block_delta" && event["delta"]["text"] == text),
        "{events:?}"
    );
}

#[tokio::test]
async fn two_subscriptions_negotiate_their_own_advertised_models_and_stream() {
    let gateway = Gateway::start("text");
    let primary = events(gateway.messages(ROUTE, user_turn(), &[]).await).await;
    assert_delta(&primary, "primary 中文😀");
    assert!(primary.iter().any(|event| event["type"] == "message_stop"));
    assert!(gateway.trace(BACKUP).is_empty());
    assert!(gateway.trace(PRIMARY).contains(&json!({
        "method": "session/set_config_option", "configId": "model", "value": "claude-test-medium"
    })));

    let backup = events(gateway.messages(BACKUP, user_turn(), &[]).await).await;
    assert_delta(&backup, "backup 中文😀");
    assert!(backup.iter().any(|event| event["type"] == "message_stop"));
    assert!(gateway.trace(BACKUP).contains(&json!({
        "method": "session/set_model", "modelId": "gemini-4-argon-medium"
    })));
}

#[tokio::test]
async fn authentication_and_disconnect_after_prompt_stop_subscription_failover() {
    for (scenario, expected, submitted) in [
        ("auth", StatusCode::UNAUTHORIZED, false),
        ("prompt_exit", StatusCode::BAD_GATEWAY, true),
    ] {
        let gateway = Gateway::start(scenario);
        let response = gateway.messages(ROUTE, user_turn(), &[]).await;
        assert_eq!(
            response.status(),
            expected,
            "{}",
            response.text().await.unwrap()
        );
        let primary = gateway.trace(PRIMARY);
        assert!(primary.iter().any(|event| event["method"] == "session/new"));
        assert_eq!(
            primary
                .iter()
                .any(|event| event["method"] == "session/prompt"),
            submitted
        );
        assert!(gateway.trace(BACKUP).is_empty());
    }
}

#[tokio::test]
async fn aggregate_route_uses_another_subscription_after_a_startup_disconnect() {
    let gateway = Gateway::start("startup_exit");
    let reply = events(gateway.messages(ROUTE, user_turn(), &[]).await).await;
    assert_delta(&reply, "backup 中文😀");
    assert_eq!(gateway.trace(PRIMARY), [json!({"method": "initialize"})]);
    assert!(
        gateway
            .trace(BACKUP)
            .iter()
            .any(|event| event["method"] == "session/prompt")
    );
}

fn echo_tool() -> [Value; 1] {
    [json!({
        "name": "echo",
        "description": "Echo the test input",
        "input_schema": {
            "type": "object",
            "properties": {"text": {"type": "string"}},
            "required": ["text"]
        }
    })]
}

async fn request_tool_result(gateway: &Gateway, tools: &[Value]) -> Value {
    let first = events(gateway.messages(ROUTE, user_turn(), tools).await).await;
    let block = first
        .iter()
        .find_map(|event| {
            let block = &event["content_block"];
            (event["type"] == "content_block_start" && block["type"] == "tool_use").then_some(block)
        })
        .unwrap_or_else(|| panic!("missing tool use: {first:?}"));
    assert_eq!(block["name"], "echo");
    let input_json: String = first
        .iter()
        .filter_map(|event| event["delta"]["partial_json"].as_str())
        .collect();
    let tool_input: Value = serde_json::from_str(&input_json).unwrap();
    assert_eq!(tool_input, json!({"text": "probe"}));
    assert!(
        first
            .iter()
            .any(|event| event["delta"]["stop_reason"] == "tool_use")
    );
    let tool_id = block["id"].as_str().unwrap();
    json!([
        {"role": "user", "content": "fixture prompt"},
        {"role": "assistant", "content": [
            {"type": "tool_use", "id": tool_id, "name": "echo", "input": tool_input}
        ]},
        {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": tool_id, "content": "fixture-result"}
        ]}
    ])
}

#[tokio::test]
async fn tool_result_resumes_the_same_acp_prompt_through_the_aggregate_route() {
    let gateway = Gateway::start("tool");
    let tools = echo_tool();
    let search = json!({"type": "web_search_20250305", "name": "web_search"});
    let resumed = request_tool_result(&gateway, &[tools[0].clone(), search]).await;
    let final_turn = events(gateway.messages(ALTERNATE_ROUTE, resumed, &tools).await).await;
    assert_delta(&final_turn, "After tools. fixture-result");
    assert!(
        final_turn
            .iter()
            .any(|event| event["delta"]["stop_reason"] == "end_turn")
    );
    assert_eq!(
        gateway
            .trace(PRIMARY)
            .iter()
            .filter(|event| event["method"] == "session/prompt")
            .count(),
        1
    );
    assert!(gateway.trace(BACKUP).is_empty());
}

#[tokio::test]
async fn tool_continuation_and_correction_reach_the_same_prompt_in_both_messages_layouts() {
    for merged in [false, true] {
        let gateway = Gateway::start("steer");
        let tools = echo_tool();
        let mut resumed = request_tool_result(&gateway, &tools).await;
        let prefix = if merged {
            "original first"
        } else {
            "corrected"
        };
        let correction = json!({"type":"text","text":prefix});
        if merged {
            resumed[2]["content"]
                .as_array_mut()
                .unwrap()
                .push(correction);
        } else {
            resumed
                .as_array_mut()
                .unwrap()
                .push(json!({"role":"user","content":[correction]}));
        }
        let final_turn = events(gateway.messages(ALTERNATE_ROUTE, resumed, &tools).await).await;
        assert_delta(&final_turn, &format!("{prefix} fixture-result"));
        assert!(!gateway.launched(BACKUP));
    }
}

#[tokio::test]
async fn cancelled_or_foreign_tool_results_never_restart_a_subscription() {
    let gateway = Gateway::start("tool");
    let tools = echo_tool();
    let mut result = request_tool_result(&gateway, &tools).await;
    // Appending a correction must not detach the result from its owner.
    result
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"user", "content":"new instructions"}));

    let foreign_session =
        Gateway::start_with_session("text", Some("different-session"), gateway.backends.clone());
    let no_session = Gateway::start_with_session("text", None, gateway.backends.clone());
    for foreign in [&foreign_session, &no_session] {
        let response = foreign.messages(ROUTE, result.clone(), &tools).await;
        assert_eq!(
            response.status(),
            StatusCode::CONFLICT,
            "session {:?}: {}",
            foreign.session.as_ref().map(|session| &session.id),
            response.text().await.unwrap()
        );
        assert!(!foreign.launched(PRIMARY));
        assert!(!foreign.launched(BACKUP));
    }

    gateway
        .backends
        .cancel_session(GATEWAY_ID, gateway.session.as_ref().unwrap());
    let response = gateway.messages(ROUTE, result, &tools).await;
    assert_eq!(
        response.status(),
        StatusCode::CONFLICT,
        "{}",
        response.text().await.unwrap()
    );
    assert!(!gateway.launched(BACKUP));
    let methods = gateway.trace(PRIMARY);
    assert_eq!(
        methods
            .iter()
            .filter(|event| event["method"] == "initialize")
            .count(),
        1
    );
    assert_eq!(
        methods
            .iter()
            .filter(|event| event["method"] == "session/prompt")
            .count(),
        1
    );
}

#[tokio::test]
async fn chat_completions_streams_through_the_messages_backend() {
    let gateway = Gateway::start("text");
    let response = gateway
        .client
        .post(format!("{}/chat/completions", gateway.runner.endpoint()))
        .bearer_auth(gateway.runner.token())
        .json(&json!({
            "model": format!("velune/model/{PRIMARY}"),
            "max_tokens": 64,
            "stream": true,
            "messages": user_turn(),
        }))
        .send()
        .await
        .unwrap();

    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let chunks: Vec<Value> = body
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|data| *data != "[DONE]")
        .map(|data| serde_json::from_str(data).unwrap())
        .collect();
    let content: String = chunks
        .iter()
        .filter_map(|chunk| chunk["choices"][0]["delta"]["content"].as_str())
        .collect();
    assert_eq!(content, "primary 中文😀");
    assert!(
        chunks
            .iter()
            .any(|chunk| chunk["choices"][0]["finish_reason"] == "stop")
    );
    assert!(body.lines().any(|line| line == "data: [DONE]"), "{body}");
}

#[tokio::test]
async fn codex_search_only_request_still_streams_a_completed_response_from_the_primary_cli() {
    let gateway = Gateway::start("text");
    let response = gateway
        .client
        .post(format!("{}/responses", gateway.runner.endpoint()))
        .bearer_auth(gateway.runner.token())
        .json(&json!({
            "model":format!("velune/model/{ROUTE}"),"stream":true,
            "input":[{"role":"user","content":"fixture prompt"}],
            "tools":[{"type":"web_search","external_web_access":false}],
            "include":["web_search_call.action.sources"], "tool_choice":"auto"
        }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("response.completed") && body.contains("primary"),
        "{body}"
    );
    assert!(!body.contains("web_search_call"), "{body}");
    assert!(!gateway.launched(BACKUP));
}

#[tokio::test]
async fn upstream_failure_acp_weekly_quota_survives_continuation_conflict() {
    let gateway = Gateway::start("weekly_quota");
    gateway.runner.begin_user_turn().unwrap();
    let tools = echo_tool();
    let history = request_tool_result(&gateway, &tools).await;
    let answer = gateway.messages(ROUTE, history.clone(), &tools).await;
    assert_eq!(answer.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(
        answer
            .text()
            .await
            .unwrap()
            .contains("weekly usage quota has been exhausted")
    );
    let conflict = gateway.messages(ROUTE, history, &tools).await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    let body = conflict.text().await.unwrap();
    assert!(
        body.contains("CLI tool continuation is unavailable")
            || body.contains("tool results have no matching CLI interaction")
            || body.contains("provider is cooling down after an upstream failure"),
        "{body}"
    );
    let cause = gateway.runner.turn_failure().unwrap();
    assert_eq!(cause.status, 429);
    assert!(cause.detail().contains("08:00 UTC"));
    assert_eq!(
        cause.kind,
        velune_conversation::RuntimeFailureKind::QuotaExceeded
    );
    gateway.runner.finish_user_turn();
    gateway.runner.begin_user_turn().unwrap();
    assert!(gateway.runner.turn_failure().is_none());
}

#[tokio::test]
async fn upstream_failure_acp_invalid_input_keeps_explanation() {
    let gateway = Gateway::start("invalid_input");
    let answer = gateway.messages(PRIMARY, user_turn(), &[]).await;
    assert_eq!(answer.status(), StatusCode::BAD_REQUEST);
    assert!(
        answer
            .text()
            .await
            .unwrap()
            .contains("Tool schema requires a name")
    );
}
