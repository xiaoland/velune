use super::*;

#[tokio::test]
async fn pending_hard_cap_waits_before_messages_to_responses_dispatch_and_never_replays() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;
    struct PendingQuota {
        ready: AtomicBool,
        reads: AtomicUsize,
    }
    impl QuotaSource for PendingQuota {
        fn snapshot(&self, _: &str) -> QuotaSnapshot {
            self.reads.fetch_add(1, Ordering::Relaxed);
            if !self.ready.load(Ordering::Acquire) {
                return QuotaSnapshot::Unknown;
            }
            let mut window = quota_window(None);
            window.used_percent = 0.0;
            QuotaSnapshot::Known {
                available: Some(true),
                windows: vec![window],
            }
        }
    }
    let (upstream, address) = Upstream::start().await;
    upstream.reply("a", Reply::json(200, Api::Responses.success()));
    let mut config = gateway_config(Api::Responses, &address);
    config.providers[0].quota_limits = vec![QuotaLimit {
        window_id: "daily".into(),
        max_used_percent: 80,
        daily_percent: None,
        keep_pace: false,
    }];
    let quota = Arc::new(PendingQuota {
        ready: AtomicBool::new(false),
        reads: AtomicUsize::new(0),
    });
    let runner = Arc::new(
        Runner::start(
            config,
            RunnerLaunch {
                quotas: quota.clone(),
                ..RunnerLaunch::new(Arc::new(Keys))
            },
            None,
        )
        .unwrap(),
    );
    let request_runner = runner.clone();
    let request = tokio::spawn(async move {
        reqwest::Client::new()
            .post(format!("{}/messages", request_runner.endpoint()))
            .bearer_auth(request_runner.token())
            .header("anthropic-version", "2023-06-01")
            .json(&json!({"model":"velune/model/a-model","max_tokens":16,
                "messages":[{"role":"user","content":"synthetic input"}]}))
            .send()
            .await
            .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while quota.reads.load(Ordering::Acquire) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        upstream.hits().is_empty(),
        "pending quota must not dispatch upstream"
    );
    assert!(
        !request.is_finished(),
        "cold quota must wait before rejecting"
    );
    quota.ready.store(true, Ordering::Release);
    let response = tokio::time::timeout(Duration::from_secs(2), request)
        .await
        .unwrap()
        .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status.as_u16(), 200, "{body}");
    assert_eq!(upstream.hits(), vec!["/a/v1/responses"]);
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(
        requests.len(),
        1,
        "only predispatch admission may be retried"
    );
    assert_eq!(requests[0]["model"], "a-native");
    assert!(requests[0]["input"].is_array());
}

#[tokio::test]
async fn quota_admission_reports_the_reason_across_all_protocols() {
    let mut checks = Vec::new();
    for protocol in Api::ALL {
        let (upstream, address) = Upstream::start().await;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let cases = [
            (
                QuotaSnapshot::Known {
                    available: Some(false),
                    windows: vec![quota_window(Some(now + 60_000))],
                },
                true,
                429,
                "quota_exhausted",
                Some("60"),
            ),
            (
                QuotaSnapshot::Known {
                    available: Some(false),
                    windows: vec![quota_window(None)],
                },
                true,
                429,
                "quota_exhausted",
                None,
            ),
            (
                QuotaSnapshot::Unknown,
                true,
                503,
                "quota_pending",
                Some("1"),
            ),
            (
                QuotaSnapshot::Stale {
                    available: Some(false),
                    windows: vec![quota_window(Some(now + 60_000))],
                },
                true,
                503,
                "quota_pending",
                Some("1"),
            ),
            (
                QuotaSnapshot::Unsupported,
                true,
                503,
                "quota_window_missing",
                None,
            ),
        ];
        for (snapshot, limited, status, code, retry) in cases {
            let upstream = upstream.clone();
            let address = address.clone();
            checks.push(async move {
                let mut config = gateway_config(protocol, &address);
                if limited {
                    for provider in &mut config.providers {
                        provider.quota_limits = vec![QuotaLimit {
                            window_id: "daily".into(),
                            max_used_percent: 80,
                            daily_percent: None,
                            keep_pace: false,
                        }];
                    }
                }
                let runner = Runner::start(
                    config,
                    RunnerLaunch {
                        quotas: Arc::new(ObservedQuota(snapshot)),
                        ..RunnerLaunch::new(Arc::new(Keys))
                    },
                    None,
                )
                .unwrap();
                let answers = tokio::time::timeout(std::time::Duration::from_secs(15), async {
                    tokio::join!(
                        send(&runner, protocol, "velune/model/route", false),
                        send(&runner, protocol, "velune/model/route", true),
                    )
                })
                .await
                .unwrap_or_else(|_| panic!("{} {code}: admission did not finish", protocol.path()));
                for (stream, answer) in [(false, answers.0), (true, answers.1)] {
                    assert_eq!(
                        answer.status,
                        status,
                        "{} {code}, stream={stream}",
                        protocol.path()
                    );
                    let actual_retry = answer
                        .headers
                        .get("retry-after")
                        .map(|h| h.to_str().unwrap());
                    if retry == Some("60") {
                        assert!((1..=60).contains(&actual_retry.unwrap().parse::<u64>().unwrap()));
                    } else {
                        assert_eq!(actual_retry, retry);
                    }
                    let body: Value = serde_json::from_str(&answer.body).unwrap();
                    assert_eq!(body["error"]["code"], code);
                    assert!(!body["error"]["message"].as_str().unwrap().is_empty());
                }
                assert!(upstream.hits().is_empty());
            });
        }
    }
    futures_util::future::join_all(checks).await;
}

