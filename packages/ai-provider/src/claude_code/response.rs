use std::{collections::HashMap, time::Duration};

use serde_json::{Value, json};
use tokio::sync::watch;
use velune_ai::{
    NativeCompletion, NativeErrorKind, NativeFailure, NativeOutput, NativeSink, NativeSuccess,
    Payload,
    http::{Header, ResponseBody, ResponseMeta},
};

use super::{fail, pool::Slot, process::Event, run::Run, stream::Segment};

pub(super) async fn read_segment(
    run: &mut Run,
    slot: &Slot,
    body: &Value,
    segment: &mut Segment,
    stop: &mut watch::Receiver<bool>,
    sink: &mut NativeSink,
) -> Result<(Value, Option<String>), NativeFailure> {
    let mut content = Vec::new();
    let mut assistant = None;

    let mut partial = false;
    let mut indexes = HashMap::<u64, usize>::new();
    let deadline = tokio::time::sleep(Duration::from_secs(1800));
    tokio::pin!(deadline);
    let mut outcome = loop {
        let event = tokio::select! {
            _ = stop.changed() => return Err(NativeErrorKind::Cancelled.into()),
            _ = &mut deadline => return Err(NativeErrorKind::Timeout.into()),
            event = run.process.events.recv() => event,
        };
        if *stop.borrow() {
            return Err(NativeErrorKind::Cancelled.into());
        }
        match event {
            Some(Event::Tool(call)) => {
                if slot.record_call(call.id.clone()).is_err() {
                    return Err(NativeErrorKind::Cancelled.into());
                }
                let block =
                    json!({"type":"tool_use","id":call.id,"name":call.name,"input":call.input});
                if segment.block(sink, content.len(), &block).await.is_err() {
                    return Err(NativeErrorKind::Cancelled.into());
                }
                content.push(block);
                run.park_tool(call);
                if slot.await_tools().is_err() {
                    return Err(NativeErrorKind::Cancelled.into());
                }
                break message(body, content, "tool_use", run.usage.tool_segment());
            }
            Some(Event::Cli(value)) => match value["type"].as_str() {
                Some("stream_event") => {
                    let event = &value["event"];
                    match event["type"].as_str() {
                        Some("message_start") => {
                            partial = false;
                            indexes.clear();
                            if value["parent_tool_use_id"].is_null() {
                                run.usage.message(&event["message"], true);
                            }
                        }
                        Some("message_delta") => {
                            if value["parent_tool_use_id"].is_null() {
                                run.usage.stream_delta(event);
                            }
                        }
                        Some("message_stop") => {
                            if value["parent_tool_use_id"].is_null() {
                                run.usage.stream_stop();
                            }
                        }
                        Some("content_block_start") => {
                            let block = &event["content_block"];
                            if matches!(
                                block["type"].as_str(),
                                Some("text" | "thinking" | "redacted_thinking")
                            ) {
                                partial = true;
                                let Some(index) = event["index"].as_u64() else {
                                    return Err(NativeErrorKind::ProviderFailure.into());
                                };
                                indexes.insert(index, content.len());
                                if segment.block(sink, content.len(), block).await.is_err() {
                                    return Err(NativeErrorKind::Cancelled.into());
                                }
                                content.push(block.clone());
                            }
                        }
                        Some("content_block_delta") => {
                            if let Some(index) = event["index"]
                                .as_u64()
                                .and_then(|index| indexes.get(&index))
                                .copied()
                            {
                                let delta = &event["delta"];
                                let key = match delta["type"].as_str() {
                                    Some("text_delta") => Some("text"),
                                    Some("thinking_delta") => Some("thinking"),
                                    Some("signature_delta") => Some("signature"),
                                    _ => None,
                                };
                                if let Some(key) = key
                                    && let Some(value) = delta[key].as_str()
                                {
                                    let block = &mut content[index];
                                    let text = block[key].as_str().unwrap_or("").to_owned() + value;
                                    block[key] = json!(text);
                                }
                                if segment.delta(sink, index, delta).await.is_err() {
                                    return Err(NativeErrorKind::Cancelled.into());
                                }
                            }
                        }
                        Some("content_block_stop") => {
                            if event["index"]
                                .as_u64()
                                .is_some_and(|index| indexes.contains_key(&index))
                                && segment.close(sink).await.is_err()
                            {
                                return Err(NativeErrorKind::Cancelled.into());
                            }
                        }
                        Some("error") => {
                            return Err(external_failure(
                                NativeErrorKind::ProviderFailure,
                                event["error"]["message"].as_str(),
                            ));
                        }
                        _ => {}
                    }
                }
                Some("assistant") => {
                    if let Some(error) = value["error"].as_str() {
                        let kind = match error {
                            "authentication_failed" => NativeErrorKind::Authentication,
                            "rate_limit" => NativeErrorKind::RateLimited,
                            "billing_error" => NativeErrorKind::Permission,
                            "invalid_request" => NativeErrorKind::InvalidInput,
                            _ => NativeErrorKind::ProviderFailure,
                        };
                        let message = value["message"]["content"].as_array().and_then(|blocks| {
                            blocks.iter().find_map(|block| block["text"].as_str())
                        });
                        return Err(external_failure(kind, message));
                    }
                    if value["parent_tool_use_id"].is_null() {
                        run.usage.message(&value["message"], false);
                        assistant = value["uuid"].as_str().map(str::to_owned);
                    }
                    if !partial && let Some(blocks) = value["message"]["content"].as_array() {
                        for block in blocks {
                            if matches!(
                                block["type"].as_str(),
                                Some("text" | "thinking" | "redacted_thinking")
                            ) {
                                if segment.block(sink, content.len(), block).await.is_err() {
                                    return Err(NativeErrorKind::Cancelled.into());
                                }
                                content.push(block.clone());
                            }
                        }
                    }
                    partial = false;
                }
                Some("conversation_reset") => {
                    run.usage.reset_observed();
                    run.disable_checkpoint();
                }
                Some("result") => {
                    if value["subtype"].as_str() != Some("success")
                        || value["is_error"].as_bool() == Some(true)
                    {
                        let message = value["result"].as_str().or_else(|| {
                            value["errors"]
                                .as_array()
                                .and_then(|errors| errors.first()?.as_str())
                        });
                        return Err(external_failure(NativeErrorKind::ProviderFailure, message));
                    }
                    let usage = run.usage.final_segment(&value["usage"]);
                    break message(body, content, "end_turn", usage);
                }
                _ => {}
            },
            Some(Event::End) | None => {
                return Err(NativeErrorKind::ProviderFailure.into());
            }
        }
    };
    outcome["id"] = json!(segment.id);
    Ok((outcome, assistant))
}

