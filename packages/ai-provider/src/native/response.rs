use super::stream_failure::{Frames, explicit_error, frame_error};
use crate::{
    config::RequestProfile,
    gemini,
    metrics::ModelTerminal,
    responses,
    service_error::{self, ServiceError},
};
use eventsource_stream2::Eventsource;
use futures_util::StreamExt;
use reqwest::Response;
use serde_json::Value;
use velune_ai::{
    NativeCompletion, NativeErrorKind, NativeEvent, NativeFailure, NativeOutput, NativeSink,
    NativeSuccess, Payload, Protocol,
    http::{Header, ResponseBody, ResponseMeta},
};

pub(super) async fn receive(
    protocol: Protocol,
    profile: RequestProfile,
    response: Response,
    stream: bool,
    events: NativeSink,
) -> NativeCompletion {
    let meta = response_meta(&response);
    if !(200..300).contains(&meta.status) {
        let body = read_body(response).await.ok();
        return Err(NativeFailure {
            kind: failure_kind(profile, meta.status, body.as_deref()),
            response: Some(meta),
            body: body.map(Payload::new),
            submitted: true,
        });
    }
    if stream {
        relay(protocol, profile, response, meta, events).await
    } else {
        let body = match read_body(response).await {
            Ok(body) => body,
            Err(error) => {
                return Err(NativeFailure::sent(transport_kind(&error), Some(meta)));
            }
        };
        if let Some(error) = serde_json::from_slice(&body)
            .ok()
            .and_then(|value| explicit_error(&value))
        {
            return Err(NativeFailure {
                kind: NativeErrorKind::ProviderFailure,
                response: Some(meta),
                body: Some(Payload::new(error)),
                submitted: true,
            });
        }
        let completed = match protocol {
            Protocol::Responses => responses::body_terminal(&body)
                .map(|terminal| terminal == responses::Terminal::Completed),
            Protocol::Gemini => {
                let mut observed = gemini::ResponseObservation::default();
                if let Ok(value) = serde_json::from_slice(&body) {
                    observed.observe(&value);
                }
                observed
                    .terminal()
                    .map(|terminal| terminal == ModelTerminal::Completed)
            }
            Protocol::ChatCompletions | Protocol::Messages => Some(false),
        };
        let Some(completed) = completed else {
            return Err(NativeFailure {
                kind: NativeErrorKind::ProviderFailure,
                response: Some(meta),
                body: Some(Payload::new(body)),
                submitted: true,
            });
        };
        Ok(NativeSuccess {
            output: NativeOutput::Json(ResponseBody {
                meta,
                body: Payload::new(body),
            }),
            completed,
        })
    }
}

async fn relay(
    protocol: Protocol,
    profile: RequestProfile,
    response: Response,
    mut meta: ResponseMeta,
    mut events: NativeSink,
) -> NativeCompletion {
    if matches!(protocol, Protocol::Responses | Protocol::Gemini) {
        check_stream_type(protocol, profile, &response, &mut meta)?;
    }
    if events(NativeEvent::Headers(meta.clone())).await.is_err() {
        return Err(NativeFailure::sent(NativeErrorKind::Cancelled, Some(meta)));
    }
    let delivered = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let delivery = delivered.clone();
    let failure = std::sync::Arc::new(std::sync::Mutex::new(None));
    let observed_failure = failure.clone();
    let sse = meta.headers.iter().any(|header| {
        header.name.eq_ignore_ascii_case("content-type")
            && header
                .value
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/event-stream"))
    });
    let chunks = futures_util::stream::unfold(
        (
            Box::pin(response.bytes_stream()),
            events,
            delivery,
            Frames::default(),
            false,
            observed_failure,
        ),
        move |(mut chunks, mut events, delivered, mut frames, mut ended, failure)| async move {
            let bytes = loop {
                if sse && let Some(frame) = frames.next(ended) {
                    if let Some(error) = frame_error(&frame) {
                        *failure.lock().expect("owned stream failure") = Some(error);
                        return None;
                    }
                    break frame;
                }
                if ended {
                    return None;
                }
                match chunks.next().await {
                    Some(Ok(chunk)) if sse => {
                        frames.append(&chunk);
                        if frames.oversized() {
                            *failure.lock().expect("owned stream failure") = Some(Vec::new());
                            return None;
                        }
                    }
                    Some(Ok(chunk)) => break chunk.to_vec(),
                    Some(Err(error)) => {
                        return Some((
                            Err(error),
                            (chunks, events, delivered, frames, true, failure),
                        ));
                    }
                    None => ended = true,
                }
            };
            if !bytes.is_empty()
                && events(NativeEvent::Body(Payload::new(bytes.clone())))
                    .await
                    .is_err()
            {
                delivered.store(false, std::sync::atomic::Ordering::Release);
                return None;
            }
            Some((
                Ok(bytes),
                (chunks, events, delivered, frames, ended, failure),
            ))
        },
    );
    let ended = match protocol {
        Protocol::Responses => responses::stream_terminal(chunks).await,
        Protocol::Gemini => {
            let mut observed = gemini::ResponseObservation::default();
            observe_sse(chunks, |_, value| observed.observe(value))
                .await
                .and_then(|()| {
                    observed
                        .terminal()
                        .map(|terminal| terminal == ModelTerminal::Completed)
                        .ok_or(NativeErrorKind::ProviderFailure)
                })
        }
        Protocol::ChatCompletions | Protocol::Messages => drain(chunks).await,
    };
    if !delivered.load(std::sync::atomic::Ordering::Acquire) {
        return Err(NativeFailure::sent(NativeErrorKind::Cancelled, Some(meta)));
    }
    if let Some(body) = failure.lock().expect("owned stream failure").take() {
        return Err(NativeFailure {
            kind: NativeErrorKind::ProviderFailure,
            response: Some(meta),
            body: Some(Payload::new(body)),
            submitted: true,
        });
    }
    match ended {
        Ok(completed) => Ok(NativeSuccess {
            output: NativeOutput::Stream(meta),
            completed,
        }),
        Err(kind) => Err(NativeFailure::sent(kind, Some(meta))),
    }
}

