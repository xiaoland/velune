use axum::http::StatusCode;
use serde_json::Value;
use velune_ai::NativeFailure;
use velune_conversation::{
    RuntimeFailureKind, classify_upstream_failure_text, http_status_failure_kind,
    sanitize_upstream_explanation,
};

/// The final, sanitized cause of a gateway request. It is also available to
/// the owning turn when the agent only reports a generic execution failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GatewayFailure {
    pub status: u16,
    pub kind: RuntimeFailureKind,
    pub explanation: Option<String>,
    pub origin: FailureOrigin,
    pub upstream_code: Option<String>,
    pub retry_after: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureOrigin {
    Upstream,
    Gateway,
    Consequence,
}

impl GatewayFailure {
    pub(super) fn from_body(status: u16, body: &[u8], retry_after: Option<&str>) -> Self {
        let body: Value = if body.len() <= 1024 * 1024 {
            serde_json::from_slice(body).unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        let error = body.get("error").unwrap_or(&body);
        let explanation = error
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| error.as_str().filter(|_| body.is_object()))
            .map(sanitize_upstream_explanation)
            .filter(|text| !text.is_empty());
        let code = error.get("code").filter(|value| {
            value.is_i64()
                || value.as_str().is_some_and(|code| {
                    code.len() <= 64 && code.chars().all(|ch| ch.is_ascii_lowercase() || ch == '_')
                })
        });
        let detail_kind = explanation
            .as_deref()
            .map(classify_upstream_failure_text)
            .unwrap_or(RuntimeFailureKind::Other);
        let code_kind = code
            .and_then(Value::as_str)
            .map(classify_upstream_failure_text)
            .unwrap_or(RuntimeFailureKind::Other);
        let kind = if detail_kind != RuntimeFailureKind::Other {
            detail_kind
        } else if code_kind != RuntimeFailureKind::Other {
            code_kind
        } else {
            http_status_failure_kind(u64::from(status)).unwrap_or(RuntimeFailureKind::Other)
        };
        let provider_retry = error["details"].as_array().and_then(|details| {
            details.iter().find_map(|detail| {
                if detail["@type"] != "type.googleapis.com/google.rpc.RetryInfo" {
                    return None;
                }
                let seconds = detail["retryDelay"]
                    .as_str()?
                    .strip_suffix('s')?
                    .parse::<f64>()
                    .ok()?;
                (seconds.is_finite() && (0.0..=86400.0).contains(&seconds))
                    .then(|| seconds.ceil().to_string())
            })
        });
        let retry_after = provider_retry
            .or_else(|| {
                error["resets_in_seconds"]
                    .as_u64()
                    .filter(|seconds| *seconds <= 7 * 86400)
                    .map(|seconds| seconds.to_string())
            })
            .or_else(|| {
                retry_after.and_then(|value| {
                    value
                        .parse::<u64>()
                        .ok()
                        .map(|seconds| seconds.to_string())
                        .or_else(|| {
                            httpdate::parse_http_date(value)
                                .ok()
                                .map(httpdate::fmt_http_date)
                        })
                })
            });
        Self {
            status,
            kind,
            explanation,
            origin: FailureOrigin::Upstream,
            upstream_code: code.map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string())
            }),
            retry_after,
        }
    }

    pub fn detail(&self) -> String {
        let explanation = self.explanation.as_deref().unwrap_or("上游未说明原因");
        let mut detail = format!("{explanation} (HTTP {})", self.status);
        if let Some(code) = &self.upstream_code {
            detail.push_str(&format!(" [{code}]"));
        }
        if let Some(retry) = &self.retry_after {
            if retry.parse::<u64>().is_ok() {
                detail = format!("{detail}，{retry} 秒后可重试");
            } else {
                detail = format!("{detail}，可在 {retry} 后重试");
            }
        }
        detail
    }

    pub(super) fn log(&self) {
        tracing::warn!(event = "gateway_terminal_failure", http_status = self.status, reason = self.explanation.as_deref().unwrap_or("上游未说明原因"), origin = ?self.origin, upstream_code = self.upstream_code.as_deref(), retry_after = self.retry_after.as_deref());
    }
}

#[derive(Default)]
pub(super) struct TurnFailure {
    pub generation: u64,
    pub cause: Option<GatewayFailure>,
}

impl TurnFailure {
    pub(super) fn begin(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cause = None;
    }

    pub(super) fn record(&mut self, generation: u64, cause: GatewayFailure) {
        if generation != 0
            && self.generation == generation
            && (self.cause.is_none()
                || (cause.origin != FailureOrigin::Consequence
                    && (cause.explanation.is_some()
                        || self.cause.as_ref().is_some_and(|previous| {
                            previous.origin == FailureOrigin::Consequence
                        }))))
        {
            self.cause = Some(cause);
        }
    }

    pub(super) fn recover(&mut self, generation: u64) {
        if generation != 0 && self.generation == generation {
            self.cause = None;
        }
    }
}

pub(super) fn record_stream_failure(
    state: &super::ingress::Ingress,
    generation: u64,
    failure: &NativeFailure,
) {
    let status = failure
        .response
        .as_ref()
        .map(|meta| meta.status)
        .filter(|status| !(200..300).contains(status))
        .unwrap_or(StatusCode::BAD_GATEWAY.as_u16());
    let cause = GatewayFailure::from_body(
        status,
        failure
            .body
            .as_ref()
            .map_or(&[], |body| body.get().as_slice()),
        None,
    );
    cause.log();
    state
        .availability
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .failure
        .record(generation, cause);
}
