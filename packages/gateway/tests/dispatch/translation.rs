use super::*;

#[tokio::test]
async fn analytics_keeps_admission_context_across_failover() {
    use std::{sync::mpsc, time::Duration};
    use tokio::sync::oneshot;

    struct PauseAdmission(Mutex<Option<(oneshot::Sender<()>, mpsc::Receiver<()>)>>);
    impl QuotaSource for PauseAdmission {
        fn snapshot(&self, _: &str) -> QuotaSnapshot {
            if let Some((reached, resume)) = self.0.lock().unwrap().take() {
                reached.send(()).unwrap();
                resume.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            QuotaSnapshot::Unknown
        }
    }

    let (upstream, address) = Upstream::start().await;
    let protocol = Api::Responses;
    upstream.reply(
        "a",
        Reply::json(402, json!({"error": {"code": "insufficient_quota"}})),
    );
    upstream.reply("b", Reply::json(200, protocol.success()));
    let (reached, admitted) = oneshot::channel();
    let (resume, paused) = mpsc::channel();
    let analytics = Arc::new(Collect::default());
    let runner = Arc::new(
        Runner::start(
            gateway_config(protocol, &address),
            RunnerLaunch {
                quotas: Arc::new(PauseAdmission(Mutex::new(Some((reached, paused))))),
                observation: RunnerObservation {
                    analytics: Some(analytics.clone()),
                    ..Default::default()
                },
                ..RunnerLaunch::new(Arc::new(Keys))
            },
            None,
        )
        .unwrap(),
    );
    let context = AnalyticsContext {
        runtime_id: Some("runtime".into()),
        runtime_name: Some("Runtime".into()),
        runtime_kind: Some("claude_code".into()),
        conversation_id: Some("conversation".into()),
        turn_id: Some("turn".into()),
        execution_location: Some("ssh".into()),
        correlation_gap: Some("shared_runner_background_work".into()),
        project_id: Some("project:fixture".into()),
    };
    runner.set_analytics_context(context.clone());
    let caller = runner.clone();
    let request =
        tokio::spawn(async move { send(&caller, protocol, "velune/model/route", false).await });
    tokio::time::timeout(Duration::from_secs(5), admitted)
        .await
        .unwrap()
        .unwrap();
    runner.set_analytics_context(AnalyticsContext::default());
    resume.send(()).unwrap();
    assert_eq!(request.await.unwrap().status, 200);
    assert_eq!(upstream.hits().len(), 2);

    assert_eq!(
        send(&runner, protocol, "velune/model/b-model", false)
            .await
            .status,
        200
    );
    let records = analytics.records.lock().unwrap();
    assert_eq!(records.len(), 3);
    let (first, retry) = (&records[0], &records[1]);
    assert_eq!(first.provider_id, "a");
    assert_eq!(first.attempt_index, 1);
    assert_eq!(first.root_request_id, first.request_id);
    assert_eq!(retry.provider_id, "b");
    assert_eq!(retry.attempt_index, 2);
    assert_eq!(retry.root_request_id, first.request_id);
    assert_eq!(retry.request_id, format!("{}/2", first.request_id));
    for record in [first, retry] {
        assert_eq!(record.runtime_id, context.runtime_id);
        assert_eq!(record.runtime_name, context.runtime_name);
        assert_eq!(record.runtime_kind, context.runtime_kind);
        assert_eq!(record.conversation_id, context.conversation_id);
        assert_eq!(record.project_id, context.project_id);
        assert!(record.payload_bytes.is_some());
        assert_eq!(record.turn_id, context.turn_id);
        assert_eq!(record.execution_location, context.execution_location);
        assert_eq!(record.correlation_gap, context.correlation_gap);
    }
    assert_eq!(records[2].turn_id, None);
    assert_eq!(records[2].correlation_gap, None);
}

#[tokio::test]
async fn translated_attempts_use_the_selected_models_rules_and_limit() {
    for failover in [false, true] {
        let (upstream, address) = Upstream::start().await;
        let mut config = gateway_config(Api::Messages, &address);
        config.providers[0].models[0].provider_model_id = "claude-sonnet-4-5".into();
        config.providers[0].models[0].max_output_tokens = Some(2048);
        config.providers[1].models[0].provider_model_id = "claude-opus-4-7".into();
        config.providers[1].models[0].max_output_tokens = Some(4096);
        if !failover {
            config.routes[0].strategy = RoutingStrategy::Rotate;
        }
        let runner = Runner::start(config, RunnerLaunch::new(Arc::new(Keys)), None).unwrap();
        let success = json!({"id":"msg", "type":"message", "role":"assistant",
            "model":"fixture", "content":[{"type":"text", "text":"answer"}],
            "stop_reason":"end_turn", "usage":{"input_tokens":10,"output_tokens":2}});
        upstream.reply(
            "a",
            if failover {
                Reply::json(500, json!({"error":{"message":"retry"}}))
            } else {
                Reply::json(200, success.clone())
            },
        );
        upstream.reply("b", Reply::json(200, success));
        for _ in 0..if failover { 1 } else { 2 } {
            let response = reqwest::Client::new()
                .post(format!("{}/chat/completions", runner.endpoint()))
                .timeout(std::time::Duration::from_secs(5))
                .bearer_auth(runner.token())
                .json(
                    &json!({"model":"velune/model/route", "reasoning_effort":"high",
                    "messages":[{"role":"user","content":"fixture"}]}),
                )
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let body: Value = response.json().await.unwrap();
            assert_eq!(body["choices"][0]["message"]["content"], "answer");
        }
        let requests = upstream.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0]["model"], "claude-sonnet-4-5");
        assert_eq!(requests[0]["max_tokens"], 2048);
        assert_eq!(requests[0]["thinking"]["type"], "enabled");
        assert_eq!(requests[1]["model"], "claude-opus-4-7");
        assert_eq!(requests[1]["max_tokens"], 4096);
        assert_eq!(requests[1]["thinking"]["type"], "adaptive");
        assert_eq!(requests[1]["output_config"]["effort"], "high");
    }
}