fn check_stream_type(
    protocol: Protocol,
    profile: RequestProfile,
    response: &reqwest::Response,
    meta: &mut ResponseMeta,
) -> Result<(), NativeFailure> {
    let header = |name| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
    };
    let content_type = header("content-type");
    let media_type = content_type
        .and_then(|value| value.split(';').next())
        .map(str::trim);
    if media_type.is_some_and(|value| value.eq_ignore_ascii_case("text/event-stream")) {
        return Ok(());
    }
    if profile == RequestProfile::CodexResponses && !response.headers().contains_key("content-type")
    {
        meta.headers.push(Header {
            name: "content-type".into(),
            value: "text/event-stream".into(),
        });
        return Ok(());
    }
    tracing::warn!(
        event = if protocol == Protocol::Gemini {
            "gemini_stream_content_type_rejected"
        } else {
            "responses_stream_content_type_rejected"
        },
        upstream_status = meta.status,
        mime = media_type_class(media_type),
        encoding = encoding_class(header("content-encoding")),
    );
    Err(NativeFailure::sent(
        NativeErrorKind::Unsupported,
        Some(meta.clone()),
    ))
}

fn media_type_class(value: Option<&str>) -> &'static str {
    match value {
        None => "absent",
        Some(value) if value.eq_ignore_ascii_case("text/event-stream") => "sse",
        Some(value) if value.eq_ignore_ascii_case("application/json") => "json",
        Some(value) if value.eq_ignore_ascii_case("text/html") => "html",
        Some(value) if value.eq_ignore_ascii_case("text/plain") => "plain",
        Some(_) => "other",
    }
}
fn encoding_class(value: Option<&str>) -> &'static str {
    match value.map(str::trim) {
        None => "absent",
        Some(value) if value.eq_ignore_ascii_case("identity") => "identity",
        Some(value) if value.eq_ignore_ascii_case("gzip") => "gzip",
        Some(value) if value.eq_ignore_ascii_case("br") => "br",
        Some(value) if value.eq_ignore_ascii_case("deflate") => "deflate",
        Some(value) if value.eq_ignore_ascii_case("zstd") => "zstd",
        Some(_) => "other",
    }
}

pub(crate) async fn observe_sse<T: AsRef<[u8]>>(
    chunks: impl futures_util::Stream<Item = reqwest::Result<T>>,
    mut observe: impl FnMut(&str, &Value),
) -> Result<(), NativeErrorKind> {
    let events = chunks.eventsource();
    futures_util::pin_mut!(events);
    while let Some(event) = events.next().await {
        let event = event.map_err(|error| {
            error
                .as_transport()
                .map_or(NativeErrorKind::ProviderFailure, transport_kind)
        })?;
        if event.data.is_empty() || event.data == "[DONE]" {
            continue;
        }
        let value =
            serde_json::from_str(&event.data).map_err(|_| NativeErrorKind::ProviderFailure)?;
        observe(&event.event, &value);
    }
    Ok(())
}

async fn drain<T>(
    chunks: impl futures_util::Stream<Item = reqwest::Result<T>>,
) -> Result<bool, NativeErrorKind> {
    futures_util::pin_mut!(chunks);
    while let Some(chunk) = chunks.next().await {
        chunk.map_err(|error| transport_kind(&error))?;
    }
    Ok(false)
}

pub(super) fn transport_kind(error: &reqwest::Error) -> NativeErrorKind {
    if error.is_timeout() {
        NativeErrorKind::Timeout
    } else {
        NativeErrorKind::Transport
    }
}

fn failure_kind(profile: RequestProfile, status: u16, body: Option<&[u8]>) -> NativeErrorKind {
    match service_error::classify(profile, status, body) {
        Some(ServiceError::Authentication) => NativeErrorKind::Authentication,
        Some(ServiceError::Permission) => NativeErrorKind::Permission,
        Some(ServiceError::QuotaExhausted) => NativeErrorKind::QuotaExhausted,
        Some(ServiceError::RateLimited) => NativeErrorKind::RateLimited,
        Some(ServiceError::Overloaded) => NativeErrorKind::Overloaded,
        None => match status {
            401 => NativeErrorKind::Authentication,
            403 => NativeErrorKind::Permission,
            429 => NativeErrorKind::RateLimited,
            _ => NativeErrorKind::ProviderFailure,
        },
    }
}

async fn read_body(response: Response) -> Result<Vec<u8>, reqwest::Error> {
    let mut body = Vec::new();
    let mut chunks = response.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        body.extend_from_slice(&chunk?);
    }
    Ok(body)
}

fn response_meta(response: &Response) -> ResponseMeta {
    ResponseMeta {
        status: response.status().as_u16(),
        headers: response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                Some(Header {
                    name: name.as_str().to_owned(),
                    value: value.to_str().ok()?.to_owned(),
                })
            })
            .collect(),
    }
}