#[tokio::test]
async fn health_and_invalidated_bindings_remain_service_unavailable() {
    for protocol in Api::ALL {
        let (upstream, address) = Upstream::start().await;
        upstream.reply("a", Reply::json(500, json!({"error":"temporary"})));
        let health = SchedulingState::default();
        let runner = Runner::start(
            gateway_config(protocol, &address),
            RunnerLaunch {
                health: health.clone(),
                ..RunnerLaunch::new(Arc::new(Keys))
            },
            None,
        )
        .unwrap();
        assert_eq!(
            send(&runner, protocol, "velune/model/a-model", false)
                .await
                .status,
            500
        );
        let answer = send(&runner, protocol, "velune/model/a-model", false).await;
        assert_eq!(answer.status, 503);
        assert_eq!(
            serde_json::from_str::<Value>(&answer.body).unwrap()["error"]["code"],
            "provider_unavailable"
        );
        assert!(answer.headers.contains_key("retry-after"));
        health.invalidate_provider("gateway", "a");
        let answer = send(&runner, protocol, "velune/model/a-model", false).await;
        assert_eq!(answer.status, 503);
        assert_eq!(
            serde_json::from_str::<Value>(&answer.body).unwrap()["error"]["code"],
            "binding_invalidated"
        );
        assert!(!answer.headers.contains_key("retry-after"));
        assert_eq!(upstream.hits().len(), 1);
    }
}

#[tokio::test]
async fn quota_change_between_ranking_and_acquiring_keeps_the_same_error_contract() {
    struct ChangedQuota(std::sync::atomic::AtomicUsize);
    impl QuotaSource for ChangedQuota {
        fn snapshot(&self, _: &str) -> QuotaSnapshot {
            let mut window = quota_window(None);
            window.used_percent = if self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                10.0
            } else {
                80.0
            };
            QuotaSnapshot::Known {
                available: Some(false),
                windows: vec![window],
            }
        }
    }
    for protocol in Api::ALL {
        let (upstream, address) = Upstream::start().await;
        let mut config = gateway_config(protocol, &address);
        config.providers[0].quota_limits = vec![QuotaLimit {
            window_id: "daily".into(),
            max_used_percent: 80,
            daily_percent: None,
            keep_pace: false,
        }];
        let runner = Runner::start(
            config,
            RunnerLaunch {
                quotas: Arc::new(ChangedQuota(std::sync::atomic::AtomicUsize::new(0))),
                ..RunnerLaunch::new(Arc::new(Keys))
            },
            None,
        )
        .unwrap();
        let answer = send(&runner, protocol, "velune/model/a-model", true).await;
        assert_eq!(answer.status, 429);
        let body: Value = serde_json::from_str(&answer.body).unwrap();
        assert_eq!(body["error"]["code"], "quota_exhausted");
        assert!(!answer.headers.contains_key("retry-after"));
        assert!(upstream.hits().is_empty());
    }
}