#[tokio::test]
async fn mixed_protocol_routes_translate_each_selected_candidate() {
    for ingress in Api::ALL {
        for (index, first) in Api::ALL.into_iter().enumerate() {
            let second = Api::ALL[(index + 1) % Api::ALL.len()];
            for status in [200, 403, 429] {
                let failover = status != 200;
                let (upstream, address) = Upstream::start().await;
                let mut config = gateway_config(first, &address);
                config.providers[1] = provider("b", second, &address);
                for provider in &mut config.providers {
                    provider.models[0].max_output_tokens = Some(128);
                }
                if !failover {
                    config.routes[0].strategy = RoutingStrategy::Rotate;
                }
                let success = |protocol| match protocol {
                    Api::Chat => json!({"id":"chat", "object":"chat.completion", "model":"fixture",
                        "choices":[{"index":0,"message":{"role":"assistant","content":"answer"},"finish_reason":"stop"}]}),
                    Api::Responses => {
                        json!({"id":"resp", "object":"response", "model":"fixture", "status":"completed",
                        "output":[{"id":"msg","type":"message","role":"assistant","status":"completed",
                            "content":[{"type":"output_text","text":"answer","annotations":[]}]}]})
                    }
                    Api::Messages => {
                        json!({"id":"msg", "type":"message", "role":"assistant", "model":"fixture",
                        "content":[{"type":"text","text":"answer"}],"stop_reason":"end_turn"})
                    }
                };
                upstream.reply(
                    "a",
                    if failover {
                        Reply::json(status, json!({"error":{"message":"retry"}}))
                    } else {
                        Reply::json(200, success(first))
                    },
                );
                upstream.reply("b", Reply::json(200, success(second)));
                let runner =
                    Runner::start(config, RunnerLaunch::new(Arc::new(Keys)), None).unwrap();
                let mut body = match ingress {
                    Api::Responses => {
                        json!({"input":[{"role":"user","content":"question"}], "max_output_tokens":64})
                    }
                    _ => {
                        json!({"messages":[{"role":"user","content":"question"}], "max_tokens":64})
                    }
                };
                body["model"] = json!("velune/model/route");
                for _ in 0..if failover { 1 } else { 2 } {
                    let response = reqwest::Client::new()
                        .post(format!("{}{}", runner.endpoint(), ingress.path()))
                        .timeout(std::time::Duration::from_secs(5))
                        .bearer_auth(runner.token())
                        .header("anthropic-version", "2023-06-01")
                        .json(&body)
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(response.status(), 200);
                    let response: Value = response.json().await.unwrap();
                    let text = match ingress {
                        Api::Chat => &response["choices"][0]["message"]["content"],
                        Api::Responses => &response["output"][0]["content"][0]["text"],
                        Api::Messages => &response["content"][0]["text"],
                    };
                    assert_eq!(text, "answer");
                }
                assert_eq!(
                    upstream.hits(),
                    vec![
                        format!("/a/v1{}", first.path()),
                        format!("/b/v1{}", second.path()),
                    ]
                );
                let requests = upstream.requests.lock().unwrap();
                for (i, protocol) in [first, second].into_iter().enumerate() {
                    assert_eq!(
                        requests[i]["model"],
                        if i == 0 { "a-native" } else { "b-native" }
                    );
                    let field = match protocol {
                        Api::Responses => "input",
                        _ => "messages",
                    };
                    assert!(
                        requests[i][field]
                            .as_array()
                            .is_some_and(|items| !items.is_empty())
                    );
                    assert!(requests[i].to_string().contains("question"));
                }
            }
        }
    }
}

