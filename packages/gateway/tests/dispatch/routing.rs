use super::*;

#[tokio::test]
async fn availability_changes_apply_to_a_running_gateway_without_restarting_it() {
    let protocol = Api::Chat;
    let (upstream, address) = Upstream::start().await;
    upstream.reply("a", Reply::json(200, json!({"provider": "a"})));
    upstream.reply("b", Reply::json(200, json!({"provider": "b"})));
    let config = gateway_config(protocol, &address);
    let mut launch = RunnerLaunch::new(Arc::new(Keys));
    launch.aliases.insert("a-native".into(), "route".into());
    let runner = Runner::start(config.clone(), launch, None).unwrap();
    let endpoint = runner.endpoint().to_owned();

    let mut disabled_provider = config.clone();
    disabled_provider.providers[0].enabled = false;
    runner.replace_availability(disabled_provider).unwrap();
    let direct = send(&runner, protocol, "velune/model/a-model", false).await;
    assert_eq!(direct.status, 400);
    assert!(direct.body.contains("route is missing"));
    let routed = send(&runner, protocol, "velune/model/route", false).await;
    assert_eq!(routed.status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&routed.body).unwrap()["provider"],
        "b"
    );
    assert!(!upstream.hits().iter().any(|hit| hit.starts_with("/a/")));
    let next_turn_alias = send(&runner, protocol, "a-native", false).await;
    assert_eq!(next_turn_alias.status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&next_turn_alias.body).unwrap()["provider"],
        "b"
    );

    let mut disabled_route = config.clone();
    disabled_route.routes[0].enabled = false;
    runner.replace_availability(disabled_route).unwrap();
    let routed = send(&runner, protocol, "velune/model/route", false).await;
    assert_eq!(routed.status, 400);
    let direct = send(&runner, protocol, "velune/model/b-model", false).await;
    assert_eq!(direct.status, 200);

    runner.replace_availability(config).unwrap();
    let direct = send(&runner, protocol, "velune/model/a-model", false).await;
    assert_eq!(direct.status, 200);
    assert_eq!(runner.endpoint(), endpoint);
}

#[tokio::test]
async fn availability_replacement_waits_for_the_next_user_turn() {
    let protocol = Api::Chat;
    let (upstream, address) = Upstream::start().await;
    upstream.reply("a", Reply::json(200, json!({"provider": "a"})));
    upstream.reply("b", Reply::json(200, json!({"provider": "b"})));
    let config = gateway_config(protocol, &address);
    let mut launch = RunnerLaunch::new(Arc::new(Keys));
    launch.aliases.insert("a-native".into(), "route".into());
    let runner = Runner::start(config.clone(), launch, None).unwrap();

    runner.begin_user_turn().unwrap();
    let mut disabled_provider = config.clone();
    disabled_provider.providers[0].enabled = false;
    runner.replace_availability(disabled_provider).unwrap();
    let in_progress = send(&runner, protocol, "a-native", false).await;
    assert_eq!(in_progress.status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&in_progress.body).unwrap()["provider"],
        "a"
    );
    runner.finish_user_turn();

    runner.begin_user_turn().unwrap();
    let next_turn = send(&runner, protocol, "a-native", false).await;
    assert_eq!(next_turn.status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&next_turn.body).unwrap()["provider"],
        "b"
    );
    runner.finish_user_turn();
}

#[tokio::test]
async fn a_route_with_no_available_members_does_not_send_a_new_turn_upstream() {
    let protocol = Api::Chat;
    let (upstream, address) = Upstream::start().await;
    upstream.reply("a", Reply::json(200, json!({"provider": "a"})));
    upstream.reply("b", Reply::json(200, json!({"provider": "b"})));
    let config = gateway_config(protocol, &address);
    let mut launch = RunnerLaunch::new(Arc::new(Keys));
    launch.aliases.insert("a-native".into(), "route".into());
    let runner = Runner::start(config.clone(), launch, None).unwrap();

    let mut disabled = config;
    disabled.providers[0].enabled = false;
    disabled.providers[1].enabled = false;
    runner.replace_availability(disabled).unwrap();
    runner.begin_user_turn().unwrap();
    let before = upstream.hits().len();
    let answer = send(&runner, protocol, "a-native", false).await;
    assert_eq!(answer.status, 400);
    assert!(answer.body.contains("route is missing"));
    assert_eq!(upstream.hits().len(), before);
    runner.finish_user_turn();
}

