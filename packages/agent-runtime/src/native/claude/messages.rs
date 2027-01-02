use super::blocks::{claude_blocks, claude_error_blocks, claude_failure_kind};
use super::*;
use crate::conversation::ReplyPhase;

#[derive(Default)]
pub(super) struct ResponsePhase {
    stop: Option<String>,
    tool: bool,
    complete: bool,
    fragments: std::collections::BTreeSet<String>,
    sdk_records: std::collections::BTreeSet<String>,
}

impl ResponsePhase {
    fn phase(&self) -> Option<ReplyPhase> {
        if self.tool || self.stop.as_deref() == Some("tool_use") {
            Some(ReplyPhase::Commentary)
        } else if self.complete {
            matches!(self.stop.as_deref(), Some("end_turn" | "stop_sequence"))
                .then_some(ReplyPhase::FinalAnswer)
        } else {
            Some(ReplyPhase::Pending)
        }
    }
}

impl NativeSession {
    pub(super) fn claude_settle_response_phases(&mut self, except: Option<&str>) {
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        for (id, response) in &mut self.claude.response_phases {
            if Some(id.as_str()) == except || response.complete {
                continue;
            }
            response.complete = true;
            let phase = response.phase();
            for message in &mut snapshot.messages {
                if response.fragments.contains(&message.id)
                    && message.phase != phase
                    && (phase.is_some() || message.phase == Some(ReplyPhase::Pending))
                {
                    message.phase = phase;
                    snapshot.revision += 1;
                }
            }
        }
    }

    fn claude_note_output_activity(&mut self) {
        if let Some((_, last_activity)) = &mut self.claude.result {
            *last_activity = std::time::Instant::now();
        }
    }

    fn claude_record_refusal(&mut self, record: &Value) {
        self.claude.safety_stopped = true;
        self.claude.failure_message_id = record["uuid"].as_str().map(str::to_owned);

        self.claude.result_is_terminal = false;
        self.claude.result = Some((TurnOutcome::Failed, std::time::Instant::now()));

        self.claude_error(claude_refusal_blocks(record));
    }

