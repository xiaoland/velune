use super::failure::{FailureOrigin, GatewayFailure};
use crate::{
    observation::Observation,
    scheduling::{AdmissionReason, ScheduleUnavailable},
};
use axum::{
    body::Body,
    http::{HeaderMap, HeaderName, HeaderValue, Response, StatusCode},
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::mpsc;
use velune_ai::{
    Payload, Protocol,
    http::{Header, ResponseBody, ResponseMeta},
};

pub(crate) enum WireEvent {
    Headers(ResponseMeta),
    Body(Vec<u8>),
    Failed,
    Failure(FailureResponse),
}
pub(super) struct DispatchGuard {
    pub(super) task: tokio::task::JoinHandle<()>,
    pub(super) observation: Observation,
}
impl Drop for DispatchGuard {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) fn forward_headers(headers: &HeaderMap) -> Vec<Header> {
    let connection_fields = headers
        .get_all("connection")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| {
            value
                .split(',')
                .map(|value| value.trim().to_ascii_lowercase())
        })
        .collect::<Vec<_>>();
    headers
        .iter()
        .filter_map(|(name, value)| {
            let name = name.as_str();
            if [
                "connection",
                "keep-alive",
                "proxy-authenticate",
                "proxy-authorization",
                "te",
                "trailer",
                "transfer-encoding",
                "upgrade",
                "host",
                "content-length",
                "authorization",
                "x-api-key",
                "x-goog-api-key",
                "cookie",
                "set-cookie",
            ]
            .contains(&name)
                || connection_fields.iter().any(|field| field == name)
            {
                return None;
            }
            Some(Header {
                name: name.to_owned(),
                value: value.to_str().ok()?.to_owned(),
            })
        })
        .collect()
}
pub(super) fn response(meta: ResponseMeta, body: Body) -> Response<Body> {
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::from_u16(meta.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut raw = HeaderMap::new();
    for header in meta.headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::try_from(header.name),
            HeaderValue::try_from(header.value),
        ) {
            raw.append(name, value);
        }
    }
    for header in forward_headers(&raw) {
        if let (Ok(name), Ok(value)) = (
            HeaderName::try_from(header.name),
            HeaderValue::try_from(header.value),
        ) {
            response.headers_mut().append(name, value);
        }
    }
    response
}
pub(crate) struct FailureResponse {
    pub(crate) wire: ResponseBody,
    pub(crate) cause: GatewayFailure,
}

impl FailureResponse {
    pub(crate) fn upstream(wire: ResponseBody) -> Self {
        let cause =
            GatewayFailure::from_body(wire.meta.status, wire.body.get(), retry_header(&wire.meta));
        Self { wire, cause }
    }

    pub(super) fn add_retry_after(&mut self, delay: Duration) {
        if retry_header(&self.wire.meta).is_none() {
            let retry = retry_seconds(delay).to_string();
            if self.cause.retry_after.is_none() {
                self.cause.retry_after = Some(retry.clone());
            }
            self.wire.meta.headers.push(Header {
                name: "retry-after".into(),
                value: retry,
            });
        }
    }

    pub(super) fn into_response(self) -> Response<Body> {
        let mut response = response(self.wire.meta, Body::from(self.wire.body.into_inner()));
        response.extensions_mut().insert(self.cause);
        response
    }
}

fn retry_header(meta: &ResponseMeta) -> Option<&str> {
    meta.headers
        .iter()
        .find(|header| header.name.eq_ignore_ascii_case("retry-after"))
        .map(|header| header.value.as_str())
}

pub(super) fn rejected(
    mut observation: Observation,
    protocol: Protocol,
    status: StatusCode,
    message: &str,
    origin: FailureOrigin,
) -> Response<Body> {
    observation.http_response(status.as_u16());
    observation.finish("rejected");
    tracing::warn!(
        event = "gateway_request_rejected",
        http_status = status.as_u16(),
        reason = message
    );
    generated_failure(protocol, status.as_u16(), Some(message), None, origin).into_response()
}
pub(super) fn scheduling_rejected(
    mut observation: Observation,
    protocol: Protocol,
    unavailable: ScheduleUnavailable,
) -> Response<Body> {
    observation.http_response(unavailable.status());
    observation.finish("rejected");
    tracing::warn!(
        event = "gateway_request_rejected",
        http_status = unavailable.status(),
        reason = unavailable.reason.code()
    );
    scheduling_failure(protocol, unavailable).into_response()
}
pub(super) fn scheduling_failure(
    protocol: Protocol,
    unavailable: ScheduleUnavailable,
) -> FailureResponse {
    let origin = match unavailable.reason {
        AdmissionReason::ProviderUnavailable | AdmissionReason::BindingInvalidated => {
            FailureOrigin::Consequence
        }
        _ => FailureOrigin::Gateway,
    };
    let mut failure = generated_failure(
        protocol,
        unavailable.status(),
        Some(unavailable.message()),
        Some(json!(unavailable.reason.code())),
        origin,
    );
    if let Some(delay) = unavailable.retry_after {
        let retry = retry_seconds(delay).to_string();
        failure.cause.retry_after = Some(retry.clone());
        failure.wire.meta.headers.push(Header {
            name: "retry-after".into(),
            value: retry,
        });
    }
    failure
}
pub(super) fn retry_seconds(delay: Duration) -> u64 {
    delay
        .as_secs()
        .saturating_add(u64::from(delay.subsec_nanos() > 0))
        .max(1)
}
pub(super) fn error_response(
    protocol: Protocol,
    status: StatusCode,
    message: &str,
) -> Response<Body> {
    generated_failure(
        protocol,
        status.as_u16(),
        Some(message),
        None,
        FailureOrigin::Gateway,
    )
    .into_response()
}

