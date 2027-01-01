use super::*;

mod settlement;
#[cfg(test)]
use settlement::merge_intervals;

mod labels;
use crate::analytics::{TurnActivityRecord, TurnAnalyticsRecord, TurnRow};
pub(super) use labels::sanitize_conversation_id;
use labels::{
    compaction_status, failure_label, sanitize_reference_id, sanitize_tool_label, truncate_label,
};
use std::collections::{BTreeMap, BTreeSet};
use velune_conversation::{
    ExecutionKind, MessageBlock, RuntimeFailureKind, ToolState, TurnOutcome,
};
use velune_gateway::AnalyticsContext;

const MAX_TURN_ACTIVITIES: usize = 500;
const RESERVED_TERMINAL_SLOTS: usize = 2;

pub(super) struct ActiveTurnTracker {
    pub(super) turn_id: String,
    pub(super) started_at_ms: i64,
    pub(super) runtime_id: String,
    pub(super) runtime_name: String,
    pub(super) runtime_kind: String,
    pub(super) execution_location: String,
    pub(super) execution_kind: ExecutionKind,
    pub(super) conversation_id: String,
    pub(super) project_id: String,
    pub(super) model_source: String,
    pub(super) model_record_key: Option<String>,
    pub(super) model_label: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) permission_mode: Option<String>,
    pub(super) gateway_correlation_gap: Option<String>,
    pub(super) initial_activity_id: Option<String>,
    pub(super) baseline_message_ids: BTreeSet<String>,
    pub(super) dispatched: bool,
    pub(super) open_human_waits: BTreeMap<String, (i64, String)>,
    pub(super) human_wait_intervals: Vec<[i64; 2]>,
    pub(super) open_tools: BTreeMap<String, (i64, String)>,
    pub(super) completed_tools: BTreeSet<String>,
    pub(super) tool_intervals: Vec<[i64; 2]>,
    pub(super) seen_retry_failures: BTreeSet<String>,
    pub(super) observed_transient_failure_count: u32,
    pub(super) observed_transient_retry_count: u32,
    pub(super) seen_background_conversations: BTreeSet<String>,
    pub(super) initial_background_conversations: usize,
    pub(super) initial_unnamed_background_tasks: u32,
    pub(super) max_unnamed_background_tasks: u32,
    pub(super) activities: Vec<TurnActivityRecord>,
    pub(super) dropped_activities: u32,
    pub(super) next_seq: u32,
}

impl ActiveTurnTracker {
    fn next_activity_seq(&mut self, cap: usize) -> Option<u32> {
        if self.activities.len() >= cap {
            self.dropped_activities = self.dropped_activities.saturating_add(1);
            return None;
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        Some(seq)
    }

    fn push_activity(
        &mut self,
        kind: &str,
        label: &str,
        status: &str,
        started_at_ms: i64,
        ended_at_ms: Option<i64>,
        reference_id: Option<String>,
    ) {
        let cap = MAX_TURN_ACTIVITIES.saturating_sub(RESERVED_TERMINAL_SLOTS);
        let Some(seq) = self.next_activity_seq(cap) else {
            return;
        };
        let duration_ms =
            ended_at_ms.and_then(|end| u64::try_from(end.saturating_sub(started_at_ms)).ok());
        self.activities.push(TurnActivityRecord {
            seq,
            kind: kind.to_owned(),
            label: truncate_label(label),
            status: status.to_owned(),
            started_at_ms,
            ended_at_ms,
            duration_ms,
            reference_id: reference_id.map(|id| sanitize_reference_id(&id)),
            output_bytes: None,
        });
    }

    fn push_terminal_turn_end(&mut self, end_label: &str, outcome_str: &str, ended_at_ms: i64) {
        if self.dropped_activities > 0
            && let Some(seq) = self.next_activity_seq(MAX_TURN_ACTIVITIES.saturating_sub(1))
        {
            let summary = format!(
                "省略 {} 条中间执行事件（已达单轮 {} 条上限）",
                self.dropped_activities, MAX_TURN_ACTIVITIES
            );
            self.activities.push(TurnActivityRecord {
                seq,
                kind: "truncation".to_owned(),
                label: truncate_label(&summary),
                status: "truncated".to_owned(),
                started_at_ms: ended_at_ms,
                ended_at_ms: None,
                duration_ms: None,
                reference_id: None,
                output_bytes: None,
            });
        }
        if let Some(seq) = self.next_activity_seq(MAX_TURN_ACTIVITIES) {
            self.activities.push(TurnActivityRecord {
                seq,
                kind: "turn".to_owned(),
                label: truncate_label(end_label),
                status: outcome_str.to_owned(),
                started_at_ms: ended_at_ms,
                ended_at_ms: Some(ended_at_ms),
                duration_ms: Some(0),
                reference_id: None,
                output_bytes: None,
            });
        }
    }
}

impl CoreRuntime {
    pub(super) fn sync_runner_analytics_context(&self) {
        let Some(runner) = self.session.gateway().map(|gateway| gateway.runner()) else {
            return;
        };
        runner.set_analytics_context(self.base_analytics_context());
    }