fn external_failure(kind: NativeErrorKind, message: Option<&str>) -> NativeFailure {
    let mut failure = NativeFailure::sent(kind, None);
    if let Some(message) = message {
        failure.body = Some(Payload::new(
            json!({"error":{"message":message}})
                .to_string()
                .into_bytes(),
        ));
    }
    failure
}

pub(super) fn meta() -> ResponseMeta {
    ResponseMeta {
        status: 200,
        headers: vec![Header {
            name: "content-type".into(),
            value: "text/event-stream".into(),
        }],
    }
}
fn message(body: &Value, content: Vec<Value>, stop: &str, usage: Value) -> Value {
    json!({"type":"message","role":"assistant","model":body["model"],"content":content,"stop_reason":stop,"stop_sequence":null,"usage":usage})
}
pub(super) async fn deliver(
    output: Value,
    segment: &mut Segment,
    sink: &mut NativeSink,
) -> NativeCompletion {
    if !segment.enabled {
        return Ok(NativeSuccess {
            output: NativeOutput::Json(ResponseBody {
                meta: ResponseMeta {
                    status: 200,
                    headers: vec![Header {
                        name: "content-type".into(),
                        value: "application/json".into(),
                    }],
                },
                body: Payload::new(serde_json::to_vec(&output).unwrap()),
            }),
            completed: false,
        });
    }
    if segment.finish(sink, &output).await.is_err() {
        return fail(NativeErrorKind::Cancelled, true);
    }
    Ok(NativeSuccess {
        output: NativeOutput::Stream(meta()),
        completed: false,
    })
}
