use super::*;

impl ActiveTurnTracker {
    fn close_open_activities(&mut self, ended_at_ms: i64, outcome: Option<TurnOutcome>) {
        for (id, (start, label)) in std::mem::take(&mut self.open_human_waits) {
            if matches!(outcome, Some(TurnOutcome::Cancelled)) {
                self.push_activity(
                    "humanWait",
                    &label,
                    "cancelled",
                    start,
                    Some(ended_at_ms),
                    Some(id),
                );
            } else {
                self.human_wait_intervals.push([start, ended_at_ms]);
                self.push_activity(
                    "humanWait",
                    &label,
                    "ended",
                    start,
                    Some(ended_at_ms),
                    Some(id),
                );
            }
        }
        let open_tool_status = if matches!(outcome, Some(TurnOutcome::Cancelled)) {
            "cancelled"
        } else {
            "unfinished"
        };
        for (key, (start, label)) in std::mem::take(&mut self.open_tools) {
            self.completed_tools.insert(key.clone());
            self.push_activity("tool", &label, open_tool_status, start, None, Some(key));
        }
    }
}

impl CoreRuntime {
    fn merge_turn_settings(
        &self,
        tracker: &mut ActiveTurnTracker,
        settings: &velune_conversation::TurnSettings,
    ) {
        if let Some(selection) = &settings.model_selection {
            let (src, key, label) = self.describe_selection(&tracker.runtime_id, Some(selection));
            if src != "unknown" || tracker.model_source == "unknown" {
                tracker.model_source = src;
            }
            if key.is_some() {
                tracker.model_record_key = key;
            }
            if label.is_some() {
                tracker.model_label = label;
            }
        } else if let Some(model) = &settings.model {
            let resolved = self.resolve_pi_or_display_model(&tracker.runtime_id, model);
            if let Some((src, key, label)) = resolved {
                if src != "unknown" || tracker.model_source == "unknown" {
                    tracker.model_source = src;
                }
                if key.is_some() {
                    tracker.model_record_key = key;
                }
                tracker.model_label = Some(label);
            } else {
                tracker.model_label = Some(model.clone());
            }
        }
        if settings.effort.is_some() {
            tracker.effort = settings.effort.clone();
        }
        if settings.permission_mode.is_some() {
            tracker.permission_mode = settings.permission_mode.clone();
        }
    }

