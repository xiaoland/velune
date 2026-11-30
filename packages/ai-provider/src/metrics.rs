//! Read-only facts from original protocol responses, before any translation.
//! Missing numeric values remain unknown; this observer never changes delivery.
use crate::gemini;
use eventsource_stream::EventStream;
use futures_util::{FutureExt, Stream, StreamExt};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    convert::Infallible,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use velune_ai::Protocol;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub input: Option<u64>,
    pub uncached_input: Option<u64>,
    pub output: Option<u64>,
    pub reasoning_output: Option<u64>,
    pub cached_input: Option<u64>,
    pub cache_read_input: Option<u64>,
    pub cache_creation_input: Option<u64>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelTerminal {
    Completed,
    Incomplete,
    Failed,
}

#[derive(Default)]
struct Feed {
    bytes: VecDeque<Vec<u8>>,
    ended: bool,
}
struct Input(Arc<Mutex<Feed>>);
impl Stream for Input {
    type Item = Result<Vec<u8>, Infallible>;
    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut feed = self.0.lock().expect("owned metrics feed");
        match feed.bytes.pop_front() {
            Some(bytes) => Poll::Ready(Some(Ok(bytes))),
            None if feed.ended => Poll::Ready(None),
            None => Poll::Pending,
        }
    }
}
/// Synchronously drains the standard SSE parser after each received chunk.
/// The source is polled only here, so it does not need to schedule a waker.
pub struct ResponseMetrics {
    protocol: Protocol,
    feed: Arc<Mutex<Feed>>,
    events: Pin<Box<EventStream<Input>>>,
    observed_bytes: usize,
    usage: TokenUsage,
    messages_input: Option<u64>,
    gemini_response: gemini::ResponseObservation,
    gemini_prompt: Option<u64>,
    gemini_tool_prompt: Option<u64>,
    gemini_candidates: Option<u64>,
    choices: BTreeMap<u64, bool>,
    output_truncated: bool,
    pub reported: bool,
    pub first_output: bool,
    pub terminal: Option<ModelTerminal>,
    pub degraded: bool,
}
impl ResponseMetrics {
    pub fn new(protocol: Protocol) -> Self {
        let feed = Arc::new(Mutex::new(Feed::default()));
        Self {
            protocol,
            events: Box::pin(EventStream::new(Input(feed.clone()))),
            feed,
            observed_bytes: 0,
            usage: TokenUsage::default(),
            messages_input: None,
            gemini_response: gemini::ResponseObservation::default(),
            gemini_prompt: None,
            gemini_tool_prompt: None,
            gemini_candidates: None,
            choices: BTreeMap::new(),
            output_truncated: false,
            reported: false,
            first_output: false,
            terminal: None,
            degraded: false,
        }
    }
    pub fn usage(&self) -> TokenUsage {
        self.usage.clone()
    }
    pub fn stream_chunk(&mut self, bytes: &[u8]) {
        // Match the existing conversion body's bound without limiting native delivery.
        if self.degraded {
            return;
        }
        self.observed_bytes = self.observed_bytes.saturating_add(bytes.len());
        if self.observed_bytes > 16 * 1024 * 1024 {
            self.degraded = true;
            return;
        }
        self.feed
            .lock()
            .expect("owned metrics feed")
            .bytes
            .push_back(bytes.to_vec());
        self.drain();
    }
    pub fn stream_end(&mut self) {
        self.feed.lock().expect("owned metrics feed").ended = true;
        self.drain();
        if self.protocol == Protocol::Gemini && self.observed_bytes != 0 && !self.degraded {
            // Gemini can send more candidates and a final usage-only frame
            // after a finished candidate. Resolve the model outcome at EOF.
            self.terminal = self.gemini_response.terminal();
        }
    }
    fn drain(&mut self) {
        loop {
            match self.events.next().now_or_never() {
                Some(Some(Ok(event))) if event.data == "[DONE]" => {
                    if self.protocol == Protocol::ChatCompletions {
                        self.finish_chat();
                    }
                }
                Some(Some(Ok(event))) => match serde_json::from_str::<Value>(&event.data) {
                    Ok(value) => self.observe(&value, true),
                    Err(_) => {
                        self.degraded = true;
                        break;
                    }
                },
                Some(Some(Err(_))) => {
                    self.degraded = true;
                    break;
                }
                _ => break,
            }
        }
    }
    pub fn json(&mut self, bytes: &[u8]) {
        match serde_json::from_slice::<Value>(bytes) {
            Ok(value) => self.observe(&value, false),
            Err(_) => self.degraded = true,
        }
    }
    fn observe(&mut self, value: &Value, streaming: bool) {
        if value.get("error").is_some_and(|error| !error.is_null()) || value["type"] == "error" {
            self.terminal = Some(ModelTerminal::Failed);
        }
        match self.protocol {
            Protocol::ChatCompletions => {
                self.merge_usage(&value["usage"]);
                if let Some(choices) = value["choices"].as_array() {
                    for choice in choices {
                        let index = choice["index"].as_u64().unwrap_or(0);
                        let reason = &choice["finish_reason"];
                        *self.choices.entry(index).or_default() |= !reason.is_null();
                        self.output_truncated |= reason == "length";
                        if streaming {
                            self.first_output |= chat_output(&choice["delta"]);
                        }
                    }
                    if !streaming {
                        self.finish_chat();
                    }
                }
            }
            Protocol::Responses => {
                let response = if streaming { &value["response"] } else { value };
                self.merge_usage(&response["usage"]);
                let terminal = match (value["type"].as_str(), response["status"].as_str()) {
                    (Some("response.completed"), _) | (_, Some("completed")) => {
                        Some(ModelTerminal::Completed)
                    }
                    (Some("response.incomplete"), _) | (_, Some("incomplete")) => {
                        Some(ModelTerminal::Incomplete)
                    }
                    (Some("response.failed"), _) | (_, Some("failed")) => {
                        Some(ModelTerminal::Failed)
                    }
                    _ => None,
                };
                if terminal.is_some() {
                    self.terminal = terminal;
                }
                if streaming
                    && matches!(
                        value["type"].as_str(),
                        Some(
                            "response.output_text.delta"
                                | "response.reasoning_text.delta"
                                | "response.reasoning_summary_text.delta"
                                | "response.function_call_arguments.delta"
                                | "response.custom_tool_call_input.delta"
                        )
                    )
                {
                    self.first_output |= nonempty(&value["delta"]);
                }
            }
            Protocol::Gemini => {
                self.gemini_response.observe(value);
                self.merge_gemini_usage(&value["usageMetadata"]);
                if streaming {
                    self.first_output |= gemini::has_output(value);
                } else {
                    self.terminal = self.gemini_response.terminal();
                }
            }
            Protocol::Messages => {
                self.merge_usage(&value["message"]["usage"]);
                self.merge_usage(&value["usage"]);
                if streaming {
                    let delta = &value["delta"];
                    if value["type"] == "message_delta" {
                        self.output_truncated |= delta["stop_reason"] == "max_tokens";
                    }
                    self.first_output |= nonempty(&delta["text"])
                        || nonempty(&delta["thinking"])
                        || nonempty(&delta["partial_json"])
                        || nonempty(&value["content_block"]["text"])
                        || nonempty(&value["content_block"]["thinking"]);
                } else {
                    self.output_truncated |= value["stop_reason"] == "max_tokens";
                }
                if (!streaming && nonempty(&value["stop_reason"]))
                    || value["type"] == "message_stop"
                {
                    self.finish_observed_output();
                }
            }
        }
    }
    fn finish_chat(&mut self) {
        if !self.choices.is_empty() && self.choices.values().all(|done| *done) {
            self.finish_observed_output();
        }
    }
    fn finish_observed_output(&mut self) {
        if self.terminal != Some(ModelTerminal::Failed) {
            self.terminal = Some(if self.output_truncated {
                ModelTerminal::Incomplete
            } else {
                ModelTerminal::Completed
            });
        }
    }
    fn merge_gemini_usage(&mut self, value: &Value) {
        let Some(usage) = value.as_object() else {
            return;
        };
        let count = |key| usage.get(key).and_then(Value::as_u64);
        merge(&mut self.gemini_prompt, count("promptTokenCount"));
        merge(
            &mut self.gemini_tool_prompt,
            count("toolUsePromptTokenCount"),
        );
        merge(&mut self.gemini_candidates, count("candidatesTokenCount"));
        merge(
            &mut self.usage.cached_input,
            count("cachedContentTokenCount"),
        );
        merge(
            &mut self.usage.reasoning_output,
            count("thoughtsTokenCount"),
        );
        self.usage.input = self
            .gemini_prompt
            .and_then(|prompt| prompt.checked_add(self.gemini_tool_prompt.unwrap_or(0)));
        self.usage.uncached_input = self
            .usage
            .input
            .zip(self.usage.cached_input)
            .and_then(|(input, cached)| input.checked_sub(cached));
        self.usage.cache_read_input = self.usage.cached_input;
        self.usage.output = self.gemini_candidates.and_then(|candidates| {
            candidates.checked_add(self.usage.reasoning_output.unwrap_or(0))
        });
        self.reported |= self.usage.input.is_some()
            || self.usage.output.is_some()
            || self.usage.cached_input.is_some()
            || self.usage.reasoning_output.is_some();
    }

