use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use velune_ai::{NativeErrorKind, OperationFuture};
use velune_ai_provider::acp_cli::{Launch, Process};

#[derive(Default)]
struct Subscription(Arc<AtomicUsize>);

impl Launch for Subscription {
    fn prepare(&self, _: String, _: String) -> OperationFuture<Result<Process, NativeErrorKind>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Err(NativeErrorKind::ProviderFailure) })
    }
}

impl CredentialResolver for Subscription {
    fn resolve(
        &self,
        reference: String,
        target: CredentialTarget,
    ) -> OperationFuture<Result<ResolvedCredential, CredentialResolutionError>> {
        if target.execution_backend != ExecutionBackend::AcpCli {
            return Keys.resolve(reference, target);
        }
        let launch = Arc::new(Subscription(self.0.clone()));
        Box::pin(async move {
            Ok(ResolvedCredential {
                material: CredentialMaterial::AcpCli { launch },
                recovery: CredentialRecovery::None,
                request_capabilities: RequestCapabilities::default(),
            })
        })
    }
}

#[tokio::test]
async fn codex_search_is_optional_per_attempt_and_mandatory_search_never_starts_a_cli() {
    let (upstream, address) = Upstream::start().await;
    upstream.reply("b", Reply::stream(Api::Responses.events()));
    upstream.reply("b", Reply::stream(Api::Responses.events()));
    let mut config = gateway_config(Api::Responses, &address);
    let first = &mut config.providers[0];
    first.protocol = Protocol::Messages;
    first.execution_backend = ExecutionBackend::AcpCli;
    first.endpoint.clear();
    first.credential_ref = Some("fixture-devin".into());
    first.models[0].provider_model_id = "swe-2-high".into();
    first.models[0].max_output_tokens = None;
    let auth = Arc::new(Subscription::default());
    let runner = Runner::start(
        config,
        RunnerLaunch::new(auth.clone()),
        Some(SessionIdentity {
            namespace: "codex".into(),
            id: "search".into(),
        }),
    )
    .unwrap();
    let body = json!({
        "model":"velune/model/a-model", "stream":true,
        "input":[{"role":"user","content":[{"type":"input_text","text":"question"}]}],
        "reasoning":{"effort":"high"},
        "tools":[{"type":"web_search","external_web_access":false},
            {"type":"function","name":"probe","parameters":{"type":"object","properties":{}}},
            {"type":"namespace","name":"message_user","description":"Ask the user","tools":[
                {"type":"function","name":"request_user_input","parameters":{"type":"object","properties":{}}}
            ]}],
        "include":["web_search_call.action.sources","reasoning.encrypted_content"],
        "tool_choice":"auto"
    });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    // A forced search must reach a capable member untouched. For auto, let the
    // CLI try first. The stub fails before sending, so HTTP gets a second try.
    for (model, status, choice, launches) in [
        ("a-model", 422, json!({"type":"web_search"}), 0),
        ("a-model", 422, json!("required"), 0),
        ("route", 200, json!({"type":"web_search"}), 0),
        ("route", 200, json!("auto"), 1),
    ] {
        let mut request = body.clone();
        request["tool_choice"] = choice;
        request["model"] = json!(format!("velune/model/{model}"));
        let reply = client
            .post(format!("{}/responses", runner.endpoint()))
            .timeout(std::time::Duration::from_secs(5))
            .bearer_auth(runner.token())
            .json(&request)
            .send()
            .await
            .unwrap();
        let actual = reply.status();
        let data = reply.text().await.unwrap();
        assert_eq!(actual, status, "{model}: {data}");
        assert_eq!(auth.0.load(Ordering::SeqCst), launches);
        if status == 422 {
            assert!(data.contains("search"), "{data}");
        }
        if status == 200 {
            assert!(data.contains("response.completed"));
        }
    }
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["tool_choice"], json!({"type":"web_search"}));
    assert_eq!(requests[1]["tool_choice"], "auto");
    for request in requests.iter() {
        assert_eq!(request["model"], "b-native");
        for key in ["tools", "reasoning", "input", "include"] {
            assert_eq!(request[key], body[key]);
        }
    }
}
