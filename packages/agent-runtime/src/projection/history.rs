use super::*;
use velune_conversation::{ExecutionMembership, ExecutionRecord, Executions};

pub(crate) fn validate_pi_executions(frame: &Value) -> Result<(), &'static str> {
    if let Some(ranges) = frame.get("executionRanges")
        && frame["messages"]
            .as_array()
            .and_then(|messages| PiExecution::read(ranges, messages))
            .is_none()
    {
        return Err("Pi 原生执行边界与消息不一致");
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct PiExecution {
    start: usize,
    end: usize,
    kind: ExecutionKind,
    reason: Option<String>,
    through: Option<String>,
}

impl PiExecution {
    /// Offsets address SDK messages, before tool results are folded into calls
    /// or private extension rows are omitted. Never grant a cut from a fragment.
    fn read(ranges: &Value, messages: &[Value]) -> Option<Vec<Self>> {
        let ranges: Vec<Self> = serde::Deserialize::deserialize(ranges).ok()?;
        let mut next = 0;
        for range in &ranges {
            if range.start != next || range.start >= range.end || range.end > messages.len() {
                return None;
            }
            let users = messages[range.start..range.end]
                .iter()
                .any(|row| row["role"] == "user");
            if (range.kind == ExecutionKind::UserTurn) != users
                || range
                    .reason
                    .as_deref()
                    .is_some_and(|r| pi_terminal_outcome(r).is_none())
                || range
                    .through
                    .as_deref()
                    .is_some_and(|id| id.is_empty() || !users || range.reason.is_none())
            {
                return None;
            }
            next = range.end;
        }
        (next == messages.len()).then_some(ranges)
    }

    fn outcome_at(&self, index: usize) -> Option<TurnOutcome> {
        if (self.start..self.end).contains(&index) {
            self.reason.as_deref().and_then(pi_terminal_outcome)
        } else {
            None
        }
    }

    fn project(&self, messages: &[Value], projected: &[Message], executions: &mut Executions) {
        let Some(first) = projected.first() else {
            return;
        };
        let outcome = self.reason.as_deref().and_then(pi_terminal_outcome);
        // An invisible/invalid input must not transfer its endpoint to an earlier one.
        let complete = messages[self.start..self.end]
            .iter()
            .filter(|m| m["role"] == "user")
            .count()
            == projected
                .iter()
                .filter(|m| m.role == MessageRole::User)
                .count();
        executions.records.push(ExecutionRecord {
            id: format!("pi-history-{}", first.id),
            kind: self.kind,
            message_ids: projected.iter().map(|m| m.id.clone()).collect(),
            outcome: if complete { outcome } else { None },
            membership: if complete {
                ExecutionMembership::Native
            } else {
                ExecutionMembership::Partial
            },
            replay_through: if complete { self.through.clone() } else { None },
            runs: Vec::new(),
        });
    }
}

impl PiProjection {
    pub(crate) fn update_sub_agents(
        &mut self,
        execution: &ExecutionTarget,
        records: &Value,
        overwrite: bool,
    ) {
        if let Some(snapshot) = &mut self.snapshot
            && merge_sub_agents(execution, snapshot, records, overwrite)
        {
            snapshot.revision = snapshot.revision.saturating_add(1);
        }
    }

    pub fn replace_history(&mut self, response: &Value) {
        self.replace_history_at(&ExecutionTarget::Local, response);
    }

    pub fn replace_history_at(&mut self, execution: &ExecutionTarget, response: &Value) {
        if self.lifecycle == Lifecycle::Closed {
            return;
        }
        let Some(mut snapshot) = self.snapshot.take() else {
            return;
        };
        let messages = response["data"]["messages"]
            .as_array()
            .or_else(|| response["messages"].as_array());
        let Some(messages) = messages else {
            self.snapshot = Some(snapshot);
            return;
        };
        let ranges = PiExecution::read(&response["executionRanges"], messages);
        if ranges.is_none() && !response["executionRanges"].is_null() {
            self.snapshot = Some(snapshot);
            return;
        }
        let last_outcome = messages
            .iter()
            .rposition(|m| {
                matches!(
                    m["role"].as_str(),
                    Some("user" | "assistant" | "toolResult")
                )
            })
            .and_then(|i| match &ranges {
                Some(ranges) => ranges.iter().rev().find_map(|work| work.outcome_at(i)),
                None => pi_outcome(&messages[i]),
            });
        snapshot.follow_up.can_resume = matches!(
            last_outcome,
            Some(TurnOutcome::Cancelled | TurnOutcome::Failed)
        );
        self.usage_before_failed_reply = None;
        merge_sub_agents(execution, &mut snapshot, &response["subAgents"], true);
        let mut projected: Vec<Message> = Vec::new();
        let mut work_notification_ids = Vec::new();
        let mut cost = 0.0;
        let mut executions = Executions::default();
        let mut turn = None;
        let mut legacy_model = false;
        let mut ranges_iter = ranges.iter().flatten();
        let mut range = ranges_iter.next();
        let mut work_start = 0;
        for (index, message) in messages.iter().enumerate() {
            let work_notification = is_work_notification(message);
            if message["role"] == "toolResult" {
                apply_tool_result(&mut projected, message, message["id"].as_str());
            } else if let Some(mut projected_message) =
                message_from_pi(message, format!("message-{index}"))
            {
                if projected_message.role == MessageRole::User {
                    let settings = &message["turnSettings"];
                    legacy_model = !settings.is_object();
                    projected_message.turn_settings = Some(pi_history_settings(settings));
                    turn = Some(projected.len());
                }
                if work_notification {
                    work_notification_ids.push(projected_message.id.clone());
                }
                projected.push(projected_message);
            }
            if legacy_model
                && message["role"] == "assistant"
                && let Some(model) = message["model"].as_str().filter(|model| !model.is_empty())
                && let Some(settings) =
                    turn.and_then(|index| projected[index].turn_settings.as_mut())
                && settings.model.is_none()
            {
                settings.model = Some(model.to_owned());
                settings.model_provider = message["provider"].as_str().map(str::to_owned);
                settings.model_selection = pi_native_history_model(&message["provider"], model);
            }
            if message["role"] == "assistant" {
                cost += message["usage"]["cost"]["total"].as_f64().unwrap_or(0.0);
            }
            if message["role"] == "assistant"
                && let Some(index) = turn
                && message["usage"].is_object()
            {
                let mut usage = pi_usage(&message["usage"]);
                usage.session_cost_micro_usd = crate::conversation::micro_usd(cost);
                add_usage(&mut projected[index].turn_usage, usage);
            }
            if let Some(work) = range
                && index + 1 == work.end
            {
                work.project(messages, &projected[work_start..], &mut executions);
                work_start = projected.len();
                range = ranges_iter.next();
                turn = None;
                legacy_model = false;
            }
        }
        let mut confirmed: std::collections::BTreeSet<_> = snapshot
            .message_identity_confirmations
            .iter()
            .map(|confirmation| confirmation.previous_id.clone())
            .collect();
        if let Some(confirmations) = response["identityConfirmations"].as_array() {
            for confirmation in confirmations {
                let confirmation = serde_json::from_value::<
                    crate::conversation::MessageIdentityConfirmation,
                >(confirmation.clone())
                .expect("Pi client validates identity confirmations at the RPC boundary");
                if confirmed.insert(confirmation.previous_id.clone()) {
                    snapshot.message_identity_confirmations.push(confirmation);
                }
            }
        }
        let native_ids: std::collections::BTreeSet<_> = projected
            .iter()
            .map(|message| message.id.as_str())
            .collect();
        snapshot
            .message_identity_confirmations
            .retain(|confirmation| native_ids.contains(confirmation.current_id.as_str()));
        // An end event can supply the exact entry before a cold read that has
        // no live confirmations. Confirm only when that entry is present.
        for (previous_id, native_id) in &self.pending_compactions {
            if let Some(current_id) = native_id
                .as_ref()
                .filter(|id| native_ids.contains(id.as_str()))
                && confirmed.insert(previous_id.clone())
            {
                snapshot.message_identity_confirmations.push(
                    crate::conversation::MessageIdentityConfirmation {
                        previous_id: previous_id.clone(),
                        current_id: current_id.clone(),
                    },
                );
            }
        }
        // The native history owns row order and content. A live row may have
        // observation time or metadata missing from the recovered representation.
        let mut prior: std::collections::HashMap<_, _> = snapshot
            .messages
            .iter()
            .map(|message| (message.id.as_str(), message))
            .collect();
        for confirmation in &snapshot.message_identity_confirmations {
            if let Some(message) = prior.get(confirmation.previous_id.as_str()).copied() {
                prior
                    .entry(confirmation.current_id.as_str())
                    .or_insert(message);
            }
        }
        for message in &mut projected {
            if let Some(previous) = prior.get(message.id.as_str()) {
                message.inherit_metadata(previous);
            }
        }
        self.retain_pending_compactions(&snapshot, &mut projected, &mut executions);
        self.history_synchronized = !self.pending_compactions.values().any(Option::is_some);
        if ranges.is_some() {
            snapshot.executions = executions;
        } else {
            snapshot
                .executions
                .confirm(&snapshot.message_identity_confirmations);
            snapshot.executions.retain(&projected);
            for work in &mut snapshot.executions.records {
                work.replay_through = None;
            }
            infer_unclaimed(&mut snapshot.executions, messages, &projected);
        }
        snapshot.messages = projected;
        snapshot.work_notification_ids = work_notification_ids;
        if let Some(ids) = response["retainedReplyIds"]
            .as_array()
            .or_else(|| response["data"]["retainedReplyIds"].as_array())
        {
            snapshot.retained_reply_ids = ids
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        for confirmation in &snapshot.message_identity_confirmations {
            for id in &mut snapshot.retained_reply_ids {
                if *id == confirmation.previous_id {
                    *id = confirmation.current_id.clone();
                }
            }
        }
        snapshot
            .retained_reply_ids
            .retain(|id| snapshot.messages.iter().any(|message| message.id == *id));
        let amended_user = self.previous_latest_user.as_deref().filter(|_| {
            !snapshot.messages.iter().any(|message| {
                message.role == MessageRole::User && !self.previous_ids.contains(&message.id)
            }) && snapshot.messages.iter().any(|message| {
                message.role == MessageRole::Assistant && !self.previous_ids.contains(&message.id)
            })
        });
        snapshot.messages.retain(|message| {
            !self.previous_ids.contains(&message.id) || amended_user == Some(message.id.as_str())
        });
        snapshot
            .work_notification_ids
            .retain(|id| !self.previous_ids.contains(id));
        if let Some(version) = response.get("contentVersion") {
            snapshot.conversation.content_version =
                serde_json::from_value(version.clone()).unwrap_or_default();
        }
        refresh_title(&mut snapshot);
        snapshot.revision = snapshot.revision.saturating_add(1);
        self.snapshot = Some(snapshot);
    }

    fn retain_pending_compactions(
        &mut self,
        snapshot: &ConversationSnapshot,
        projected: &mut Vec<Message>,
        executions: &mut Executions,
    ) {
        // Only an explicit native confirmation can retire a live operation.
        for confirmation in &snapshot.message_identity_confirmations {
            if self
                .pending_compactions
                .remove(&confirmation.previous_id)
                .is_some()
                && self.active_compaction_id.as_ref() == Some(&confirmation.previous_id)
            {
                self.active_compaction_id = Some(confirmation.current_id.clone());
            }
        }
        retain_local_messages(
            &snapshot.messages,
            projected,
            &snapshot.message_identity_confirmations,
            &self.pending_compactions,
        );
        if self.pending_compactions.is_empty() && self.active_compaction_id.is_none() {
            return;
        }
        let positions: std::collections::HashMap<_, _> = projected
            .iter()
            .enumerate()
            .map(|(position, message)| (message.id.as_str(), position))
            .collect();
        let mut previous = snapshot.executions.clone();
        previous.confirm(&snapshot.message_identity_confirmations);
        for mut record in previous.records {
            let pending: Vec<_> = record
                .message_ids
                .iter()
                .filter(|id| self.pending_compactions.contains_key(*id))
                .cloned()
                .collect();
            if pending.is_empty()
                && !self
                    .active_compaction_id
                    .as_ref()
                    .is_some_and(|id| record.message_ids.contains(id))
            {
                continue;
            }
            let native = executions.records.iter_mut().find(|native| {
                native
                    .message_ids
                    .iter()
                    .any(|id| record.message_ids.contains(id))
            });
            let previous_execution_id = record.id.clone();
            let execution_id = if let Some(native) = native {
                if !pending.is_empty() {
                    native.message_ids.extend(pending);
                    native
                        .message_ids
                        .sort_by_key(|id| positions.get(id.as_str()).copied());
                }
                native.id.clone()
            } else if !pending.is_empty() {
                record.message_ids = pending;
                let id = record.id.clone();
                executions.records.push(record);
                id
            } else {
                continue;
            };
            if let Some(current) = previous
                .current
                .as_ref()
                .filter(|current| !current.ended && current.execution_id == previous_execution_id)
            {
                let mut current = current.clone();
                current.execution_id = execution_id;
                executions.current = Some(current);
            }
        }
        executions.records.sort_by_key(|record| {
            record
                .message_ids
                .first()
                .and_then(|id| positions.get(id.as_str()))
                .copied()
        });
    }

    pub fn set_conversation(&mut self, conversation: ConversationSummary) {
        if let Some(snapshot) = self.snapshot.as_mut() {
            if snapshot.conversation.id != conversation.id {
                snapshot.sub_agents.clear();
            }
            snapshot.conversation = conversation;
            snapshot.revision = snapshot.revision.saturating_add(1);
        }
    }
}

// Plain message lists have no journal evidence or replay authority.
fn infer_unclaimed(executions: &mut Executions, messages: &[Value], projected: &[Message]) {
    let mut unclaimed: std::collections::BTreeSet<_> = projected
        .iter()
        .map(|message| message.id.as_str())
        .collect();
    for id in executions.records.iter().flat_map(|r| &r.message_ids) {
        unclaimed.remove(id.as_str());
    }
    let mut ids = Vec::new();
    for (index, native) in messages.iter().enumerate() {
        if let Some(id) = native["id"].as_str().filter(|id| unclaimed.remove(*id)) {
            ids.push(id.to_owned());
        }
        if let Some(outcome) = pi_outcome(native)
            && !ids.is_empty()
        {
            executions.history(
                format!("pi-history-{index}"),
                ExecutionKind::UserTurn,
                std::mem::take(&mut ids),
                Some(outcome),
            );
        }
    }
}

fn pi_history_settings(settings: &Value) -> TurnSettings {
    let mut result = TurnSettings {
        effort: settings["effort"]
            .as_str()
            .filter(|level| crate::client::PI_THINKING_LEVELS.contains(level))
            .map(str::to_owned),
        ..Default::default()
    };
    let model = &settings["model"];
    result.model_provider = model["provider"].as_str().map(str::to_owned);
    if model["provider"] == "velune"
        && let Some(key) = settings["route"]["modelRecordKey"]
            .as_str()
            .filter(|key| !key.is_empty())
        && let Some(physical) = settings["route"]["modelId"]
            .as_str()
            .filter(|id| !id.is_empty())
    {
        result.model = Some(physical.to_owned());
        result.model_selection = Some(ModelSelection::Managed {
            model_record_key: key.to_owned(),
        });
    } else if let Some(id) = model["modelId"].as_str().filter(|id| !id.is_empty()) {
        result.model = Some(id.to_owned());
        result.model_selection = pi_native_history_model(&model["provider"], id);
    }
    result
}

fn pi_native_history_model(provider: &Value, model_id: &str) -> Option<ModelSelection> {
    let provider = provider.as_str().filter(|provider| {
        !provider.is_empty() && !matches!(*provider, "velune" | "velune-gateway")
    })?;
    Some(ModelSelection::Native {
        provider_id: Some(provider.to_owned()),
        model_id: model_id.to_owned(),
    })
}

pub(super) fn message_from_pi(message: &Value, fallback_id: String) -> Option<Message> {
    if is_custom_message(message) && message["display"] == false {
        return None;
    }
    let role = match message["role"].as_str()? {
        "user" => MessageRole::User,
        "assistant" => MessageRole::Assistant,
        "toolResult" => MessageRole::Tool,
        "custom" | "hookMessage" | "bashExecution" => MessageRole::Client,
        _ => MessageRole::System,
    };
    let id = message["id"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or(fallback_id);
    let mut blocks = Vec::new();
    match message["role"].as_str() {
        Some("compactionSummary" | "branchSummary") => {
            let title = if message["role"] == "branchSummary" {
                "分支摘要"
            } else {
                "上下文已压缩"
            };
            let summary = message["summary"]
                .as_str()
                .filter(|summary| !summary.trim().is_empty());
            blocks.push(MessageBlock::ContextCompaction {
                text: summary
                    .map_or_else(|| title.into(), |summary| format!("{title}\n\n{summary}")),
            });
        }
        Some("compactionStatus") => {
            let text = match message["status"].as_str() {
                Some("cancelled") => "上下文压缩已取消".into(),
                Some("failed") => format!(
                    "上下文压缩失败：{}",
                    crate::conversation::sanitize_upstream_failure_text(
                        message["errorMessage"]
                            .as_str()
                            .unwrap_or("运行时未提供原因")
                    )
                ),
                _ => "上下文未压缩".into(),
            };
            blocks.push(MessageBlock::ContextCompaction { text });
        }
        Some("bashExecution") => {
            let command = message["command"].as_str().unwrap_or_default();
            blocks.push(MessageBlock::Tool {
                interrupted: message["cancelled"] == true,
                activity: None,
                tool_id: None,
                title: format!("本地命令：{command}"),
                state: if message["cancelled"] == true
                    || message["exitCode"].as_i64().is_some_and(|code| code != 0)
                {
                    ToolState::Failed
                } else {
                    ToolState::Completed
                },
                output: Some(message["output"].as_str().unwrap_or_default().into()),
                conversation_id: None,
            });
            if message["cancelled"] == true {
                blocks.push(MessageBlock::Notice {
                    text: "命令已取消".into(),
                });
            } else if let Some(code) = message["exitCode"].as_i64() {
                blocks.push(MessageBlock::Notice {
                    text: format!("退出码：{code}"),
                });
            }
            if message["truncated"] == true {
                let text = message["fullOutputPath"]
                    .as_str()
                    .filter(|path| !path.is_empty())
                    .map_or_else(
                        || "输出已截断".into(),
                        |path| format!("输出已截断；完整输出：{path}"),
                    );
                blocks.push(MessageBlock::Notice { text });
            }
            if message["excludeFromContext"] == true {
                blocks.push(MessageBlock::Notice {
                    text: "未加入模型上下文".into(),
                });
            }
        }
        _ => {}
    }
    if let Some(content) = message["content"].as_array() {
        for block in content {
            match block["type"].as_str().unwrap_or_default() {
                "text"
                    if block["text"]
                        .as_str()
                        .is_some_and(|text| !text.trim().is_empty()) =>
                {
                    blocks.push(MessageBlock::Text {
                        text: block["text"].as_str().unwrap_or_default().into(),
                    })
                }
                "thinking"
                    if block["thinking"]
                        .as_str()
                        .is_some_and(|text| !text.trim().is_empty()) =>
                {
                    blocks.push(MessageBlock::Reasoning {
                        text: block["thinking"].as_str().unwrap_or_default().into(),
                    })
                }
                "toolCall" => blocks.push(MessageBlock::Tool {
                    interrupted: false,
                    activity: Some(crate::conversation::ToolActivity::named(
                        block["name"].as_str().unwrap_or_default(),
                        &block["arguments"],
                    )),
                    tool_id: block["id"].as_str().map(str::to_owned),
                    title: crate::conversation::ToolActivity::command_title(
                        block["name"].as_str().unwrap_or("工具"),
                        &block["arguments"],
                    )
                    .into(),
                    state: ToolState::Pending,
                    output: None,
                    conversation_id: None,
                }),
                "image" => blocks.push(match block["data"].as_str() {
                    Some(data) => MessageBlock::Image {
                        media_type: block["mimeType"].as_str().map(str::to_owned),
                        source: crate::conversation::ImageSource::Data { data: data.into() },
                    },
                    None => MessageBlock::Notice {
                        text: "图片".into(),
                    },
                }),
                _ => {}
            }
        }
    } else if let Some(text) = message["content"]
        .as_str()
        .filter(|text| !text.trim().is_empty())
    {
        blocks.push(MessageBlock::Text { text: text.into() });
    }
    let error = message["errorMessage"]
        .as_str()
        .filter(|error| !error.trim().is_empty());
    if pi_outcome(message) == Some(TurnOutcome::Failed) {
        let detail = crate::conversation::sanitize_upstream_failure_text(error.unwrap_or(
            if message["stopReason"] == "length" {
                "Pi 回复达到输出上限，回答尚未完成。"
            } else {
                "Pi 请求失败（上游未提供错误详情）。"
            },
        ));
        let failure = if message["stopReason"] == "length" {
            crate::conversation::RuntimeFailureKind::InputTooLarge
        } else {
            crate::conversation::classify_upstream_failure_text(&detail)
        };
        // A provider can return useful text before the stream fails or reaches
        // its limit. Keep that suffix readable as a partial answer.
        let suffix = blocks
            .iter()
            .rposition(|block| !matches!(block, MessageBlock::Text { .. }))
            .map_or(0, |index| index + 1);
        blocks.insert(
            suffix,
            MessageBlock::RuntimeFailure {
                failure,
                detail,
                retry: None,
            },
        );
    } else if let Some(error) = error {
        blocks.push(MessageBlock::Notice { text: error.into() });
    }
    if is_background_task_notification(message) {
        blocks = blocks
            .into_iter()
            .map(|block| match block {
                MessageBlock::Text { text } => MessageBlock::Notice { text },
                block => block,
            })
            .collect();
    }
    (!blocks.is_empty()).then(|| Message {
        turn_settings: None,
        turn_usage: None,
        branch_point: None,
        agent_source: None,
        phase: None,
        delivery: Default::default(),
        completed: true,
        id,
        role,
        timestamp_unix_ms: message["timestamp"].as_i64(),
        timestamp_is_observed: false,
        blocks,
    })
}
