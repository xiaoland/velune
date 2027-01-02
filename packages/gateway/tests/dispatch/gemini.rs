use super::*;

fn gemini_gateway(upstream: &str, analytics: Option<Arc<dyn AnalyticsSink>>) -> Runner {
    let mut config = gateway_config(Api::Chat, upstream);
    let primary = &mut config.providers[0];
    primary.protocol = Protocol::Gemini;
    primary.endpoint = format!("{upstream}/a/v1beta");
    primary.models[0].provider_model_id = "gemini-3-pro-preview".into();
    primary.models[0].context_window = Some(1_000_000);
    Runner::start(
        config,
        RunnerLaunch {
            observation: RunnerObservation {
                analytics,
                ..Default::default()
            },
            ..RunnerLaunch::new(Arc::new(Keys))
        },
        None,
    )
    .unwrap()
}

fn gemini_call(runner: &Runner, suffix: &str) -> reqwest::RequestBuilder {
    let gateway = runner.endpoint().strip_suffix("/v1").unwrap();
    reqwest::Client::new().post(format!("{gateway}/v1beta/models/{suffix}"))
}

fn replay_sse(chunks: &str) -> String {
    chunks
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| format!("data: {line}\n\n"))
        .collect()
}

#[tokio::test]
async fn gemini_native_routes_url_alias_and_preserves_signed_history_and_stream() {
    let (upstream, address) = Upstream::start().await;
    upstream.reply("a", Reply::json_bytes(200, GEMINI_TOOL));
    let analytics = Arc::new(Collect::default());
    let runner = gemini_gateway(&address, Some(analytics.clone()));
    let tool_turn = json!({
        "contents": [{"role": "user", "parts": [{"text": "What's the weather in San Francisco?"}]}],
        "tools": [{"functionDeclarations": [{"name":"weather","parameters":{"type":"OBJECT","properties":{"location":{"type":"STRING"}}}}]}],
    });
    let response = gemini_call(&runner, "velune%2Fmodel%2Fa-model:generateContent")
        .header("x-goog-api-key", runner.token())
        .json(&tool_turn)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().await.unwrap(), GEMINI_TOOL);

    let recorded: Value = serde_json::from_str(GEMINI_TOOL).unwrap();
    let resumed = json!({
        "contents": [
            tool_turn["contents"][0],
            recorded["candidates"][0]["content"],
            {"role":"user","parts":[{"functionResponse":{"name":"weather","response":{"temperature":22}}}]},
        ],
        "tools": tool_turn["tools"],
        "cachedContent": "cachedContents/synthetic",
    });
    let stream = replay_sse(GEMINI_TEXT_CHUNKS);
    upstream.reply("a", Reply::stream(&stream));
    let response = gemini_call(
        &runner,
        "velune/model/a-model:streamGenerateContent?alt=sse",
    )
    .bearer_auth(runner.token())
    .header("x-goog-api-key", "must-not-be-forwarded")
    .json(&resumed)
    .send()
    .await
    .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert_eq!(response.text().await.unwrap(), stream);

    for field in [
        "cachedContent",
        "cached_content",
        "continuationToken",
        "continuation_token",
    ] {
        let mut stateful = tool_turn.clone();
        stateful[field] = json!("synthetic-upstream-state");
        for model in ["route", "b-model"] {
            let denied = gemini_call(&runner, &format!("velune/model/{model}:generateContent"))
                .header("x-goog-api-key", runner.token())
                .json(&stateful)
                .send()
                .await
                .unwrap();
            assert_eq!(
                denied.status(),
                400,
                "{field} must stay with one Gemini target"
            );
        }
    }
    let unauthorized = gemini_call(&runner, "velune/model/a-model:generateContent")
        .header("x-api-key", runner.token())
        .json(&tool_turn)
        .send()
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), 401);

    assert_eq!(
        upstream.hits(),
        [
            "/a/v1beta/models/gemini-3-pro-preview:generateContent",
            "/a/v1beta/models/gemini-3-pro-preview:streamGenerateContent?alt=sse",
        ],
    );
    assert_eq!(*upstream.requests.lock().unwrap(), [tool_turn, resumed]);
    for headers in upstream.request_headers.lock().unwrap().iter() {
        assert_eq!(headers["x-goog-api-key"], "synthetic-gemini-key");
        assert!(!headers.contains_key("authorization"));
    }
    let records = analytics.records.lock().unwrap();
    assert_eq!(records[0].protocol, Protocol::Gemini);
    assert_eq!(records[0].outcome, AnalyticsOutcome::Completed);
    assert_eq!(records[0].usage.input, Some(29));
    assert_eq!(records[0].usage.output, Some(1816));
    assert_eq!(records[0].usage.reasoning_output, Some(1801));
    use velune_gateway::analytics::Piece;
    let prompt = records[0].prompt.as_ref().unwrap();
    assert_eq!(prompt.window, Some(1_000_000));
    assert_eq!(prompt.pieces[&Piece::Tool].count, 1);
    assert_eq!(prompt.pieces[&Piece::User].count, 1);
    let resumed = records[1].prompt.as_ref().unwrap();
    assert_eq!(resumed.pieces[&Piece::Call].count, 1);
    assert_eq!(resumed.pieces[&Piece::Result].count, 1);
    let saved = serde_json::to_string(resumed).unwrap();
    assert!(!saved.contains("weather") && !saved.contains("San Francisco"));
}

#[tokio::test]
async fn gemini_upstream_converts_responses_requests_and_replays_recorded_outputs() {
    let (upstream, address) = Upstream::start().await;
    upstream.reply("a", Reply::json_bytes(200, GEMINI_TEXT));
    let runner = gemini_gateway(&address, None);
    let responses_call = |stream| {
        reqwest::Client::new()
            .post(format!("{}/responses", runner.endpoint()))
            .bearer_auth(runner.token())
            .json(&json!({
                "model": "velune/model/a-model",
                "input": [{"role":"user","content":"What's the weather in San Francisco?"}],
                "tools": [{"type":"function","name":"weather","parameters":{"type":"object","properties":{"location":{"type":"string"}}}}],
                "max_output_tokens": 4096,
                "stream": stream,
            }))
    };
    let response = responses_call(false).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let answer = response.json::<Value>().await.unwrap();
    assert_eq!(answer["status"], "completed");
    assert!(answer.to_string().contains("strawberry"));

    upstream.reply("a", Reply::stream(&replay_sse(GEMINI_TOOL_CHUNKS)));
    let response = responses_call(true).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let answer = response.text().await.unwrap();
    assert!(answer.contains("response.completed"), "{answer}");
    assert!(answer.contains("function_call"), "{answer}");
    assert!(answer.contains("San Francisco"), "{answer}");

    upstream.reply("a", Reply::json_bytes(429, GEMINI_QUOTA));
    let response = responses_call(false).send().await.unwrap();
    assert_eq!(response.status(), 429);
    let body: Value = response.json().await.unwrap();
    assert_eq!(
        body["error"]["message"],
        "You exceeded your current quota, please check your plan."
    );
    assert_eq!(body["error"]["code"], 429);

    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for body in requests.iter() {
        assert!(body.get("model").is_none());
        assert!(body.get("stream").is_none());
        assert_eq!(body["contents"][0]["role"], "user");
        assert_eq!(body["generationConfig"]["maxOutputTokens"], 4096);
        assert_eq!(
            body["tools"][0]["functionDeclarations"][0]["name"],
            "weather"
        );
    }
}