#[tokio::test]
async fn automatic_quota_observations_do_not_block_upstream_requests() {
    for protocol in Api::ALL {
        let (upstream, address) = Upstream::start().await;
        let mut weekly = quota_window(None);
        weekly.id = "window:604800".into();
        weekly.window_ms = Some(604_800_000);
        for snapshot in [
            QuotaSnapshot::Known {
                available: Some(false),
                windows: vec![weekly.clone()],
            },
            QuotaSnapshot::Known {
                available: Some(true),
                windows: vec![weekly.clone()],
            },
            QuotaSnapshot::Known {
                available: Some(false),
                windows: vec![],
            },
            QuotaSnapshot::Stale {
                available: Some(false),
                windows: vec![weekly.clone()],
            },
        ] {
            upstream.reply("a", Reply::json(200, protocol.success()));
            let runner = Runner::start(
                gateway_config(protocol, &address),
                RunnerLaunch {
                    quotas: Arc::new(ObservedQuota(snapshot)),
                    ..RunnerLaunch::new(Arc::new(Keys))
                },
                None,
            )
            .unwrap();
            let before = upstream.hits().len();
            for model in ["velune/model/a-model", "velune/model/route"] {
                assert_eq!(send(&runner, protocol, model, false).await.status, 200);
            }
            assert_eq!(upstream.hits().len(), before + 2);
            upstream.reply(
                "a",
                Reply::json(429, json!({"error":{"message":"upstream usage limit"}}))
                    .header("retry-after", "17"),
            );
            let answer = send(&runner, protocol, "velune/model/a-model", false).await;
            assert_eq!(answer.status, 429);
            assert_eq!(answer.headers["retry-after"], "17");
            assert_eq!(
                serde_json::from_str::<Value>(&answer.body).unwrap()["error"]["message"],
                "upstream usage limit"
            );
            assert_eq!(upstream.hits().len(), before + 3);
        }
    }
}

#[tokio::test]
async fn admission_rejections_are_recorded_in_analytics() {
    let protocol = Api::Chat;
    let (_upstream, address) = Upstream::start().await;
    let analytics = Arc::new(Collect::default());
    let runner = Runner::start(
        gateway_config(protocol, &address),
        RunnerLaunch {
            observation: RunnerObservation {
                analytics: Some(analytics.clone()),
                ..Default::default()
            },
            ..RunnerLaunch::new(Arc::new(Keys))
        },
        None,
    )
    .unwrap();
    runner.set_analytics_context(AnalyticsContext {
        runtime_id: Some("runtime".into()),
        correlation_gap: Some("shared_runner_background_work".into()),
        project_id: None,
        ..Default::default()
    });
    let client = reqwest::Client::new();
    let url = format!("{}{}", runner.endpoint(), protocol.path());
    let post = |body: String| {
        client
            .post(&url)
            .bearer_auth(runner.token())
            .header("content-type", "application/json")
            .body(body)
    };
    for body in [
        "{ not json".to_owned(),
        json!({}).to_string(),
        json!({"model": "velune/model/absent"}).to_string(),
    ] {
        let response = post(body).send().await.unwrap();
        assert_eq!(response.status(), 400);
    }
    let response =
        post(json!({"model": "velune/model/route", "stream": "yes", "messages": []}).to_string())
            .send()
            .await
            .unwrap();
    assert_eq!(response.status(), 400);
    let response = client
        .post(&url)
        .header("content-type", "application/json")
        .body("{ not json")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 401);

    let records = analytics.records.lock().unwrap();
    assert_eq!(records.len(), 4);
    assert!(records.iter().all(|record| {
        record.outcome == AnalyticsOutcome::Rejected
            && record.status == Some(400)
            && record.protocol == velune_gateway::Protocol::ChatCompletions
            && record.root_request_id == record.request_id
            && record.attempt_index == 1
            && record.runtime_id.as_deref() == Some("runtime")
            && record.correlation_gap.as_deref() == Some("shared_runner_background_work")
    }));
    assert!(
        records[..3]
            .iter()
            .all(|record| record.provider_id.is_empty() && record.model_record_key.is_empty())
    );
    assert_eq!(records[3].provider_id, "a");
    assert_eq!(records[3].model_record_key, "a-model");
    assert_eq!(records[3].provider_model_id, "a-native");
    let ids: std::collections::BTreeSet<_> =
        records.iter().map(|record| &record.request_id).collect();
    assert_eq!(ids.len(), 4);
}