#[tokio::test]
async fn messages_metadata_is_preserved_for_standard_responses_api() {
    let (upstream, address) = Upstream::start().await;
    let config = gateway_config(Api::Responses, &address);
    let runner = Runner::start(config, RunnerLaunch::new(Arc::new(Keys)), None).unwrap();
    upstream.reply("a", Reply::stream(Api::Responses.events()));
    let response = reqwest::Client::new()
        .post(format!("{}/messages", runner.endpoint()))
        .bearer_auth(runner.token())
        .json(
            &json!({"model":"velune/model/a-model", "stream":true, "max_tokens":32,
            "metadata":{"user_id":"synthetic-user"},
            "messages":[{"role":"user","content":"synthetic"}]}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["metadata"]["user_id"], "synthetic-user");
}

#[tokio::test]
async fn skipped_cooldown_candidate_does_not_inflate_attempt_index() {
    let (upstream, address) = Upstream::start().await;
    let protocol = Api::Responses;
    upstream.reply("b", Reply::json(200, protocol.success()));
    let analytics = Arc::new(Collect::default());
    let scheduling = SchedulingState::default();
    let config = gateway_config(protocol, &address);
    let runner = Runner::start(
        config,
        RunnerLaunch {
            health: scheduling.clone(),
            observation: RunnerObservation {
                analytics: Some(analytics.clone()),
                ..Default::default()
            },
            ..RunnerLaunch::new(Arc::new(Keys))
        },
        None,
    )
    .unwrap();
    upstream.reply("a", Reply::json(503, json!({"error": {"message": "down"}})));
    assert_eq!(
        send(&runner, protocol, "velune/model/route", false)
            .await
            .status,
        200
    );
    assert_eq!(
        send(&runner, protocol, "velune/model/route", false)
            .await
            .status,
        200
    );
    let records = analytics.records.lock().unwrap();
    let last = records.last().unwrap();
    assert_eq!(last.provider_id, "b");
    assert_eq!(last.attempt_index, 1);
    assert_eq!(last.root_request_id, last.request_id);
    assert!(!last.request_id.ends_with("/2"));
}

#[tokio::test]
async fn recorded_ark_tool_loop_preserves_the_call_and_complete_result_across_rounds() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../fixtures/relaykit/ark-glm-5.3-flash-pi-tool-loop.json"
    ))
    .unwrap();
    let records = fixture["records"].as_array().unwrap();
    assert_eq!(records.len(), 2);
    let (upstream, address) = Upstream::start().await;
    let mut config = gateway_config(Api::Chat, &address);
    config.providers[0].models[0].provider_model_id = "glm-5.3-flash".into();
    let runner = Runner::start(config, RunnerLaunch::new(Arc::new(Keys)), None).unwrap();
    let recorded_tool = &records[0]["request"]["tools"][0]["function"];
    let first = records[0]["request"]["messages"][0].clone();
    let mut request = json!({
        "model": "velune/model/a-model", "max_tokens": 2048, "stream": true,
        "messages": [first],
        "tools": [{"name": "read", "description": recorded_tool["description"],
            "input_schema": recorded_tool["parameters"]}]
    });
    let call = |body: &Value| {
        reqwest::Client::new()
            .post(format!("{}/messages", runner.endpoint()))
            .timeout(std::time::Duration::from_secs(5))
            .bearer_auth(runner.token())
            .header("anthropic-version", "2023-06-01")
            .json(body)
    };
    let events = |body: &str| -> Vec<Value> {
        body.lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    upstream.reply("a", Reply::stream(records[0]["response"].as_str().unwrap()));
    let response = call(&request).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let first_events = events(&response.text().await.unwrap());
    let tools: Vec<_> = first_events
        .iter()
        .filter(|event| {
            event["type"] == "content_block_start" && event["content_block"]["type"] == "tool_use"
        })
        .collect();
    assert_eq!(tools.len(), 1, "exactly one read call");
    let tool = &tools[0]["content_block"];
    let call_id = "call_236f0e044ca94d77b99c7cf4";
    assert_eq!(tool["id"], call_id);
    assert_eq!(tool["name"], "read");
    let arguments: String = first_events
        .iter()
        .filter(|event| {
            event["type"] == "content_block_delta"
                && event["index"] == tools[0]["index"]
                && event["delta"]["type"] == "input_json_delta"
        })
        .map(|event| event["delta"]["partial_json"].as_str().unwrap())
        .collect();
    let arguments: Value = serde_json::from_str(&arguments).unwrap();
    assert_eq!(arguments, json!({"path": "fixture.py"}));
    assert_eq!(
        first_events
            .iter()
            .filter(|event| event["type"] == "message_stop")
            .count(),
        1
    );
    let stops: Vec<_> = first_events
        .iter()
        .filter_map(|event| event["delta"]["stop_reason"].as_str())
        .collect();
    assert_eq!(stops, ["tool_use"]);

    let result = "def multiply():\n    return 17 * 23\n\n# RELAYKIT_SYNTHETIC_CODE\n";
    request["messages"].as_array_mut().unwrap().extend([
        json!({"role":"assistant","content":[{"type":"tool_use","id":tool["id"],"name":tool["name"],"input":arguments}]}),
        json!({"role":"user","content":[{"type":"tool_result","tool_use_id":tool["id"],"content":result}]}),
    ]);
    upstream.reply("a", Reply::stream(records[1]["response"].as_str().unwrap()));
    let response = call(&request).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let final_events = events(&response.text().await.unwrap());
    let text: String = final_events
        .iter()
        .filter(|event| event["delta"]["type"] == "text_delta")
        .map(|event| event["delta"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(text, "RESULT=391");
    assert_eq!(
        final_events
            .iter()
            .filter(|event| event["type"] == "message_stop")
            .count(),
        1
    );
    let stops: Vec<_> = final_events
        .iter()
        .filter_map(|event| event["delta"]["stop_reason"].as_str())
        .collect();
    assert_eq!(stops, ["end_turn"]);
    assert_eq!(
        upstream.hits(),
        ["/a/v1/chat/completions", "/a/v1/chat/completions"]
    );
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for body in requests.iter() {
        assert_eq!(body["model"], "glm-5.3-flash");
        assert_eq!(body["tools"][0]["function"]["name"], "read");
        assert_eq!(
            body["tools"][0]["function"]["parameters"],
            recorded_tool["parameters"]
        );
    }
    let messages = requests[1]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(
        messages[1]["tool_calls"],
        records[1]["request"]["messages"][1]["tool_calls"]
    );
    assert_eq!(messages[2]["role"], "tool");
    assert_eq!(messages[2]["tool_call_id"], call_id);
    assert_eq!(messages[2]["content"], result);
}
