use super::*;

fn api_retry(attempt: u32, status: Value, error: &str) -> Value {
    json!({"type":"system","subtype":"api_retry","attempt":attempt,"max_retries":10,
        "retry_delay_ms":4000.5,"error_status":status,"error":error})
}

fn failure_cards(f: &mut Fixture) -> Vec<(RuntimeFailureKind, String, Option<RuntimeRetry>)> {
    f.fence();
    f.fence();
    let snapshot = f.session.snapshot().unwrap();
    let blocks = || snapshot.messages.iter().flat_map(|m| m.blocks.iter());
    assert!(
        !blocks().any(|b| matches!(b, MessageBlock::Notice { text } if text.contains("重试"))),
        "retries must not fall back to plain notices"
    );
    blocks()
        .filter_map(|b| match b {
            MessageBlock::RuntimeFailure {
                failure,
                detail,
                retry,
            } => Some((*failure, detail.clone(), retry.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn claude_api_retries_share_one_failure_card_until_the_model_responds() {
    let mut f = Fixture::new("ordinary");
    f.poll_until(|session| session.has_pending_requests());
    f.emit(api_retry(1, Value::Null, "unknown"));
    f.emit(api_retry(2, Value::Null, "unknown"));
    f.emit(api_retry(3, json!(429), "rate_limit"));
    let cards = failure_cards(&mut f);
    let [
        (
            RuntimeFailureKind::RateLimited,
            detail,
            Some(RuntimeRetry::Waiting {
                attempt: 3,
                maximum: 10,
                ..
            }),
        ),
    ] = cards.as_slice()
    else {
        panic!("{cards:?}");
    };
    assert!(detail.contains("HTTP 429"), "{detail}");

    f.emit(json!({"type":"stream_event","event":{"type":"message_start","message":{
        "id":"msg_recovered","type":"message","role":"assistant","model":"claude-test","content":[]}}}));
    f.emit(
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,
        "delta":{"type":"text_delta","text":"back"}}}),
    );
    let cards = failure_cards(&mut f);
    assert!(
        matches!(cards.as_slice(), [(_, _, Some(RuntimeRetry::Recovered))]),
        "{cards:?}"
    );
}

#[test]
fn claude_unknown_retry_reason_is_explained_without_the_native_placeholder() {
    let mut f = Fixture::new("ordinary");
    f.poll_until(|session| session.has_pending_requests());
    f.emit(api_retry(1, Value::Null, "unknown"));
    let cards = failure_cards(&mut f);
    let [(RuntimeFailureKind::Other, detail, _)] = cards.as_slice() else {
        panic!("{cards:?}");
    };
    assert!(
        !detail.contains("unknown") && detail.contains("没有收到 HTTP 响应"),
        "{detail}"
    );
}

#[test]
fn claude_final_failure_replaces_the_retry_card() {
    let mut f = Fixture::new("ordinary");
    f.poll_until(|session| session.has_pending_requests());
    f.emit(api_retry(10, json!(529), "server_error"));
    f.emit(
        json!({"type":"assistant","uuid":"final-error","isApiErrorMessage":true,
        "error":"server_error","message":{"id":"msg_error","type":"message","role":"assistant",
        "model":"<synthetic>","content":[{"type":"text","text":"API Error: 529 Overloaded"}]}}),
    );
    let cards = failure_cards(&mut f);
    let [(_, detail, None)] = cards.as_slice() else {
        panic!("{cards:?}");
    };
    assert!(detail.contains("529 Overloaded"), "{detail}");
}

#[test]
fn claude_interrupted_retry_stops_waiting() {
    let mut f = Fixture::new("ordinary");
    f.poll_until(|session| session.has_pending_requests());
    f.emit(api_retry(2, Value::Null, "unknown"));
    f.fence();
    f.session.settle(RunState::Idle);
    let cards = failure_cards(&mut f);
    assert!(
        matches!(cards.as_slice(), [(_, _, Some(RuntimeRetry::Cancelled))]),
        "{cards:?}"
    );
}