    fn merge_usage(&mut self, value: &Value) {
        let Some(usage) = value.as_object() else {
            return;
        };
        let (input, output) = if self.protocol == Protocol::ChatCompletions {
            ("prompt_tokens", "completion_tokens")
        } else {
            ("input_tokens", "output_tokens")
        };
        let a = usage.get(input).and_then(Value::as_u64);
        let b = usage.get(output).and_then(Value::as_u64);
        self.reported |= a.is_some() || b.is_some();
        if let Some(b) = b {
            self.usage.output = Some(b);
        }
        match self.protocol {
            Protocol::ChatCompletions | Protocol::Responses => {
                if a.is_some() {
                    self.usage.input = a;
                }
                let input_details = if self.protocol == Protocol::Responses {
                    "input_tokens_details"
                } else {
                    "prompt_tokens_details"
                };
                let output_details = if self.protocol == Protocol::Responses {
                    "output_tokens_details"
                } else {
                    "completion_tokens_details"
                };
                merge(
                    &mut self.usage.cached_input,
                    value[input_details]["cached_tokens"].as_u64(),
                );
                merge(
                    &mut self.usage.reasoning_output,
                    value[output_details]["reasoning_tokens"].as_u64(),
                );
            }
            Protocol::Messages => {
                merge(&mut self.messages_input, a);
                self.usage.uncached_input = self.messages_input;
                merge(
                    &mut self.usage.cache_read_input,
                    value["cache_read_input_tokens"].as_u64(),
                );
                merge(
                    &mut self.usage.cache_creation_input,
                    value["cache_creation_input_tokens"].as_u64(),
                );
                self.usage.cached_input = self.usage.cache_read_input;
                // No fabricated cache zero: partial Messages input remains unknown.
                self.usage.input = self
                    .messages_input
                    .zip(self.usage.cache_read_input)
                    .zip(self.usage.cache_creation_input)
                    .and_then(|((base, read), write)| base.checked_add(read)?.checked_add(write));
            }
            Protocol::Gemini => unreachable!("Gemini usage has a separate envelope"),
        }
    }
}
fn merge(target: &mut Option<u64>, value: Option<u64>) {
    if value.is_some() {
        *target = value;
    }
}
fn nonempty(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.is_empty())
}
fn chat_output(delta: &Value) -> bool {
    nonempty(&delta["content"])
        || nonempty(&delta["reasoning_content"])
        || nonempty(&delta["reasoning"])
        || delta["tool_calls"].as_array().is_some_and(|calls| {
            calls
                .iter()
                .any(|call| nonempty(&call["function"]["arguments"]))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_truncation_waits_for_all_choices_and_the_stream_terminal() {
        let mut metrics = ResponseMetrics::new(Protocol::ChatCompletions);
        metrics.stream_chunk(b"data: {\"choices\":[{\"index\":0,\"finish_reason\":\"length\"},{\"index\":1,\"finish_reason\":null}]}\n\n");
        metrics.stream_chunk(b"data: [DONE]\n\n");
        assert_eq!(metrics.terminal, None);
        metrics.stream_chunk(b"data: {\"choices\":[{\"index\":1,\"finish_reason\":\"stop\"}],\"usage\":{\"completion_tokens\":7}}\n\n");
        assert_eq!(metrics.terminal, None);
        metrics.stream_chunk(b"data: [DONE]\n\n");
        assert_eq!(metrics.terminal, Some(ModelTerminal::Incomplete));
        assert_eq!(metrics.usage().output, Some(7));
    }

    #[test]
    fn messages_truncation_waits_for_message_stop_and_preserves_failure() {
        for failed in [false, true] {
            let mut metrics = ResponseMetrics::new(Protocol::Messages);
            metrics.stream_chunk(b"data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"max_tokens\"},\"usage\":{\"output_tokens\":7}}\n\n");
            assert_eq!(metrics.terminal, None);
            if failed {
                metrics.stream_chunk(b"data: {\"type\":\"error\",\"error\":{}}\n\n");
            }
            metrics.stream_chunk(b"data: {\"type\":\"message_stop\"}\n\n");
            let expected = if failed {
                ModelTerminal::Failed
            } else {
                ModelTerminal::Incomplete
            };
            assert_eq!(metrics.terminal, Some(expected));
            assert_eq!(metrics.usage().output, Some(7));
        }
    }
}