    pub(super) fn claude_message_record(&mut self, record: &Value) -> Result<()> {
        self.claude_note_output_activity();
        if record["type"] == "user" {
            if claude_refused_message(record) {
                self.claude_record_refusal(record);
                return Ok(());
            }
            if record["isCompactSummary"] == true || record["is_compact_summary"] == true {
                let summary = claude_plain_text(&record["message"]["content"]);
                if !summary.is_empty() {
                    self.claude_compaction_status(format!("上下文已压缩\n\n{summary}"), true, None);
                }
                return Ok(());
            }
            if record["isSynthetic"] == true
                && claude_blocks(&record["message"]["content"], None)
                    .iter()
                    .all(|block| matches!(block, MessageBlock::Text { .. }))
            {
                let has_summary = self.snapshot.as_ref().is_some_and(|snapshot| {
                            snapshot.messages.iter().any(|message| {
                                Some(&message.id) == self.compaction_message_id.as_ref()
                                    && message.blocks.iter().any(|block| matches!(block,
                                        MessageBlock::ContextCompaction { text }
                                            if text.split_once("\n\n").is_some_and(|(_, detail)| !detail.trim().is_empty())
                                    ))
                            })
                        });
                if self.compaction_message_id.is_some() && !has_summary {
                    self.claude_refresh_context();
                }
                return Ok(());
            }
        }
        if record["isCompactSummary"] == true
            || record["is_compact_summary"] == true
            || record["isMeta"] == true
            || record["is_meta"] == true
        {
            return Ok(());
        }
        if record["type"] == "assistant" && record["message"]["stop_reason"] == "refusal" {
            self.claude_record_refusal(record);
            return Ok(());
        }
        if record["type"] == "assistant"
            && (record["error"].is_string()
                || record["is_api_error_message"] == true
                || record["isApiErrorMessage"] == true)
        {
            self.claude.api_failed = true;

            self.claude.result_is_terminal = false;
            self.claude.result = Some((TurnOutcome::Failed, std::time::Instant::now()));

            self.claude.failure_message_id = record["uuid"].as_str().map(str::to_owned);
            let blocks = claude_error_blocks(record);
            let failure = claude_failure_kind(record, &blocks);
            self.claude_error_with_failure(blocks, failure);
            return Ok(());
        }
        if self.compacting && record["type"] == "assistant" {
            return Ok(());
        }
        let agent = record["tool_use_result"]["agentId"]
            .as_str()
            .and_then(|agent| self.claude_agent_conversation(agent));
        let reply = &record["message"];
        if record["type"] == "assistant" && claude_model_response(record, reply) {
            self.claude_context_sample(record, reply);
        }
        let role = if record["type"] == "assistant" {
            MessageRole::Assistant
        } else {
            MessageRole::Tool
        };
        let stream_id = record["message"]["id"].as_str();
        let native_id = record["uuid"].as_str();
        let detached = self.detached_handle().is_some();
        let id = if detached {
            native_id.or(stream_id)
        } else {
            stream_id.or(native_id)
        }
        .unwrap_or("message");
        if let Some(snapshot) = &mut self.snapshot
            && let Some(existing) = snapshot.messages.iter_mut().find(|m| m.id == id)
            && let Some(timestamp) = crate::activity::record_unix_ms(record)
            && (existing.timestamp_is_observed || existing.timestamp_unix_ms.is_none())
        {
            existing.set_native_time(Some(timestamp));
            snapshot.revision += 1;
        }
        let mut draft_message = None;
        let position =
            if detached && let Some(stream_id) = stream_id.filter(|stream_id| *stream_id != id) {
                let (position, draft) = self.take_message(stream_id);
                if position.is_some()
                    && let Some(snapshot) = &mut self.snapshot
                {
                    // The SDK stream and durable journal row are one output.
                    // Retire the draft before attaching the actual fragment.
                    if let Some(active) = snapshot.executions.active_record_mut() {
                        active.message_ids.retain(|member| member != stream_id);
                    }
                    // A text-bearing journal record confirms the stream's presentation identity.
                    // Reasoning fragments preceding it have their own native identity.
                    if draft.as_ref().is_some_and(|message| {
                        message
                            .blocks
                            .iter()
                            .any(|block| matches!(block, MessageBlock::Text { .. }))
                    }) && reply["content"]
                        .as_array()
                        .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "text"))
                    {
                        snapshot
                            .message_identity_confirmations
                            .push(MessageIdentityConfirmation {
                                previous_id: stream_id.into(),
                                current_id: id.into(),
                            });
                    }
                }
                draft_message = draft;
                position.filter(|_| {
                    self.snapshot.as_ref().is_some_and(|snapshot| {
                        !snapshot.messages.iter().any(|message| message.id == id)
                    })
                })
            } else {
                None
            };
        let mut repeated_sdk_record = false;
        let phase = if role == MessageRole::Assistant && claude_model_response(record, reply) {
            let response_id = stream_id.unwrap_or(id);
            self.claude_settle_response_phases(Some(response_id));
            let response = self
                .claude
                .response_phases
                .entry(response_id.into())
                .or_default();
            response.fragments.insert(id.into());
            if !detached && let Some(native_id) = native_id {
                repeated_sdk_record = !response.sdk_records.insert(native_id.into());
            }
            response.tool |= reply["content"]
                .as_array()
                .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "tool_use"));
            if let Some(stop) = reply["stop_reason"].as_str() {
                response.stop = Some(stop.into());
            }
            let phase = response.phase();
            if let Some(snapshot) = &mut self.snapshot {
                for message in &mut snapshot.messages {
                    if response.fragments.contains(&message.id)
                        && !(self.detached.replaying
                            && message.completed
                            && phase == Some(ReplyPhase::Pending))
                        && message.phase != phase
                    {
                        message.phase = phase;
                        snapshot.revision += 1;
                    }
                }
            }
            phase
        } else {
            None
        };
        let mut blocks = claude_blocks(&record["message"]["content"], agent);
        if role == MessageRole::Assistant
            && claude_model_response(record, reply)
            && blocks.iter().any(|block| {
                matches!(
                    block,
                    MessageBlock::Text { .. }
                        | MessageBlock::Reasoning { .. }
                        | MessageBlock::Tool { .. }
                )
            })
        {
            let terminal = matches!(
                reply["stop_reason"].as_str(),
                Some("end_turn" | "stop_sequence")
            );
            self.claude_model_progress(Some(id), terminal);
        }
        if role == MessageRole::Assistant
            && !detached
            && let Some(previous) = self.snapshot.as_ref().and_then(|snapshot| {
                snapshot
                    .messages
                    .iter()
                    .find(|message| message.id == id && message.completed)
            })
        {
            // Replayed UUIDs may confirm additional phase facts without adding content.
            // Distinct native fragments sharing the API id preserve their block order.
            if repeated_sdk_record {
                return Ok(());
            }
            if !blocks.starts_with(&previous.blocks) {
                let mut merged = previous.blocks.clone();
                merged.extend(blocks);
                blocks = merged;
            }
        }
        if role == MessageRole::Tool {
            blocks.retain(|result| !self.claude_complete_call(result));
        }
        if !blocks.is_empty() {
            if self.detached.replaying
                && let Some(snapshot) = &mut self.snapshot
                && snapshot
                    .messages
                    .iter()
                    .any(|message| message.id == id && message.completed)
            {
                snapshot.executions.attach(id);
                return Ok(());
            }
            let mut message = Message {
                turn_settings: None,
                turn_usage: None,
                branch_point: None,
                agent_source: None,
                phase,
                delivery: Default::default(),
                completed: true,
                id: id.into(),
                role,
                timestamp_unix_ms: crate::activity::record_unix_ms(record),
                timestamp_is_observed: false,
                blocks,
            };
            if let Some(draft) = draft_message.as_ref() {
                message.inherit_metadata(draft);
            }
            self.message_at(message, position);
        }
        Ok(())
    }

    fn claude_context_sample(&mut self, record: &Value, reply: &Value) {
        if record["isSidechain"] == true || record["is_sidechain"] == true {
            return;
        }
        let Some(model) = reply["model"].as_str() else {
            return;
        };
        let Some((input, output)) = claude_context(&reply["usage"]) else {
            return;
        };
        let model = velune_conversation::model_variant::claude_context_identity(
            model,
            self.claude.applied_model.as_deref(),
        );
        let previous = self.snapshot.as_ref().and_then(|snapshot| {
            snapshot
                .messages
                .iter()
                .rev()
                .filter_map(|message| message.turn_usage.as_ref())
                .find(|usage| usage.context_model.is_some())
        });
        let cache = previous
            .filter(|usage| {
                usage.context_model.as_deref().is_some_and(|previous| {
                    velune_conversation::model_variant::claude_context_key(previous)
                        == velune_conversation::model_variant::claude_context_key(&model)
                })
            })
            .and_then(|usage| usage.prompt_cache);
        let window = previous
            .filter(|usage| {
                usage.context_model.as_deref().is_some_and(|previous| {
                    velune_conversation::model_variant::claude_context_key(previous)
                        == velune_conversation::model_variant::claude_context_key(&model)
                })
            })
            .and_then(|usage| usage.context_window);
        let at =
            crate::activity::record_unix_ms(record).unwrap_or_else(crate::creation::unix_ms_now);
        let mut cache = velune_conversation::PromptCache::observe(cache, &reply["usage"], at);
        if reply["usage"]["cache_creation_input_tokens"]
            .as_u64()
            .unwrap_or_default()
            > 0
            && let Some(response) = reply["id"].as_str()
        {
            // A later fragment of this response can omit the cache tier. The
            // earlier fragment is evidence for the same write, not another access.
            let earlier = self
                .claude
                .cache_write
                .as_ref()
                .filter(|(id, _)| id == response)
                .map(|(_, ttl)| *ttl);
            let current = cache.map(|cache| cache.ttl_seconds);
            if let Some(ttl_seconds) = earlier.into_iter().chain(current).min() {
                cache = at
                    .checked_add(i64::from(ttl_seconds) * 1000)
                    .map(|expires_at_unix_ms| velune_conversation::PromptCache {
                        expires_at_unix_ms,
                        ttl_seconds,
                    });
                self.claude.cache_write = Some((response.to_owned(), ttl_seconds));
            }
        }
        self.data.replace(DataOwner::Stream);
        self.claude.context = Some((model.clone(), input, output));
        self.update_context_usage(|usage| {
            usage.context_tokens = input.checked_add(output);
            usage.context_model = Some(model);
            usage.context_window = window;
            usage.prompt_cache = cache;
        });
    }

    pub(super) fn claude_stream_record(&mut self, record: &Value) -> Result<()> {
        if self.compacting {
            return Ok(());
        }
        self.claude_note_output_activity();
        let event = &record["event"];
        if event["type"] == "message_start" {
            self.data.retain(DataOwner::Stream);
            self.claude_settle_response_phases(event["message"]["id"].as_str());
            self.claude.stream_id = event["message"]["id"].as_str().map(str::to_owned);
            self.claude.stream_timestamp = crate::activity::record_unix_ms(&event["message"])
                .or_else(|| crate::activity::record_unix_ms(record));
            self.claude.stream_can_prove_progress =
                claude_model_response(record, &event["message"]);
            if self.claude.stream_can_prove_progress {
                self.claude_context_sample(record, &event["message"]);
            }
        }
        if let Some(id) = self.claude.stream_id.clone() {
            let detached = self.detached_handle().is_some();
            let response = self.claude.response_phases.entry(id.clone()).or_default();
            response.fragments.insert(id.clone());
            if event["type"] == "content_block_start"
                && event["content_block"]["type"] == "tool_use"
            {
                response.tool = true;
            }
            if event["type"] == "message_delta"
                && let Some(stop) = event["delta"]["stop_reason"].as_str()
            {
                response.stop = Some(stop.into());
                response.complete = true;
            }
            let phase = response.phase();
            if let Some(snapshot) = &mut self.snapshot {
                for message in &mut snapshot.messages {
                    let phase = if detached
                        && message.id == id
                        && !message.completed
                        && phase == Some(ReplyPhase::FinalAnswer)
                    {
                        Some(ReplyPhase::Pending)
                    } else {
                        phase
                    };
                    if response.fragments.contains(&message.id) && message.phase != phase {
                        message.phase = phase;
                        snapshot.revision += 1;
                    }
                }
            }
        }
        if event["type"] == "message_delta"
            && let Some(output) = event["usage"]["output_tokens"].as_u64()
            && let Some((_, _, tokens)) = &mut self.claude.context
        {
            *tokens = output;
            if let Some((_, input, output)) = self.claude.context.as_ref() {
                self.context_usage(input.checked_add(*output), None);
            }
        }
        if event["type"] == "content_block_delta" {
            let thought = event["delta"]["type"] == "thinking_delta";
            let delta = if thought {
                event["delta"]["thinking"].as_str()
            } else {
                event["delta"]["text"].as_str()
            };
            if let Some(delta) = delta {
                let id = self.claude.stream_id.clone().unwrap_or_else(|| {
                    format!(
                        "{}:stream:{}",
                        self.turn_id.as_deref().unwrap_or_default(),
                        event["index"]
                    )
                });
                if self.claude.stream_can_prove_progress
                    && matches!(
                        event["delta"]["type"].as_str(),
                        Some("thinking_delta" | "text_delta")
                    )
                    && !delta.trim().is_empty()
                {
                    self.claude.stream_can_prove_progress = false;
                    self.claude_model_progress(Some(&id), false);
                }
                let (position, previous) = self.take_message(&id);
                let mut message = previous.unwrap_or(Message {
                    turn_settings: None,
                    turn_usage: None,
                    branch_point: None,
                    agent_source: None,
                    phase: self
                        .claude
                        .response_phases
                        .entry(id.clone())
                        .or_default()
                        .phase(),
                    delivery: Default::default(),
                    completed: false,
                    id,
                    role: MessageRole::Assistant,
                    timestamp_unix_ms: None,
                    timestamp_is_observed: false,
                    blocks: Vec::new(),
                });
                message.set_native_time(
                    self.claude
                        .stream_timestamp
                        .or_else(|| crate::activity::record_unix_ms(record)),
                );
                match message.blocks.last_mut() {
                    Some(MessageBlock::Text { text }) if !thought => text.push_str(delta),
                    Some(MessageBlock::Reasoning { text }) if thought => text.push_str(delta),
                    _ => message.blocks.push(if thought {
                        MessageBlock::Reasoning { text: delta.into() }
                    } else {
                        MessageBlock::Text { text: delta.into() }
                    }),
                }
                self.message_at(message, position);
            }
        }

        Ok(())
    }
    fn claude_model_progress(&mut self, before: Option<&str>, terminal: bool) {
        if self.claude.safety_stopped && !terminal {
            return;
        }
        if terminal {
            self.claude.safety_stopped = false;
            self.claude.result_is_terminal = false;
        }
        if std::mem::take(&mut self.claude.api_failed) && !self.claude.result_is_terminal {
            self.claude.result =
                terminal.then(|| (TurnOutcome::Completed, std::time::Instant::now()));
        }
        self.claude_settle_retry(Some(RuntimeRetry::Recovered));
        let current_failure = self.claude.failure_message_id.take();
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        let execution = snapshot
            .executions
            .current
            .as_ref()
            .filter(|activity| !activity.ended)
            .and_then(|activity| {
                snapshot.executions.records.iter().find(|record| {
                    record.id == activity.execution_id && record.kind == ExecutionKind::UserTurn
                })
            });
        let mut changed = false;
        for message in &mut snapshot.messages {
            if before == Some(&message.id) {
                break;
            }
            for block in &mut message.blocks {
                if let MessageBlock::RuntimeFailure { retry, .. } = block
                    && retry.is_none()
                    && (current_failure.as_ref() == Some(&message.id)
                        || execution.is_some_and(|record| record.message_ids.contains(&message.id)))
                {
                    *retry = Some(RuntimeRetry::Recovered);
                    changed = true;
                }
            }
        }
        if changed {
            snapshot.revision += 1;
        }
    }

    pub(super) fn claude_error(&mut self, blocks: Vec<MessageBlock>) {
        self.claude_error_with_failure(blocks, RuntimeFailureKind::Other);
    }

    pub(super) fn claude_error_with_failure(
        &mut self,
        blocks: Vec<MessageBlock>,
        failure: RuntimeFailureKind,
    ) {
        self.claude.stream_can_prove_progress = false;
        if self.compacting {
            let text = blocks
                .into_iter()
                .filter_map(|block| match block {
                    MessageBlock::Notice { text } | MessageBlock::Text { text } => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            self.claude_compaction_status(format!("上下文压缩失败：{text}"), true, None);
            return;
        }
        // The final error carries the cause; its retry card would repeat it.
        self.claude_settle_retry(None);
        let Some(turn) = &self.turn_id else { return };
        let id = self
            .claude
            .failure_message_id
            .get_or_insert_with(|| {
                let base = format!("{turn}:error");
                if let Some(snapshot) = &self.snapshot
                    && snapshot.messages.iter().any(|message| message.id == base)
                {
                    return format!("{base}:{}", snapshot.revision);
                }
                base
            })
            .clone();
        let (position, previous) = self.take_message(&id);
        let mut message = previous.unwrap_or(Message {
            id,
            role: MessageRole::System,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: Vec::new(),
            completed: true,
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
        });
        let mut details = std::mem::take(&mut message.blocks)
            .into_iter()
            .filter_map(|block| match block {
                MessageBlock::RuntimeFailure { detail, .. } => Some(detail),
                _ => None,
            })
            .collect::<Vec<_>>();
        for block in blocks {
            if let MessageBlock::Notice { text } | MessageBlock::Text { text } = block
                && !details
                    .iter()
                    .any(|detail| format!("\n{detail}\n").contains(&format!("\n{text}\n")))
            {
                details.push(text);
            }
        }
        if details.is_empty() {
            details.push("Claude Code 执行失败（上游未提供错误详情）。".into());
        }
        message.blocks = vec![MessageBlock::RuntimeFailure {
            failure,
            detail: details.join("\n"),
            retry: None,
        }];
        self.message_at(message, position);
    }
    fn claude_complete_call(&mut self, result: &MessageBlock) -> bool {
        let MessageBlock::Tool {
            tool_id: Some(id),
            state,
            output,
            conversation_id,
            ..
        } = result
        else {
            return false;
        };
        let Some(snapshot) = &mut self.snapshot else {
            return false;
        };
        if let Some(message) = snapshot.messages.iter().rev().find(|message| message.blocks.iter().any(|block| matches!(block, MessageBlock::Tool { tool_id: Some(call), .. } if call == id))) {
            self.data.retain(DataOwner::Message(message.id.clone()));
        }
        let call = snapshot
            .messages
            .iter_mut()
            .rev()
            .flat_map(|message| message.blocks.iter_mut())
            .find_map(|block| match block {
                MessageBlock::Tool {
                    tool_id: Some(call),
                    state,
                    output,
                    conversation_id,
                    ..
                } if call == id => Some((state, output, conversation_id)),
                _ => None,
            });
        let Some((call_state, call_output, call_conversation)) = call else {
            return false;
        };
        *call_state = state.clone();
        *call_output = output.clone();
        *call_conversation = conversation_id.clone();
        snapshot.revision += 1;
        self.sub_agents.extend(conversation_id.clone());
        true
    }
}
fn claude_model_response(record: &Value, message: &Value) -> bool {
    record["isSynthetic"] != true
        && record["is_synthetic"] != true
        && !message["model"]
            .as_str()
            .is_some_and(|model| model.starts_with('<'))
}
fn claude_plain_text(content: &Value) -> String {
    claude_blocks(content, None)
        .into_iter()
        .filter_map(|block| match block {
            MessageBlock::Text { text } => Some(text),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn claude_refused_message(record: &Value) -> bool {
    record["refused_message_id"].is_string() || record["refusedMessageId"].is_string()
}

pub(super) fn claude_refusal_blocks(record: &Value) -> Vec<MessageBlock> {
    let mut blocks = vec![MessageBlock::Notice {
        text: "Claude Code 响应被安全系统停止（refusal）。".into(),
    }];
    let text = claude_plain_text(&record["message"]["content"]);
    if !text.is_empty() {
        blocks.push(MessageBlock::Notice { text });
    }
    blocks
}

pub(super) fn claude_usage(usage: &Value) -> TurnUsage {
    let read = usage["cache_read_input_tokens"].as_u64();
    let write = usage["cache_creation_input_tokens"].as_u64();
    TurnUsage {
        input_tokens: claude_input_tokens(usage),
        cache_read_tokens: read,
        cache_write_tokens: write,
        output_tokens: usage["output_tokens"].as_u64(),
        reasoning_tokens: usage["output_tokens_details"]["thinking_tokens"]
            .as_u64()
            .filter(|tokens| *tokens > 0),
        ..TurnUsage::default()
    }
}

fn claude_input_tokens(usage: &Value) -> Option<u64> {
    usage["input_tokens"]
        .as_u64()?
        .checked_add(usage["cache_read_input_tokens"].as_u64()?)?
        .checked_add(usage["cache_creation_input_tokens"].as_u64()?)
}

fn claude_context(usage: &Value) -> Option<(u64, u64)> {
    Some((
        claude_input_tokens(usage)?,
        usage["output_tokens"].as_u64()?,
    ))
}

#[cfg(test)]
#[test]
fn messages_usage_adds_cache_creation_to_new_input() {
    let message = serde_json::json!({
        "type": "assistant", "message": {"id": "msg_fixture", "usage": {
            "input_tokens": 11, "cache_read_input_tokens": 480,
            "cache_creation_input_tokens": 90, "output_tokens": 7
        }}
    });
    let usage = claude_usage(&message["message"]["usage"]);
    assert_eq!(usage.inclusive_input(), Some(581));
    assert_eq!(usage.known_cache_read(), Some(480));
    assert_eq!(usage.output_tokens, Some(7));
}