    fn base_analytics_context(&self) -> AnalyticsContext {
        let runtime = self.active_instance().ok();
        let execution_location =
            runtime.map(|runtime| self.runtime_location_label(runtime).to_owned());
        AnalyticsContext {
            runtime_id: runtime.map(|item| item.id.clone()),
            runtime_name: runtime.map(|item| item.name.clone()),
            runtime_kind: runtime.map(|item| item.type_id.id().to_owned()),
            conversation_id: self
                .session
                .conversation_id()
                .filter(|id| !id.is_empty())
                .map(sanitize_conversation_id),
            turn_id: None,
            execution_location,
            correlation_gap: None,
            project_id: None,
        }
    }

    pub(super) fn set_turn_analytics_settings(
        &mut self,
        effort: Option<String>,
        permission_mode: Option<String>,
    ) {
        if let Some(tracker) = &mut self.session.turn_analytics {
            if effort.is_some() {
                tracker.effort = effort;
            }
            if permission_mode.is_some() {
                tracker.permission_mode = permission_mode;
            }
        }
    }

    pub(super) fn begin_turn_analytics(&mut self, execution_kind: ExecutionKind) {
        if self.session.side.is_some() {
            self.session.turn_analytics = None;
            return;
        }
        let Ok(runtime) = self.active_instance().cloned() else {
            self.session.turn_analytics = None;
            return;
        };
        let turn_id = crate::new_record_key();
        let started_at_ms = unix_ms_now();
        let execution_location = self.runtime_location_label(&runtime).to_owned();
        let conversation_id = self
            .session
            .conversation_id()
            .filter(|id| !id.is_empty())
            .map(sanitize_conversation_id)
            .unwrap_or_default();
        let selection =
            self.session
                .model_selection
                .as_ref()
                .and_then(|value| value.as_ref())
                .cloned()
                .or_else(|| {
                    self.session.model_record_key.as_ref().map(|key| {
                        crate::ModelSelection::Managed {
                            model_record_key: key.clone(),
                        }
                    })
                });
        let (model_source, model_record_key, model_label) =
            self.describe_selection(&runtime.id, selection.as_ref());
        let projected = self.session.projected();
        let initial_activity_id = projected
            .and_then(|view| view.executions.current.as_ref())
            .map(|activity| activity.id.clone());
        let baseline_message_ids: BTreeSet<String> = projected
            .map(|view| view.messages.iter().map(|m| m.id.clone()).collect())
            .unwrap_or_default();

        let initial_work = self.session.work().ok();
        let mut seen_background_conversations = BTreeSet::new();
        let mut initial_unnamed_background_tasks: u32 = 0;
        let has_active_background = initial_work.as_ref().is_some_and(|tasks| !tasks.is_empty());
        if let Some(tasks) = &initial_work {
            for task in tasks.iter() {
                if let Some(cid) = &task.conversation_id {
                    seen_background_conversations.insert(sanitize_conversation_id(cid));
                } else {
                    initial_unnamed_background_tasks =
                        initial_unnamed_background_tasks.saturating_add(1);
                }
            }
        }
        let initial_background_conversations = seen_background_conversations.len();
        let shared_gateway_gap = self.session.gateway().is_some() && has_active_background;
        let correlation_gap =
            shared_gateway_gap.then(|| "shared_runner_background_work".to_owned());
        let project_id = self.current_analytics_project();
        if let Some(runner) = self.session.gateway().map(|gateway| gateway.runner()) {
            runner.set_analytics_context(AnalyticsContext {
                runtime_id: Some(runtime.id.clone()),
                runtime_name: Some(runtime.name.clone()),
                runtime_kind: Some(runtime.type_id.id().to_owned()),
                conversation_id: (!conversation_id.is_empty()).then(|| conversation_id.clone()),
                turn_id: (!shared_gateway_gap).then(|| turn_id.clone()),
                execution_location: Some(execution_location.clone()),
                correlation_gap: correlation_gap.clone(),
                project_id: (!shared_gateway_gap).then(|| project_id.clone()),
            });
        }

        let mut tracker = ActiveTurnTracker {
            turn_id,
            started_at_ms,
            runtime_id: runtime.id.clone(),
            runtime_name: runtime.name.clone(),
            runtime_kind: runtime.type_id.id().to_owned(),
            execution_location,
            execution_kind,
            conversation_id,
            model_source,
            model_record_key,
            model_label,
            effort: None,
            permission_mode: None,
            gateway_correlation_gap: correlation_gap,
            project_id,
            initial_activity_id,
            baseline_message_ids,
            dispatched: false,
            open_human_waits: BTreeMap::new(),
            human_wait_intervals: Vec::new(),
            open_tools: BTreeMap::new(),
            completed_tools: BTreeSet::new(),
            tool_intervals: Vec::new(),
            seen_retry_failures: BTreeSet::new(),
            observed_transient_failure_count: 0,
            observed_transient_retry_count: 0,
            seen_background_conversations,
            initial_background_conversations,
            initial_unnamed_background_tasks,
            max_unnamed_background_tasks: initial_unnamed_background_tasks,
            activities: Vec::new(),
            dropped_activities: 0,
            next_seq: 0,
        };
        let start_label = match execution_kind {
            ExecutionKind::UserTurn => "用户轮次开始",
            ExecutionKind::Independent => "独立任务开始",
            ExecutionKind::ContextMaintenance => "上下文压缩开始",
        };
        tracker.push_activity("turn", start_label, "started", started_at_ms, None, None);
        self.session.turn_analytics = Some(tracker);
    }

