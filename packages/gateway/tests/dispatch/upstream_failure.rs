use super::*;

#[tokio::test]
async fn upstream_failure_explanation_survives_protocols_without_private_payloads() {
    for protocol in [Api::Messages, Api::Responses] {
        for status in [429, 400] {
            let (upstream, address) = Upstream::start().await;
            let runner = gateway(protocol, &address);
            runner.begin_user_turn().unwrap();
            let message = if status == 429 {
                "Daily quota exhausted. Resets at 08:00 UTC. Account demo@example.invalid"
            } else {
                "Invalid input: tools.3.name is too long. Account demo@example.invalid"
            };
            let body = match protocol {
                Api::Messages => {
                    json!({"type":"error","error":{"type":if status == 429 {"rate_limit_error"} else {"invalid_request_error"},"message":message},"request_id":"fixture-request"})
                }
                _ => {
                    json!({"error":{"type":if status == 429 {"usage_limit_reached"} else {"invalid_request_error"},"code":if status == 429 {"usage_limit_reached"} else {"invalid_value"},"message":message,"param":"tools.3.name","resets_at":1790000000,"resets_in_seconds":60}})
                }
            };
            let headers = [
                ("retry-after", "60"),
                ("retry-after-ms", "60000"),
                ("x-should-retry", "true"),
                ("anthropic-ratelimit-requests-remaining", "0"),
                ("x-codex-primary-reset-at", "1790000000"),
                ("request-id", "fixture-request"),
            ];
            let mut reply = Reply::json(status, body.clone());
            for (name, value) in headers {
                reply = reply.header(name, value);
            }
            upstream.reply("a", reply);
            let answer = send(&runner, protocol, "velune/model/a-model", false).await;
            assert_eq!(answer.status, status);
            assert_eq!(serde_json::from_str::<Value>(&answer.body).unwrap(), body);
            for (name, value) in headers {
                assert_eq!(answer.headers[name], value, "{name}");
            }
            let detail = runner.turn_failure().unwrap().detail();
            assert!(
                detail.contains(if status == 429 {
                    "08:00 UTC"
                } else {
                    "Invalid input: tools.3.name is too long"
                }),
                "{detail}"
            );
            assert!(!detail.contains("demo@example.invalid"), "{detail}");
        }
    }
}

#[tokio::test]
async fn upstream_failure_without_explanation_retains_status() {
    let (upstream, address) = Upstream::start().await;
    let runner = gateway(Api::Messages, &address);
    runner.begin_user_turn().unwrap();
    upstream.reply("a", Reply::json(502, json!({})));
    let answer = send(&runner, Api::Messages, "velune/model/a-model", false).await;
    assert_eq!(answer.status, 502);
    assert_eq!(answer.body, "{}");
    assert!(
        runner
            .turn_failure()
            .unwrap()
            .detail()
            .contains("上游未说明原因")
    );
}

#[tokio::test]
async fn oversized_upstream_failure_preserves_every_byte() {
    let (upstream, address) = Upstream::start().await;
    let runner = gateway(Api::Responses, &address);
    runner.begin_user_turn().unwrap();
    let body = json!({"error":{"message":"synthetic refusal","payload":"a".repeat(1024*1024)}})
        .to_string();
    upstream.reply("a", Reply::json_bytes(400, &body));
    let answer = send(&runner, Api::Responses, "velune/model/a-model", false).await;
    assert_eq!(answer.status, 400);
    assert_eq!(answer.body.len(), body.len());
    assert!(answer.body == body);
}

#[tokio::test]
async fn upstream_failure_in_success_status_stream_is_retained_and_redacted() {
    let (upstream, address) = Upstream::start().await;
    let runner = gateway(Api::Messages, &address);
    runner.begin_user_turn().unwrap();
    upstream.reply("a", Reply::stream("event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"Weekly quota exhausted. user@example.invalid\",\"request\":\"private-canary\"}}\n\n"));
    let response = reqwest::Client::builder().no_proxy().build().unwrap()
        .post(format!("{}/messages", runner.endpoint())).bearer_auth(runner.token())
        .header("anthropic-version", "2023-06-01")
        .json(&json!({"model":"velune/model/a-model", "messages":[{"role":"user","content":"synthetic"}], "max_tokens":16,"stream":true}))
        .send().await.unwrap();
    // An already-started SSE response closes with an error rather than forwarding the private error event.
    assert!(response.text().await.is_err());
    let cause = runner.turn_failure().unwrap();
    assert!(cause.detail().contains("Weekly quota exhausted"));
    assert!(!cause.detail().contains("user@example.invalid"));
    assert!(!cause.detail().contains("private-canary"));
}

#[tokio::test]
async fn upstream_conflict_is_a_real_failure_even_after_previous_explanation() {
    let (upstream, address) = Upstream::start().await;
    let runner = gateway(Api::Messages, &address);
    runner.begin_user_turn().unwrap();
    upstream.reply("a", Reply::json(400, json!({"type":"error","error":{"type":"invalid_request_error","message":"first validation error"}})));
    assert_eq!(
        send(&runner, Api::Messages, "velune/model/a-model", false)
            .await
            .status,
        400
    );
    upstream.reply("a", Reply::json(409, json!({"type":"error","error":{"type":"invalid_request_error","message":"Upstream did not provide a reason"}})));
    assert_eq!(
        send(&runner, Api::Messages, "velune/model/a-model", false)
            .await
            .status,
        409
    );
    let cause = runner.turn_failure().unwrap();
    assert_eq!(cause.origin, velune_gateway::FailureOrigin::Upstream);
    assert_eq!(
        cause.explanation.as_deref(),
        Some("Upstream did not provide a reason")
    );
    assert_eq!(cause.status, 409);
}