    pub(in crate::local) fn finish_turn_analytics(
        &mut self,
        activity_id: Option<&str>,
        execution_id: Option<&str>,
        outcome: Option<TurnOutcome>,
    ) {
        let Some(mut tracker) = self.session.turn_analytics.take() else {
            self.sync_runner_analytics_context();
            return;
        };
        self.sync_runner_analytics_context();

        let projected = self.session.projected().cloned();
        if !tracker.dispatched {
            let new_activity =
                activity_id.is_some_and(|id| tracker.initial_activity_id.as_deref() != Some(id));
            if !new_activity {
                return;
            }
            tracker.dispatched = true;
        }

        let ended_at_ms = unix_ms_now().max(tracker.started_at_ms);
        tracker.close_open_activities(ended_at_ms, outcome);

        if let Some(id) = self.session.conversation_id()
            && !id.is_empty()
        {
            tracker.conversation_id = sanitize_conversation_id(id);
        }
        if tracker.conversation_id.is_empty()
            && let Some(view) = projected.as_ref()
        {
            tracker.conversation_id = sanitize_conversation_id(&view.conversation.id);
        }

        let mut tool_call_count: u32 = 0;
        let mut tool_failed_count: u32 = 0;
        let mut compaction_count: u32 = 0;
        let mut runtime_failure_count: u32 = tracker.observed_transient_failure_count;
        let mut runtime_retry_count: u32 = tracker.observed_transient_retry_count;
        let mut sub_agent_ids = BTreeSet::<String>::new();
        let mut harness_input_tokens: Option<u64> = None;
        let mut harness_output_tokens: Option<u64> = None;
        let mut harness_cache_read_tokens: Option<u64> = None;
        let mut harness_cache_write_tokens: Option<u64> = None;
        let mut harness_reasoning_tokens: Option<u64> = None;
        let mut harness_context = None;
        let mut harness_session_cost_micro_usd: Option<u64> = None;

        if let Some(view) = projected.as_ref() {
            let record = execution_id
                .and_then(|eid| view.executions.records.iter().find(|r| r.id == eid))
                .or_else(|| {
                    view.executions.current.as_ref().and_then(|a| {
                        view.executions
                            .records
                            .iter()
                            .find(|r| r.id == a.execution_id)
                    })
                });
            let message_ids: BTreeSet<&str> = record
                .map(|r| r.message_ids.iter().map(String::as_str).collect())
                .unwrap_or_default();

            for message in &view.messages {
                if !message_ids.contains(message.id.as_str())
                    || tracker.baseline_message_ids.contains(&message.id)
                {
                    continue;
                }
                if let Some(settings) = &message.turn_settings {
                    self.merge_turn_settings(&mut tracker, settings);
                }
                if let Some(usage) = &message.turn_usage {
                    add_opt(&mut harness_input_tokens, usage.input_tokens);
                    add_opt(&mut harness_output_tokens, usage.output_tokens);
                    add_opt(&mut harness_cache_read_tokens, usage.cache_read_tokens);
                    add_opt(&mut harness_cache_write_tokens, usage.cache_write_tokens);
                    add_opt(&mut harness_reasoning_tokens, usage.reasoning_tokens);
                    if let Some(tokens) = usage.context_tokens {
                        harness_context = Some((tokens, usage.context_window));
                    }
                    if usage.session_cost_micro_usd.is_some() {
                        harness_session_cost_micro_usd = usage.session_cost_micro_usd;
                    }
                }
                let msg_ts = message.timestamp_unix_ms.unwrap_or(ended_at_ms);
                for (block_idx, block) in message.blocks.iter().enumerate() {
                    match block {
                        MessageBlock::Tool {
                            tool_id,
                            title,
                            state,
                            conversation_id,
                            output,
                            ..
                        } => {
                            tool_call_count = tool_call_count.saturating_add(1);
                            if *state == ToolState::Failed {
                                tool_failed_count = tool_failed_count.saturating_add(1);
                            }
                            if let Some(child) = conversation_id {
                                sub_agent_ids.insert(sanitize_conversation_id(child));
                            }
                            let key = tool_id
                                .clone()
                                .unwrap_or_else(|| format!("{}:{block_idx}", message.id));
                            if !tracker.completed_tools.contains(&key) {
                                let status = match state {
                                    ToolState::Pending => "pending",
                                    ToolState::Running => "running",
                                    ToolState::Completed => "completed",
                                    ToolState::Failed => "failed",
                                };
                                tracker.push_activity(
                                    "tool",
                                    &sanitize_tool_label(title),
                                    status,
                                    msg_ts,
                                    None,
                                    Some(key.clone()),
                                );
                            }
                            if let Some(output) = output {
                                let reference = sanitize_reference_id(&key);
                                if let Some(activity) =
                                    tracker.activities.iter_mut().rev().find(|row| {
                                        row.kind == "tool"
                                            && row.reference_id.as_ref() == Some(&reference)
                                    })
                                {
                                    activity.output_bytes = Some(output.len() as u64);
                                }
                            }
                        }
                        MessageBlock::ContextCompaction { text } => {
                            let status = compaction_status(text);
                            if status == "completed" {
                                compaction_count = compaction_count.saturating_add(1);
                            }
                            tracker.push_activity(
                                "compaction",
                                "上下文压缩",
                                status,
                                msg_ts,
                                None,
                                None,
                            );
                        }
                        MessageBlock::RuntimeFailure { failure, retry, .. } => {
                            let retry_key = format!("{}:{block_idx}", message.id);
                            if !tracker.seen_retry_failures.insert(retry_key) {
                                continue;
                            }
                            runtime_failure_count = runtime_failure_count.saturating_add(1);
                            if retry.is_some() {
                                runtime_retry_count = runtime_retry_count.saturating_add(1);
                            }
                            let status = if retry.is_some() {
                                if matches!(outcome, Some(TurnOutcome::Completed)) {
                                    "recovered"
                                } else {
                                    "retrying"
                                }
                            } else {
                                "failed"
                            };
                            tracker.push_activity(
                                "runtimeFailure",
                                failure_label(*failure),
                                status,
                                msg_ts,
                                None,
                                None,
                            );
                        }
                        _ => {}
                    }
                }
            }
        }

        let outcome_str = match outcome {
            Some(TurnOutcome::Completed) => "completed",
            Some(TurnOutcome::Failed) => "failed",
            Some(TurnOutcome::Cancelled) => "cancelled",
            None => "unknown",
        };
        let end_label = match outcome {
            Some(TurnOutcome::Completed) => "轮次完成",
            Some(TurnOutcome::Failed) => "轮次失败",
            Some(TurnOutcome::Cancelled) => "轮次取消",
            None => "轮次结束（状态未知）",
        };
        tracker.push_terminal_turn_end(end_label, outcome_str, ended_at_ms);

        let wall_duration_ms =
            u64::try_from(ended_at_ms.saturating_sub(tracker.started_at_ms)).unwrap_or(0);
        let human_wait_ms = merge_intervals(
            &tracker.human_wait_intervals,
            tracker.started_at_ms,
            ended_at_ms,
        );
        let observed_tool_active_ms = (!tracker.tool_intervals.is_empty())
            .then(|| merge_intervals(&tracker.tool_intervals, tracker.started_at_ms, ended_at_ms));
        let human_wait_intervals_json =
            serde_json::to_string(&tracker.human_wait_intervals).unwrap_or_else(|_| "[]".into());
        let tool_intervals_json =
            serde_json::to_string(&tracker.tool_intervals).unwrap_or_else(|_| "[]".into());
        let execution_kind = match tracker.execution_kind {
            ExecutionKind::UserTurn => "userTurn",
            ExecutionKind::Independent => "independent",
            ExecutionKind::ContextMaintenance => "contextMaintenance",
        };
        let resolved_activity_id = activity_id
            .map(str::to_owned)
            .unwrap_or_else(|| tracker.turn_id.clone());
        let resolved_execution_id = execution_id
            .map(str::to_owned)
            .unwrap_or_else(|| resolved_activity_id.clone());

        let (harness_context_tokens, mut harness_context_window) =
            harness_context.map_or((None, None), |(tokens, window)| (Some(tokens), window));
        if harness_context_window.is_none()
            && tracker.model_source == "managed"
            && let Some(key) = tracker.model_record_key.as_deref()
        {
            harness_context_window = self.configured_model_context_window(&tracker.runtime_id, key);
        }

        if tracker.project_id.is_empty() {
            tracker.project_id = self.current_analytics_project();
        }
        self.analytics.record_turn(TurnAnalyticsRecord {
            turn: TurnRow {
                turn_id: tracker.turn_id,
                activity_id: resolved_activity_id,
                execution_id: resolved_execution_id,
                conversation_id: tracker.conversation_id,
                runtime_id: tracker.runtime_id,
                runtime_name: tracker.runtime_name,
                runtime_kind: tracker.runtime_kind,
                execution_location: tracker.execution_location,
                execution_kind: execution_kind.to_owned(),
                model_source: tracker.model_source,
                model_record_key: tracker.model_record_key,
                model_label: tracker.model_label,
                effort: tracker.effort,
                permission_mode: tracker.permission_mode,
                started_at_ms: tracker.started_at_ms,
                ended_at_ms,
                wall_duration_ms,
                human_wait_ms,
                observed_tool_active_ms,
                human_wait_intervals_json,
                tool_intervals_json,
                outcome: outcome_str.to_owned(),
                tool_call_count,
                tool_failed_count,
                compaction_count,
                runtime_failure_count,
                runtime_retry_count,
                sub_agent_count: sub_agent_ids.len() as u32,
                background_task_count: (tracker
                    .seen_background_conversations
                    .len()
                    .saturating_sub(tracker.initial_background_conversations)
                    as u32)
                    .saturating_add(
                        tracker
                            .max_unnamed_background_tasks
                            .saturating_sub(tracker.initial_unnamed_background_tasks),
                    ),
                harness_input_tokens,
                harness_output_tokens,
                harness_cache_read_tokens,
                harness_cache_write_tokens,
                harness_reasoning_tokens,
                harness_context_tokens,
                harness_context_window,
                harness_session_cost_micro_usd,
                gateway_correlation_gap: tracker.gateway_correlation_gap,
                project_id: Some(tracker.project_id),
            },
            activities: tracker.activities,
        });
    }