#[tokio::test]
async fn unavailable_alias_targets_are_ignored_without_preventing_gateway_startup() {
    let protocol = Api::Chat;
    let (upstream, address) = Upstream::start().await;
    upstream.reply("a", Reply::json(200, json!({"provider": "a"})));
    upstream.reply("b", Reply::json(200, json!({"provider": "b"})));
    let mut config = gateway_config(protocol, &address);
    config.providers[0].enabled = false;
    let mut launch = RunnerLaunch::new(Arc::new(Keys));
    launch.aliases.insert("a-native".into(), "route".into());
    launch
        .aliases
        .insert("subagent-native".into(), "a-model".into());
    let runner = Runner::start(config, launch, None).unwrap();

    let subagent = send(&runner, protocol, "subagent-native", false).await;
    assert_eq!(subagent.status, 400);
    assert!(!upstream.hits().iter().any(|hit| hit.starts_with("/a/")));
    let managed = send(&runner, protocol, "a-native", false).await;
    assert_eq!(managed.status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&managed.body).unwrap()["provider"],
        "b"
    );
}

#[tokio::test]
async fn request_parameters_merge_into_the_upstream_body() {
    let protocol = Api::Chat;
    let (upstream, address) = Upstream::start().await;
    let mut config = gateway_config(protocol, &address);
    config.providers[0]
        .models
        .iter_mut()
        .find(|model| model.record_key == "a-model")
        .unwrap()
        .request_parameters
        .insert("service_tier".into(), "priority".into());
    upstream.reply("a", Reply::json(200, protocol.success()));
    let runner = Runner::start(config, RunnerLaunch::new(Arc::new(Keys)), None).unwrap();
    let answer = send(&runner, protocol, "velune/model/a-model", false).await;
    assert_eq!(answer.status, 200);
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["service_tier"], "priority");
}

#[test]
fn model_parameters_cannot_shadow_route_owned_fields() {
    for key in [
        "model",
        "stream",
        "previous_response_id",
        "conversation",
        "cachedContent",
        "cached_content",
        "continuationToken",
        "continuation_token",
    ] {
        let mut config = gateway_config(Api::Responses, "http://127.0.0.1:1");
        config.providers[0].models[0]
            .request_parameters
            .insert(key.into(), "configured override".into());
        assert_eq!(
            config.validate(),
            Err("model request parameters cannot set routing, streaming, or continuation fields"),
            "{key} must be rejected before any routing begins",
        );
    }
}

#[tokio::test]
async fn delivers_upstream_json_and_streams_unchanged() {
    for protocol in Api::ALL {
        let (upstream, address) = Upstream::start().await;
        let runner = gateway(protocol, &address);
        upstream.reply("a", Reply::json(200, protocol.success()));
        let answer = send(&runner, protocol, "velune/model/a-model", false).await;
        assert_eq!(answer.status, 200);
        assert_eq!(
            serde_json::from_str::<Value>(&answer.body).unwrap(),
            protocol.success()
        );
        upstream.reply("a", Reply::stream(protocol.events()));
        let answer = send(&runner, protocol, "velune/model/a-model", true).await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.headers["content-type"], "text/event-stream");
        assert_eq!(answer.body, protocol.events());
        assert_eq!(
            upstream.hits(),
            vec![format!("/a/v1{}", protocol.path()); 2]
        );
    }
}

#[tokio::test]
async fn sticky_routes_bind_normal_and_tool_terminals_but_skip_truncated_output() {
    for (protocol, reasons) in [
        (Api::Chat, ["length", "stop", "tool_calls"]),
        (Api::Messages, ["max_tokens", "end_turn", "tool_use"]),
    ] {
        for (index, reason) in reasons.into_iter().enumerate() {
            let (outcome, next) = if index == 0 {
                (AnalyticsOutcome::Incomplete, 'b')
            } else {
                (AnalyticsOutcome::Completed, 'a')
            };
            for stream in [false, true] {
                let reply = match (protocol, stream) {
                    (Api::Chat, false) => Reply::json(
                        200,
                        json!({
                            "choices": [{"index": 0, "finish_reason": reason}],
                            "usage": {"completion_tokens": 7},
                        }),
                    ),
                    (Api::Chat, true) => Reply::stream(&format!(
                        "data: {}\n\ndata: [DONE]\n\n",
                        json!({"choices": [{"index": 0, "finish_reason": reason}],
                            "usage": {"completion_tokens": 7}})
                    )),
                    (Api::Messages, false) => Reply::json(
                        200,
                        json!({
                            "type": "message", "stop_reason": reason,
                            "usage": {"output_tokens": 7},
                        }),
                    ),
                    (Api::Messages, true) => Reply::stream(&format!(
                        "event: message_delta\ndata: {}\n\nevent: message_stop\ndata: {{\"type\":\"message_stop\"}}\n\n",
                        json!({"type": "message_delta", "delta": {"stop_reason": reason},
                            "usage": {"output_tokens": 7}})
                    )),
                    (Api::Responses, _) => unreachable!(),
                };
                let (upstream, address) = Upstream::start().await;
                upstream.reply("a", reply.clone());
                upstream.reply("b", reply.clone());
                let analytics = Arc::new(Collect::default());
                let runner = sticky_gateway(protocol, &address, analytics.clone());
                for provider in ['a', next] {
                    let answer = send(&runner, protocol, "velune/model/route", stream).await;
                    assert_eq!(answer.status, 200);
                    assert_eq!(answer.body, reply.body);
                    let hits = upstream.hits();
                    assert_eq!(
                        hits.last().unwrap(),
                        &format!("/{provider}/v1{}", protocol.path())
                    );
                }
                assert_eq!(upstream.hits().len(), 2);
                let records = analytics.records.lock().unwrap();
                assert_eq!(records.len(), 2);
                assert!(records.iter().all(|record| record.outcome == outcome
                    && record.status == Some(200)
                    && record.usage.output == Some(7)));
            }
        }
    }
}

