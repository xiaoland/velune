use crate::runtime::{FailureOrigin, FailureResponse, WireEvent, generated_failure, send_json};
use eventsource_stream2::Eventsource;
use futures_util::{StreamExt, stream};
use serde_json::json;
use tokio::sync::mpsc;
use velune_ai::{
    Payload, Protocol,
    http::{Header, ResponseBody, ResponseMeta},
};
use velune_ai_provider::translation::PreparedTranslation;

pub(super) fn upstream_headers(mut headers: Vec<Header>, target: Protocol) -> Vec<Header> {
    headers.retain(|header| {
        let name = header.name.to_ascii_lowercase();
        !matches!(
            name.as_str(),
            "content-type" | "accept" | "content-encoding"
        ) && (target == Protocol::Messages || !name.starts_with("anthropic-"))
            && (matches!(target, Protocol::ChatCompletions | Protocol::Responses)
                || !name.starts_with("openai-"))
            && (target == Protocol::Gemini || !name.starts_with("x-goog-"))
    });
    if target == Protocol::Messages
        && !headers
            .iter()
            .any(|header| header.name.eq_ignore_ascii_case("anthropic-version"))
    {
        headers.push(Header {
            name: "anthropic-version".into(),
            value: "2023-06-01".into(),
        });
    }
    headers
}

fn converted_meta(mut meta: ResponseMeta, streaming: bool) -> ResponseMeta {
    meta.headers.retain(|header| {
        !matches!(
            header.name.to_ascii_lowercase().as_str(),
            "content-type"
                | "content-length"
                | "content-encoding"
                | "etag"
                | "content-md5"
                | "digest"
        )
    });
    meta.headers.push(Header {
        name: "content-type".into(),
        value: if streaming {
            "text/event-stream"
        } else {
            "application/json"
        }
        .into(),
    });
    meta
}

async fn interrupted(
    sender: &mpsc::Sender<WireEvent>,
    protocol: Protocol,
    committed: bool,
    code: &'static str,
) {
    tracing::warn!(event = "gateway_translation_failed", code, committed);
    if committed {
        let _ = sender.send(WireEvent::Failed).await;
    } else {
        let failure = generated_failure(
            protocol,
            502,
            Some("upstream protocol conversion interrupted"),
            Some(json!(code)),
            FailureOrigin::Consequence,
        );
        let _ = sender.send(WireEvent::Failure(failure)).await;
    }
}

pub(super) async fn deliver(
    mut plan: PreparedTranslation,
    protocol: Protocol,
    model: String,
    streaming: bool,
    mut receiver: mpsc::Receiver<WireEvent>,
    sender: mpsc::Sender<WireEvent>,
) -> bool {
    let Some(first) = receiver.recv().await else {
        return false;
    };
    let WireEvent::Headers(meta) = first else {
        interrupted(&sender, protocol, false, "upstream_headers_missing").await;
        return false;
    };
    if !(200..300).contains(&meta.status) || !streaming {
        let mut bytes = Vec::new();
        while let Some(event) = receiver.recv().await {
            match event {
                WireEvent::Body(chunk) => bytes.extend(chunk),
                _ => {
                    interrupted(&sender, protocol, false, "upstream_body_interrupted").await;
                    return false;
                }
            }
        }
        if !(200..300).contains(&meta.status) {
            let failure = FailureResponse::upstream(ResponseBody {
                meta,
                body: Payload::new(bytes),
            });
            let _ = sender.send(WireEvent::Failure(failure)).await;
            return false;
        }
        let body = match serde_json::from_slice(&bytes)
            .ok()
            .and_then(|value| plan.translate_json(&value).ok())
        {
            Some(value) => value,
            None => {
                interrupted(&sender, protocol, false, "invalid_upstream_json").await;
                return false;
            }
        };
        for note in plan.notes() {
            tracing::info!(
                event = "gateway_translation_note",
                code = note.code,
                field = note.field,
                phase = "response"
            );
        }
        return send_json(
            &sender,
            ResponseBody {
                meta: converted_meta(meta, false),
                body: Payload::new(body.to_string().into_bytes()),
            },
        )
        .await;
    }

    let bytes = stream::unfold(receiver, |mut receiver| async move {
        let event = receiver.recv().await?;
        let result = match event {
            WireEvent::Body(bytes) => Ok(bytes),
            _ => Err(std::io::Error::other("upstream stream interrupted")),
        };
        Some((result, receiver))
    });
    let events = bytes.eventsource();
    futures_util::pin_mut!(events);
    let mut translator = match plan.stream(model) {
        Ok(translator) => translator,
        Err(_) => {
            interrupted(
                &sender,
                protocol,
                false,
                "translation_stream_initialization_failed",
            )
            .await;
            return false;
        }
    };
    let mut meta = Some(converted_meta(meta, true));
    while let Some(event) = events.next().await {
        let output = match event {
            Ok(event) => translator.push_event(&event.event, &event.data),
            Err(_) => {
                interrupted(
                    &sender,
                    protocol,
                    meta.is_none(),
                    "upstream_stream_interrupted",
                )
                .await;
                return false;
            }
        };
        let output = match output {
            Ok(bytes) => bytes,
            Err(_) => {
                interrupted(&sender, protocol, meta.is_none(), "invalid_upstream_event").await;
                return false;
            }
        };
        if !output.is_empty() {
            if let Some(meta) = meta.take()
                && sender.send(WireEvent::Headers(meta)).await.is_err()
            {
                return false;
            }
            if sender.send(WireEvent::Body(output)).await.is_err() {
                return false;
            }
        }
    }
    let output = match translator.finish() {
        Ok(bytes) => bytes,
        Err(_) => {
            interrupted(
                &sender,
                protocol,
                meta.is_none(),
                "upstream_terminal_missing",
            )
            .await;
            return false;
        }
    };
    for note in translator.notes() {
        tracing::info!(
            event = "gateway_translation_note",
            code = note.code,
            field = note.field,
            phase = "stream"
        );
    }
    if let Some(meta) = meta
        && sender.send(WireEvent::Headers(meta)).await.is_err()
    {
        return false;
    }
    output.is_empty() || sender.send(WireEvent::Body(output)).await.is_ok()
}