    pub(super) fn mark_turn_analytics_dispatched(&mut self) {
        let conv_id = self.session.conversation_id().map(sanitize_conversation_id);
        if let Some(tracker) = &mut self.session.turn_analytics {
            tracker.dispatched = true;
            if let Some(id) = conv_id
                && !id.is_empty()
            {
                tracker.conversation_id = id;
            }
        }
    }

    pub(super) fn sample_turn_analytics(&mut self) {
        if self.session.turn_analytics.is_none() {
            return;
        }
        let now = unix_ms_now();
        let conv_id_opt = self
            .session
            .conversation_id()
            .filter(|id| !id.is_empty())
            .map(sanitize_conversation_id);
        let projected = self.session.projected().cloned();
        let work: Option<Vec<Option<String>>> = self.session.work().ok().map(|retained| {
            retained
                .iter()
                .map(|task| {
                    task.conversation_id
                        .as_deref()
                        .map(sanitize_conversation_id)
                })
                .collect()
        });

        if let Some(view) = projected.as_ref() {
            let mut active_waits = BTreeMap::<String, String>::new();
            for interaction in &view.pending_interactions {
                if interaction.blocks_turn()
                    && self.interaction_is_visible(&view.conversation.id, interaction)
                {
                    let label = match interaction.kind {
                        velune_conversation::InteractionKind::Approval { .. } => "等待人工审批",
                        velune_conversation::InteractionKind::UserInput { .. } => "等待人工输入",
                        velune_conversation::InteractionKind::AsyncUserInput { .. } => continue,
                    };
                    active_waits.insert(interaction.id.clone(), label.to_owned());
                }
            }

            let tracker = self.session.turn_analytics.as_mut().expect("checked");
            if let Some(id) = conv_id_opt.as_deref()
                && !id.is_empty()
            {
                tracker.conversation_id = id.to_owned();
            }
            if let Some(current) = &view.executions.current
                && Some(&current.id) != tracker.initial_activity_id.as_ref()
            {
                tracker.dispatched = true;
            }

            for (id, label) in &active_waits {
                tracker
                    .open_human_waits
                    .entry(id.clone())
                    .or_insert_with(|| (now, label.clone()));
            }
            let closed_waits: Vec<String> = tracker
                .open_human_waits
                .keys()
                .filter(|id| !active_waits.contains_key(*id))
                .cloned()
                .collect();
            for id in closed_waits {
                if let Some((start, label)) = tracker.open_human_waits.remove(&id) {
                    tracker.human_wait_intervals.push([start, now]);
                    tracker.push_activity(
                        "humanWait",
                        &label,
                        "resolved",
                        start,
                        Some(now),
                        Some(id),
                    );
                }
            }

            if tracker.dispatched
                && let Some(current) = &view.executions.current
                && let Some(record) = view
                    .executions
                    .records
                    .iter()
                    .find(|item| item.id == current.execution_id)
            {
                let message_ids: BTreeSet<&str> =
                    record.message_ids.iter().map(String::as_str).collect();
                for message in &view.messages {
                    if !message_ids.contains(message.id.as_str())
                        || tracker.baseline_message_ids.contains(&message.id)
                    {
                        continue;
                    }
                    for (block_idx, block) in message.blocks.iter().enumerate() {
                        match block {
                            MessageBlock::Tool {
                                tool_id,
                                title,
                                state,
                                output,
                                ..
                            } => {
                                let key = tool_id
                                    .clone()
                                    .unwrap_or_else(|| format!("{}:{block_idx}", message.id));
                                match state {
                                    ToolState::Pending => {}
                                    ToolState::Running => {
                                        if !tracker.completed_tools.contains(&key) {
                                            tracker.open_tools.entry(key).or_insert_with(|| {
                                                (now, sanitize_tool_label(title))
                                            });
                                        }
                                    }
                                    ToolState::Completed | ToolState::Failed => {
                                        if let Some((start, label)) =
                                            tracker.open_tools.remove(&key)
                                        {
                                            tracker.completed_tools.insert(key.clone());
                                            tracker.tool_intervals.push([start, now]);
                                            let status = if *state == ToolState::Failed {
                                                "failed"
                                            } else {
                                                "completed"
                                            };
                                            let count = tracker.activities.len();
                                            tracker.push_activity(
                                                "tool",
                                                &label,
                                                status,
                                                start,
                                                Some(now),
                                                Some(key),
                                            );
                                            if let Some(activity) =
                                                tracker.activities.get_mut(count)
                                            {
                                                activity.output_bytes =
                                                    output.as_ref().map(|value| value.len() as u64);
                                            }
                                        }
                                    }
                                }
                            }
                            MessageBlock::RuntimeFailure { failure, retry, .. }
                                if retry.is_some() =>
                            {
                                let retry_key = format!("{}:{block_idx}", message.id);
                                if tracker.seen_retry_failures.insert(retry_key) {
                                    tracker.observed_transient_failure_count =
                                        tracker.observed_transient_failure_count.saturating_add(1);
                                    tracker.observed_transient_retry_count =
                                        tracker.observed_transient_retry_count.saturating_add(1);
                                    tracker.push_activity(
                                        "runtimeFailure",
                                        failure_label(*failure),
                                        "retrying",
                                        message.timestamp_unix_ms.unwrap_or(now),
                                        None,
                                        None,
                                    );
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        if let (Some(tasks), Some(tracker)) = (work, self.session.turn_analytics.as_mut()) {
            let mut unnamed_count: u32 = 0;
            for cid in tasks {
                if let Some(cid) = cid {
                    if tracker.seen_background_conversations.insert(cid.clone()) {
                        tracker.push_activity(
                            "backgroundTask",
                            "后台子 Agent 任务",
                            "started",
                            now,
                            None,
                            Some(cid),
                        );
                    }
                } else {
                    unnamed_count = unnamed_count.saturating_add(1);
                }
            }
            if unnamed_count > tracker.max_unnamed_background_tasks {
                for _ in tracker.max_unnamed_background_tasks..unnamed_count {
                    tracker.push_activity("backgroundTask", "后台任务", "started", now, None, None);
                }
                tracker.max_unnamed_background_tasks = unnamed_count;
            }
        }
    }

    pub(super) fn abort_turn_analytics(&mut self) {
        self.session.turn_analytics = None;
        self.sync_runner_analytics_context();
    }

    fn resolve_pi_or_display_model(
        &self,
        runtime_id: &str,
        model: &str,
    ) -> Option<(String, Option<String>, String)> {
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .configured_instance()
            .ok()?;
        if model.starts_with("vln_") || model.contains("--vln_") {
            let recorded = velune_conversation::TurnSettings {
                model: Some(model.to_owned()),
                ..Default::default()
            };
            if let Some(settings) = self.named_turn_settings(runtime_id, &recorded, None)
                && let Some(crate::ModelSelection::Managed { model_record_key }) =
                    settings.model_selection
            {
                return Some((
                    "managed".to_owned(),
                    Some(model_record_key),
                    settings.model.unwrap_or_else(|| model.to_owned()),
                ));
            }
        }
        let display =
            velune_conversation::model_variant::display_model_name(runtime.type_id, model);
        Some(("unknown".to_owned(), None, display))
    }
}

#[cfg(test)]
mod tests;