#[tokio::test]
async fn failed_conversion_preserves_native_success_without_replay_or_stickiness() {
    let (upstream, address) = Upstream::start().await;
    upstream.reply(
        "a",
        Reply::json(
            200,
            json!({
                "id": "bad", "status": "completed", "output": "invalid shape",
                "usage": {"input_tokens": 2, "output_tokens": 7},
            }),
        ),
    );
    upstream.reply("b", Reply::json(200, json!({
        "id": "ok", "object": "response", "status": "completed", "model": "fixture",
        "output": [{"id": "msg", "type": "message", "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "text": "answer", "annotations": []}]}],
        "usage": {"input_tokens": 2, "output_tokens": 7},
    })));
    let analytics = Arc::new(Collect::default());
    let runner = sticky_gateway(Api::Responses, &address, analytics.clone());
    let failed = send(&runner, Api::Chat, "velune/model/route", false).await;
    assert_eq!(failed.status, 502);
    assert!(failed.body.contains("invalid_upstream_json"));
    assert_eq!(upstream.hits(), ["/a/v1/responses"]);
    for _ in 0..2 {
        let answer = send(&runner, Api::Chat, "velune/model/route", false).await;
        assert_eq!(answer.status, 200);
        assert!(answer.body.contains("answer"));
    }
    assert_eq!(
        upstream.hits(),
        ["/a/v1/responses", "/b/v1/responses", "/b/v1/responses"]
    );
    let records = analytics.records.lock().unwrap();
    assert_eq!(records.len(), 3);
    assert!(
        records
            .iter()
            .all(|record| record.outcome == AnalyticsOutcome::Completed
                && record.status == Some(200)
                && record.usage.output == Some(7))
    );
}

#[tokio::test]
async fn retryable_failures_move_to_the_next_member() {
    for protocol in Api::ALL {
        for failure in [
            Reply::json(429, json!({"error": {"message": "slow down"}})).header("retry-after", "7"),
            Reply::json(500, json!({"error": {"message": "broken"}})),
            Reply::json(529, json!({"error": {"message": "overloaded"}})),
        ] {
            let (upstream, address) = Upstream::start().await;
            let runner = gateway(protocol, &address);
            let status = failure.status;
            upstream.reply("a", failure);
            upstream.reply("b", Reply::json(200, protocol.success()));
            let answer = send(&runner, protocol, "velune/model/route", false).await;
            assert_eq!(answer.status, 200);
            assert_eq!(
                serde_json::from_str::<Value>(&answer.body).unwrap(),
                protocol.success()
            );
            assert_eq!(
                upstream.hits(),
                ["a", "b"].map(|member| format!("/{member}/v1{}", protocol.path())),
                "route for {} after upstream {status}",
                protocol.path(),
            );
        }
    }
}

#[tokio::test]
async fn forbidden_member_fails_over_and_preserves_the_final_refusal() {
    for protocol in Api::ALL {
        let (upstream, address) = Upstream::start().await;
        let runner = gateway(protocol, &address);
        let first_error = json!({"error": {"message": "first member refused"}});
        let final_error = json!({"error": {"message": "last member refused"}});
        upstream.reply("a", Reply::json(403, first_error.clone()));
        upstream.reply("b", Reply::stream(protocol.events()));

        let answer = send(&runner, protocol, "velune/model/route", true).await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body, protocol.events());

        let direct = send(&runner, protocol, "velune/model/a-model", false).await;
        assert_eq!(direct.status, 403);
        assert_eq!(
            serde_json::from_str::<Value>(&direct.body).unwrap(),
            first_error
        );
        assert!(!direct.headers.contains_key("retry-after"));

        upstream.reply("b", Reply::json(403, final_error.clone()));
        let exhausted = send(&runner, protocol, "velune/model/route", false).await;
        assert_eq!(exhausted.status, 403);
        assert_eq!(
            serde_json::from_str::<Value>(&exhausted.body).unwrap(),
            final_error
        );
        assert!(!exhausted.headers.contains_key("retry-after"));
        assert_eq!(
            upstream.hits(),
            ["a", "b", "a", "a", "b"].map(|id| format!("/{id}/v1{}", protocol.path()))
        );
    }
}

#[tokio::test]
async fn refused_requests_stop_with_the_upstream_answer() {
    for protocol in Api::ALL {
        for status in [400, 401, 404, 422] {
            let (upstream, address) = Upstream::start().await;
            let runner = gateway(protocol, &address);
            let body = json!({"error": {"message": "refused"}});
            upstream.reply("a", Reply::json(status, body.clone()));
            upstream.reply("b", Reply::json(200, protocol.success()));
            let answer = send(&runner, protocol, "velune/model/route", false).await;
            assert_eq!(answer.status, status);
            assert_eq!(serde_json::from_str::<Value>(&answer.body).unwrap(), body);
            assert_eq!(upstream.hits().len(), 1);
        }
    }
}

#[tokio::test]
async fn unreachable_member_moves_to_the_next() {
    for protocol in Api::ALL {
        let (upstream, address) = Upstream::start().await;
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let unreachable = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let mut config = gateway_config(protocol, &address);
        config.providers[0] = provider("a", protocol, &unreachable);
        let runner = Runner::start(config, RunnerLaunch::new(Arc::new(Keys)), None).unwrap();
        upstream.reply("b", Reply::json(200, protocol.success()));
        let answer = send(&runner, protocol, "velune/model/route", false).await;
        assert_eq!(answer.status, 200);
        assert_eq!(upstream.hits().len(), 1);
    }
}

#[tokio::test]
async fn interrupted_success_body_does_not_replay_or_cool_down_the_member() {
    for protocol in [Api::Chat, Api::Responses] {
        let (upstream, address) = Upstream::start().await;
        let runner = gateway(protocol, &address);
        let mut partial = Reply::json_bytes(200, "{");
        partial.interrupted = true;
        upstream.reply("a", partial);
        upstream.reply("b", Reply::json(200, protocol.success()));
        let path = format!("/a/v1{}", protocol.path());

        let answer = send(&runner, protocol, "velune/model/route", false).await;
        assert_eq!(upstream.hits(), [path.as_str()]);
        assert_eq!(answer.status, 502);

        upstream.reply("a", Reply::json(200, protocol.success()));
        let answer = send(&runner, protocol, "velune/model/route", false).await;
        assert_eq!(answer.status, 200);
        assert_eq!(upstream.hits(), [path.as_str(); 2]);
    }
}

#[tokio::test]
async fn exhausted_route_reports_the_last_failure() {
    for protocol in Api::ALL {
        let (upstream, address) = Upstream::start().await;
        let runner = gateway(protocol, &address);
        upstream.reply("a", Reply::json(503, json!({"error": {"message": "a"}})));
        upstream.reply("b", Reply::json(502, json!({"error": {"message": "b"}})));
        let answer = send(&runner, protocol, "velune/model/route", false).await;
        assert_eq!(answer.status, 502);
        assert_eq!(
            serde_json::from_str::<Value>(&answer.body).unwrap(),
            json!({"error": {"message": "b"}})
        );
        assert!(answer.headers.contains_key("retry-after"));
        assert_eq!(upstream.hits().len(), 2);
    }
}

#[tokio::test]
async fn quota_exhaustion_moves_to_the_next_member() {
    let protocol = Api::Responses;
    let (upstream, address) = Upstream::start().await;
    let runner = gateway(protocol, &address);
    upstream.reply(
        "a",
        Reply::json(402, json!({"error": {"code": "insufficient_quota"}})),
    );
    upstream.reply("b", Reply::json(200, protocol.success()));
    let answer = send(&runner, protocol, "velune/model/route", false).await;
    assert_eq!(answer.status, 200);
    assert_eq!(upstream.hits().len(), 2);
}