    pub(super) fn describe_selection(
        &self,
        runtime_id: &str,
        selection: Option<&crate::ModelSelection>,
    ) -> (String, Option<String>, Option<String>) {
        match selection {
            Some(crate::ModelSelection::Managed { model_record_key }) => (
                "managed".to_owned(),
                Some(model_record_key.clone()),
                self.turn_model_name(
                    runtime_id,
                    &crate::ModelSelection::Managed {
                        model_record_key: model_record_key.clone(),
                    },
                )
                .or_else(|| Some(model_record_key.clone())),
            ),
            Some(crate::ModelSelection::Native { model_id, .. }) => (
                "native".to_owned(),
                None,
                self.turn_model_name(
                    runtime_id,
                    &crate::ModelSelection::Native {
                        provider_id: None,
                        model_id: model_id.clone(),
                    },
                )
                .or_else(|| Some(model_id.clone())),
            ),
            None => ("unknown".to_owned(), None, None),
        }
    }
}

fn add_opt(target: &mut Option<u64>, value: Option<u64>) {
    if let Some(v) = value {
        *target = Some(target.unwrap_or(0).saturating_add(v));
    }
}

pub(super) fn merge_intervals(intervals: &[[i64; 2]], clamp_start: i64, clamp_end: i64) -> u64 {
    let mut clamped: Vec<(i64, i64)> = intervals
        .iter()
        .filter_map(|&[s, e]| {
            let s = s.max(clamp_start);
            let e = e.min(clamp_end);
            (s < e).then_some((s, e))
        })
        .collect();
    if clamped.is_empty() {
        return 0;
    }
    clamped.sort_unstable_by_key(|&(s, _)| s);
    let mut total: u64 = 0;
    let (mut cur_s, mut cur_e) = clamped[0];
    for (s, e) in clamped.into_iter().skip(1) {
        if s <= cur_e {
            cur_e = cur_e.max(e);
        } else {
            total = total.saturating_add(u64::try_from(cur_e.saturating_sub(cur_s)).unwrap_or(0));
            cur_s = s;
            cur_e = e;
        }
    }
    total.saturating_add(u64::try_from(cur_e.saturating_sub(cur_s)).unwrap_or(0))
}