fn error_envelope(protocol: Protocol, status: u16, message: &str, code: Option<Value>) -> Value {
    let kind = match status {
        400 | 409 | 422 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        429 => "rate_limit_error",
        529 => "overloaded_error",
        _ => "api_error",
    };
    let mut error = match protocol {
        Protocol::Messages => json!({"type":"error","error":{"type":kind,"message":message}}),
        Protocol::Responses | Protocol::ChatCompletions => {
            json!({"error":{"type":kind,"message":message,"param":null,"code":null}})
        }
        Protocol::Gemini => {
            json!({"error":{"code":status,"message":message,"status":match status { 400 | 422 => "INVALID_ARGUMENT", 401 => "UNAUTHENTICATED", 403 => "PERMISSION_DENIED", 404 => "NOT_FOUND", 409 => "ABORTED", 429 => "RESOURCE_EXHAUSTED", 504 => "DEADLINE_EXCEEDED", _ => "UNAVAILABLE" }}})
        }
    };
    if let Some(code) = code {
        // Gemini uses the numeric HTTP status as its error code.
        if protocol == Protocol::Gemini {
            error["error"]["details"] = json!([{"reason":code}]);
        } else {
            error["error"]["code"] = code;
        }
    }
    error
}

pub(crate) fn generated_failure(
    protocol: Protocol,
    status: u16,
    message: Option<&str>,
    code: Option<Value>,
    origin: FailureOrigin,
) -> FailureResponse {
    let body = error_envelope(
        protocol,
        status,
        message.unwrap_or("Upstream did not provide a reason"),
        code,
    )
    .to_string()
    .into_bytes();
    let mut cause = GatewayFailure::from_body(status, &body, None);
    if message.is_none() {
        cause.explanation = None;
    }
    cause.origin = origin;
    FailureResponse {
        wire: ResponseBody {
            meta: ResponseMeta {
                status,
                headers: vec![Header {
                    name: "content-type".into(),
                    value: "application/json".into(),
                }],
            },
            body: Payload::new(body),
        },
        cause,
    }
}
pub(crate) async fn send_json(sender: &mpsc::Sender<WireEvent>, value: ResponseBody) -> bool {
    sender.send(WireEvent::Headers(value.meta)).await.is_ok()
        && sender
            .send(WireEvent::Body(value.body.into_inner()))
            .await
            .is_ok()
}
pub(super) fn failure_response(
    protocol: Protocol,
    meta: Option<ResponseMeta>,
    body: Option<Payload<Vec<u8>>>,
    status: u16,
    message: Option<&str>,
    origin: FailureOrigin,
) -> FailureResponse {
    match (meta, body) {
        (Some(meta), Some(body)) if !(200..300).contains(&meta.status) => {
            FailureResponse::upstream(ResponseBody { meta, body })
        }
        (meta, body) => {
            let status = meta
                .as_ref()
                .map(|meta| meta.status)
                .filter(|status| !(200..300).contains(status))
                .unwrap_or(status);
            let retry = meta.as_ref().and_then(retry_header);
            let mut cause = GatewayFailure::from_body(
                status,
                body.as_ref().map_or(&[], |body| body.get()),
                retry,
            );
            let code = cause.upstream_code.as_ref().map(|code| {
                code.parse::<i64>()
                    .map_or_else(|_| json!(code), |number| json!(number))
            });
            let mut failure = generated_failure(
                protocol,
                status,
                cause.explanation.as_deref().or(message),
                code,
                origin,
            );
            failure.cause.retry_after = cause.retry_after.clone();
            if body.is_some() {
                cause.origin = FailureOrigin::Upstream;
                failure.cause = cause;
            }
            if let Some(retry) = retry {
                failure.wire.meta.headers.push(Header {
                    name: "retry-after".into(),
                    value: retry.to_owned(),
                });
            }
            failure
        }
    }
}
