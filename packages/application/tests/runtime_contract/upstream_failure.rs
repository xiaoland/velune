use super::*;
use velune_application::conversation::RuntimeFailureKind;
use velune_application::{AuthenticationEdit, ProviderDraft};

fn selection() -> Option<ModelSelection> {
    Some(ModelSelection::Managed {
        model_record_key: "upstream-model".into(),
    })
}

fn check_failure(
    runtime: &Runtime,
    status: u16,
    detail: &str,
    expected: &str,
    kind: RuntimeFailureKind,
    cascade: bool,
) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let responses = runtime.name == "codex";
    let body = if detail.is_empty() {
        json!({})
    } else {
        let message = format!("{detail}. Account synthetic@example.invalid");
        if responses {
            json!({"error":{"message":message,"type":if status == 429 {"usage_limit_reached"} else {"invalid_request_error"},"param":"tools.3.name","code":if status == 429 {"usage_limit_reached"} else {"invalid_value"},"resets_at":1790000000,"resets_in_seconds":60}})
        } else {
            json!({"type":"error","error":{"message":message,"type":if status == 429 {"rate_limit_error"} else {"invalid_request_error"}},"request_id":"fixture-request"})
        }
    }.to_string();
    let expected_body = body.clone();
    let headers = [
        ("retry-after-ms", "60000"),
        ("x-should-retry", "true"),
        ("anthropic-ratelimit-requests-remaining", "0"),
        ("x-codex-primary-reset-at", "1790000000"),
        ("request-id", "fixture-request"),
    ];
    let upstream = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.starts_with("POST "), "{line}");
        let mut length = 0;
        loop {
            line.clear();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse::<usize>().unwrap();
            }
        }
        let mut bytes = vec![0; length];
        std::io::Read::read_exact(&mut reader, &mut bytes).unwrap();
        drop(reader);
        write!(stream, "HTTP/1.1 {status} Synthetic\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n", body.len()).unwrap();
        for (name, value) in headers {
            write!(stream, "{name}: {value}\r\n").unwrap();
        }
        write!(stream, "\r\n{body}").unwrap();
    });
    let mut peer = Peer::registered_with(runtime, |config| {
        config["gatewayProbe"] = json!(runtime.name);
        config["gatewayProbeCascade"] = json!(cascade);
    });
    let provider: ProviderDraft = serde_json::from_value(json!({
        "id":"upstream-fixture", "name":"Local synthetic upstream", "protocol":if responses {"responsesV1"} else {"messagesV1"}, "endpoint":endpoint,
        "executionBackend":"http", "requestProfile":"native", "authenticationSource":"apiKey", "quotaSource":"none",
        "models":[{"recordKey":"upstream-model","providerModelId":"upstream-model","nickname":"Fixture","contextWindow":32000,"maxOutputTokens":1024}], "quotaLimits":[]
    })).unwrap();
    peer.execute(Command::SaveProvider {
        gateway_id: "default".into(),
        provider,
        authentication_edit: AuthenticationEdit::SetApiKey {
            value: "fictional-key".into(),
        },
        quota_authentication_edit: None,
    })
    .unwrap();
    peer.create();
    let turn = peer.start_turn("synthetic upstream error");
    upstream.join().unwrap();
    assert_eq!(peer.root.read("gateway-probe-status"), status.to_string());
    assert_eq!(peer.root.read("gateway-probe-body"), expected_body);
    let received: Value = serde_json::from_str(&peer.root.read("gateway-probe-headers")).unwrap();
    for (name, value) in headers {
        assert_eq!(received[name], value, "{name}");
    }
    if cascade {
        assert_eq!(peer.root.read("gateway-probe-conflict"), "409");
    }
    match runtime.name {
        "codex" => peer.native(json!({"method":"turn/completed","params":{"threadId":runtime::THREAD,"turn":{"id":format!("turn-{}",turn["id"]),"status":"failed","error":{"message":"agent failed","codexErrorInfo":"other"}}}})),
        "claude" => peer.signal(Signal::NonSuccess, &turn),
        "pi" => {
            let message = json!({"id":"failure","role":"assistant","content":[],"stopReason":"error","errorMessage":"agent failed"});
            peer.native(json!({"type":"message_start","message":message}));
            peer.native(json!({"type":"message_end","message":message}));
            peer.native(json!({"type":"agent_settled"}));
        }
        _ => unreachable!(),
    }
    let snapshot = peer.snapshot_when("terminal gateway failure", |snapshot| {
        snapshot
            .follow_up
            .failure_notice
            .as_ref()
            .is_some_and(|notice| !notice.active)
    });
    let notice = snapshot.follow_up.failure_notice.unwrap();
    assert_eq!(notice.failure, kind, "{notice:?}");
    let detail = notice.detail.unwrap();
    assert!(detail.contains(expected), "{detail}");
    assert!(!detail.contains("synthetic@example.invalid"), "{detail}");
    assert!(detail.contains(&status.to_string()), "{detail}");
    let problems = peer
        .diagnostics
        .as_ref()
        .unwrap()
        .problems(&peer.root.join("app").to_string_lossy())
        .unwrap();
    let problem = problems
        .iter()
        .find(|problem| problem.id == notice.id)
        .expect("session failure journal entry");
    assert!(problem.detail.contains(expected), "{problem:?}");
    assert!(
        !problem.detail.contains("synthetic@example.invalid"),
        "{problem:?}"
    );
    assert!(problem.detail.contains(&status.to_string()), "{problem:?}");
    peer.done();
}

#[test]
fn codex_managed_upstream_failure_daily_quota() {
    check_failure(
        &Runtime { selection, ..CODEX },
        429,
        "Daily quota exhausted. Resets at 08:00 UTC",
        "08:00 UTC",
        RuntimeFailureKind::QuotaExceeded,
        false,
    );
}
#[test]
fn claude_managed_upstream_failure_invalid_input() {
    check_failure(
        &Runtime {
            selection,
            ..CLAUDE
        },
        400,
        "messages: at least one message is required",
        "messages: at least one message is required",
        RuntimeFailureKind::Other,
        false,
    );
}
#[test]
fn pi_managed_upstream_failure_without_detail() {
    check_failure(
        &Runtime { selection, ..PI },
        502,
        "",
        "上游未说明原因",
        RuntimeFailureKind::Other,
        false,
    );
}

#[test]
fn claude_managed_upstream_failure_weekly_quota_survives_conflict() {
    check_failure(
        &Runtime {
            selection,
            ..CLAUDE
        },
        429,
        "Your weekly usage quota has been exhausted. Resets at 08:00 UTC",
        "weekly usage quota has been exhausted",
        RuntimeFailureKind::QuotaExceeded,
        true,
    );
}

#[test]
fn codex_managed_upstream_failure_invalid_input() {
    check_failure(
        &Runtime { selection, ..CODEX },
        400,
        "Invalid input: tools.3.name is too long",
        "Invalid input: tools.3.name is too long",
        RuntimeFailureKind::Other,
        false,
    );
}
