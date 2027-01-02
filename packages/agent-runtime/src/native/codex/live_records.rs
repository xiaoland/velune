use super::*;

impl NativeSession {
    pub(super) fn codex_item(&mut self, item: &Value, turn: Option<&str>) {
        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };
        let runtime_id = snapshot.conversation.runtime_id.clone();
        if let Some(interaction) = crate::native::codex_questions::project(
            item,
            &snapshot.conversation.id,
            turn,
            snapshot.conversation.parent_conversation_id.is_some(),
        ) && !self
            .codex
            .resolved_async_questions
            .contains(&interaction.id)
            && let Some(snapshot) = &mut self.snapshot
            && !snapshot
                .pending_interactions
                .iter()
                .any(|known| known.id == interaction.id)
        {
            self.data
                .retain(DataOwner::Interaction(interaction.id.clone()));
            snapshot.pending_interactions.push(interaction);
            snapshot.revision += 1;
        }
        if item["type"] == "contextCompaction" {
            self.compaction_message_id = item["id"].as_str().map(str::to_owned);
        }
        if let Some(mut message) = project_item(item, &runtime_id) {
            if message.role == MessageRole::User {
                message.branch_point = turn.map(str::to_owned);
            }
            self.message(message);
        }
        self.codex_settle_questions(|pending| {
            crate::native::codex_questions::resolve_item(pending, item)
        });
    }

    /// Applies `settle` to the open questions and remembers the ones it closed,
    /// so a repeated item cannot bring them back.
    fn codex_settle_questions(
        &mut self,
        settle: impl FnOnce(&mut Vec<crate::conversation::RuntimeInteraction>) -> bool,
    ) {
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        let mut closed = snapshot
            .pending_interactions
            .iter()
            .filter(|interaction| interaction.id.starts_with("codex-async:"))
            .map(|interaction| interaction.id.clone())
            .collect::<Vec<_>>();
        if !settle(&mut snapshot.pending_interactions) {
            return;
        }
        closed.retain(|id| {
            !snapshot
                .pending_interactions
                .iter()
                .any(|interaction| &interaction.id == id)
        });
        for id in &closed {
            self.data.move_owner(
                DataOwner::Interaction(id.clone()),
                DataOwner::ResolvedQuestions,
            );
        }
        self.codex.resolved_async_questions.extend(closed);
        snapshot.revision += 1;
    }

    fn codex_settle_finished_turn(&mut self, turn: &Value) {
        if let Some(id) = turn["id"].as_str()
            && !crate::native::codex_questions::offers_questions(turn)
        {
            self.codex_settle_questions(|pending| {
                crate::native::codex_questions::retire_turn(pending, id)
            });
        }
    }

    pub(in crate::native) fn codex_receive_record(
        &mut self,
        record: Retained<Value>,
    ) -> Result<()> {
        self.receive_native_record(record, Self::codex_handle_record)
    }
    pub(in crate::native) fn codex_handle_record(&mut self, record: Value) -> Result<()> {
        if self.codex.commands.enabled {
            self.codex_harvest_commands()?;
        }
        let method = record["method"].as_str().unwrap_or_default();
        if matches!(method, "item/started" | "item/completed")
            && self.native_id.is_some()
            && record["params"]["threadId"].as_str() == self.native_id.as_deref()
        {
            self.codex_terminal_item(method, &record["params"]);
        }
        if self.codex_command_record(&record)? {
            return Ok(());
        }
        if self.codex_terminal_reply(&record) {
            return Ok(());
        }
        if self.codex_handoff_summary_record(&record)? {
            return Ok(());
        }
        if self.codex_title_record(&record) {
            return Ok(());
        }
        if self.codex_activity_reply(&record)? {
            return Ok(());
        }
        if self.codex_recovery_record(&record)? {
            return Ok(());
        }
        let params = &record["params"];
        if method == "serverRequest/resolved" {
            let id = &params["requestId"];
            if let Some(snapshot) = &mut self.snapshot {
                let owner = params["threadId"]
                    .as_str()
                    .map(|thread| format!("{}:{thread}", snapshot.context_runtime_id));
                snapshot.pending_interactions.retain(|interaction| {
                    if let (Some(owner), Some(source)) = (&owner, &interaction.source)
                        && owner != &source.conversation_id
                    {
                        return true;
                    }
                    if self
                        .interactions
                        .get(&interaction.id)
                        .is_some_and(|p| &p.id == id)
                    {
                        self.interactions.remove(&interaction.id);
                        snapshot.revision += 1;
                        return false;
                    }
                    true
                });
            }
            return Ok(());
        }
        if method == "thread/started" {
            self.codex_child_started(&params["thread"]);
            return Ok(());
        }
        if let Some(thread) = params["threadId"].as_str()
            && Some(thread) != self.native_id.as_deref()
        {
            // A status notification only reports activity. Membership must
            // already follow from the native parent or a spawn receipt.
            if !self.codex_owns_thread(thread) {
                if let Some(id) = record.get("id") {
                    self.rpc.enqueue_rejection(id, "Inactive conversation")?;
                }
                return Ok(());
            }
            if record.get("id").is_some() && record.get("method").is_some() {
                return self.codex_request(&record, true);
            }
            self.codex_track_thread(thread, method, params);
            if matches!(method, "item/started" | "item/completed") {
                self.codex_track_spawn(thread, &params["item"]);
            }
            return Ok(());
        }
        if record.get("id").is_some() && record.get("method").is_some() {
            return self.codex_request(&record, false);
        }
        if let Some(turn) = params["turnId"].as_str()
            && self
                .snapshot
                .as_ref()
                .and_then(|s| s.executions.current.as_ref())
                .is_some()
            && self.turn_id.as_deref() != Some(turn)
        {
            return Ok(());
        }
        if params["turnId"].as_str() == self.turn_id.as_deref()
            && self.turn_id.is_some()
            && ((matches!(
                method,
                "item/agentMessage/delta"
                    | "item/reasoning/textDelta"
                    | "item/reasoning/summaryTextDelta"
            ) && params["delta"]
                .as_str()
                .is_some_and(|delta| !delta.is_empty()))
                || (method == "item/started"
                    && matches!(
                        params["item"]["type"].as_str(),
                        Some("agentMessage" | "reasoning")
                    )))
        {
            self.codex_native_retry_progress();
        }
        match method {
            "thread/readState/changed" => {
                if let (Some(snapshot), Some(id)) = (&mut self.snapshot, self.native_id.as_deref())
                {
                    use crate::native::codex_history::read_state;
                    let runtime = &snapshot.context_runtime_id;
                    let mut observed = read_state(params.get("readState"), runtime, id)?;
                    if snapshot.conversation.native_read_state != observed {
                        if self.codex.read_state_written {
                            // The history client committed on a different RPC stream. A queued
                            // notification carries an opaque revision and can predate that write.
                            let response = self.rpc.request(
                                "thread/read",
                                &json!({"threadId":id,"includeTurns":false}),
                            )?;
                            let (state, retention) = response
                                .try_map(|response| {
                                    read_state(response.get("readState"), runtime, id)?
                                        .ok_or_else(|| Error::new("Codex 未返回已读状态"))
                                })?
                                .into_parts();
                            observed = Some(state);
                            if snapshot.conversation.native_read_state != observed {
                                self.data.insert(DataOwner::ReadState, retention);
                            }
                        } else {
                            self.data.replace(DataOwner::ReadState);
                        }
                        if snapshot.conversation.native_read_state != observed {
                            snapshot.conversation.native_read_state = observed;
                            snapshot.revision = snapshot.revision.saturating_add(1);
                        }
                    }
                }
            }
            "thread/status/changed" => self.codex_foreground_status(&params["status"]),
            "turn/started" => {
                if let Some(turn) = params["turn"]["id"].as_str() {
                    self.codex_settle_questions(|pending| {
                        crate::native::codex_questions::retire_before(pending, turn)
                    });
                    self.codex_turn_started(turn)?;
                }
            }
            "item/started" | "item/completed" => {
                if let Some(parent) = params["threadId"].as_str() {
                    self.codex_track_spawn(parent, &params["item"]);
                }
                self.codex_item(&params["item"], params["turnId"].as_str());
                if let Some(message) = self.snapshot.as_mut().and_then(|snapshot| {
                    snapshot
                        .messages
                        .iter_mut()
                        .find(|message| Some(message.id.as_str()) == params["item"]["id"].as_str())
                }) {
                    message.completed = method == "item/completed";
                    if params["item"]["startedAtMs"].as_i64().is_none() {
                        message.set_native_time(params["startedAtMs"].as_i64());
                    }
                    for block in &mut message.blocks {
                        if let MessageBlock::Tool { state, .. } = block
                            && params["item"]["type"] == "webSearch"
                        {
                            *state = if message.completed {
                                crate::conversation::ToolState::Completed
                            } else {
                                crate::conversation::ToolState::Running
                            };
                        }
                        if let MessageBlock::ContextCompaction { text } = block {
                            *text = if message.completed {
                                "上下文已压缩"
                            } else {
                                "正在压缩上下文"
                            }
                            .into();
                        }
                    }
                }
            }
            "item/agentMessage/delta" => {
                if let (Some(id), Some(delta)) =
                    (params["itemId"].as_str(), params["delta"].as_str())
                {
                    let message = self
                        .snapshot
                        .as_mut()
                        .and_then(|s| s.messages.iter_mut().find(|m| m.id == id));
                    let phase = message.as_deref().and_then(|m| m.phase);
                    let old = message
                        .and_then(|m| m.blocks.first_mut())
                        .and_then(|b| {
                            if let MessageBlock::Text { text } = b {
                                Some(std::mem::take(text))
                            } else {
                                None
                            }
                        })
                        .unwrap_or_default();
                    self.message(Message {
                        turn_settings: None,
                        turn_usage: None,
                        branch_point: None,
                        agent_source: None,
                        phase,
                        delivery: Default::default(),
                        completed: false,
                        id: id.into(),
                        role: crate::conversation::MessageRole::Assistant,
                        timestamp_unix_ms: None,
                        timestamp_is_observed: false,
                        blocks: vec![MessageBlock::Text { text: old + delta }],
                    });
                }
            }
            "turn/completed" => {
                let turn = &params["turn"];
                self.codex_settle_finished_turn(turn);
                self.codex_finish_native_turn(turn)?;
            }
            "thread/tokenUsage/updated" => {
                use crate::native::codex_history::{APP_SERVER_KEYS, codex_usage, context_tokens};
                let record = &params["tokenUsage"];
                let mut total = codex_usage(&record["total"], APP_SERVER_KEYS);
                if total.input_tokens.is_some() && total.output_tokens.is_some() {
                    total.context_tokens = context_tokens(&record["last"], APP_SERVER_KEYS);
                    total.context_window = record["modelContextWindow"].as_u64();
                    self.codex.thread_usage = Some(total);
                }
                if self.turn_id.is_some()
                    && params["turnId"].as_str() == self.turn_id.as_deref()
                    && params["tokenUsage"]["last"].is_object()
                {
                    let last = &params["tokenUsage"]["last"];
                    let mut usage = codex_usage(last, APP_SERVER_KEYS);
                    usage.context_tokens = context_tokens(last, APP_SERVER_KEYS);
                    usage.context_window = params["tokenUsage"]["modelContextWindow"].as_u64();
                    if self.compacting {
                        self.context_usage(usage.context_tokens, usage.context_window);
                    } else {
                        let cumulative = params["tokenUsage"]["total"]
                            .as_object()
                            .map(|_| codex_usage(&params["tokenUsage"]["total"], APP_SERVER_KEYS));
                        if cumulative.is_none() || cumulative != self.codex.usage_snapshot {
                            self.codex.usage_snapshot = cumulative;
                            match &mut self.codex.live_usage {
                                Some(total) => total.add(&usage),
                                total => *total = Some(usage),
                            }
                        }
                    }
                }
            }
            "account/rateLimits/updated" if self.turn_id.is_some() => {
                let limits = crate::native::codex_history::rate_limits(
                    &params["rateLimits"],
                    "usedPercent",
                    "windowDurationMins",
                    "resetsAt",
                );
                if !limits.is_empty()
                    && let Some(total) = &mut self.codex.live_usage
                {
                    total.rate_limits = limits;
                }
            }
            "error" => self.codex_receive_error(params)?,
            _ => {}
        }
        Ok(())
    }

    fn codex_receive_error(&mut self, params: &Value) -> Result<()> {
        if let Some(turn) = params["turnId"].as_str()
            && Some(turn) == self.turn_id.as_deref()
        {
            // 缺失 willRetry 视为终态详情，不让字段漂移使整条记录失败。
            let retrying = params["willRetry"].as_bool().unwrap_or(false);
            if retrying && self.codex.retry.native_view == Some(RuntimeRetry::Recovered) {
                self.codex.retry.native_reconnects += 1;
            }
            if retrying {
                self.diagnostic_retry("codex_native_retry", None, None, None);
            }
            self.codex.retry.native |= retrying;
            self.codex.retry.native_view = retrying.then_some(RuntimeRetry::Native);
            let error = project_error(turn, &params["error"], retrying, None)?;
            self.codex_error_message(error);
            self.data.replace(DataOwner::TurnError);
            self.codex.turn_error = Some(params["error"].clone());
        }
        Ok(())
    }

    pub(in crate::native) fn codex_finish_native_turn(&mut self, terminal: &Value) -> Result<()> {
        let Some(turn) = terminal["id"].as_str() else {
            return Ok(());
        };
        if Some(turn) != self.turn_id.as_deref() {
            return Ok(());
        }
        let status = terminal["status"].as_str();
        let Some(outcome) = turn_outcome(status) else {
            return Ok(());
        };
        if let Some(snapshot) = &mut self.snapshot
            && let Some(record) = snapshot.executions.active_record_mut()
            && let Some(run) = record.runs.last_mut().filter(|run| run.native_id == turn)
        {
            run.outcome = Some(outcome);
        }
        self.codex.activity.clear_foreground();
        self.codex_retry_terminal_list();
        if !self.compacting
            && let Some(snapshot) = &mut self.snapshot
        {
            snapshot.follow_up.can_resume = outcome != TurnOutcome::Completed;
        }
        if outcome != TurnOutcome::Completed {
            self.codex_fail_open_tools();
        }
        if outcome == TurnOutcome::Failed {
            let error = &terminal["error"];
            let error = if error.is_null() {
                self.codex.turn_error.as_ref().unwrap_or(error)
            } else {
                error
            };
            let mut error = project_error(turn, error, false, turn_completed_at(terminal))?;
            let retry = self.codex_retry_transient(&mut error);
            self.codex_error_message(error);
            if retry {
                self.codex_settle_usage(turn);
                self.codex.turn_error = None;
                return Ok(());
            }
        }
        let exhausted = matches!(
            self.codex.retry.phase,
            crate::native::codex_retry::Phase::Ended(Some(RuntimeRetry::Exhausted { .. }))
        );
        self.codex_settle_usage(turn);
        self.codex_end_recovery(Some(outcome), exhausted);
        self.codex.turn_error = None;
        self.finish_turn(if outcome == TurnOutcome::Failed {
            RunState::Failed
        } else {
            RunState::Idle
        })
    }

    fn codex_settle_usage(&mut self, turn: &str) {
        let live = self.codex.live_usage.take();
        self.codex.usage_snapshot = None;
        let Some(message_id) = self.turn_usage_anchor().map(str::to_owned) else {
            return;
        };
        let execution = self.config.execution.clone();
        let path = self.codex.rollout_path.clone();
        let turn = turn.to_owned();
        self.enqueue_turn_usage(
            message_id,
            crate::native::turn_usage::UsageUpdate::Add,
            move || {
                path.as_deref()
                    .and_then(|path| {
                        crate::native::codex_history::read_settled_turn_usage(
                            &execution,
                            Path::new(path),
                            &turn,
                        )
                    })
                    .or(live)
            },
        );
    }

    fn codex_error_message(&mut self, mut message: Message) {
        if self.codex.retry.native_reconnects > 0 {
            message.id = format!(
                "{}-reconnect-{}",
                message.id, self.codex.retry.native_reconnects
            );
        }
        if self.compacting {
            message.id = self.compaction_message_id.clone().unwrap_or(message.id);
            self.compaction_message_id = Some(message.id.clone());
            message.blocks = message
                .blocks
                .into_iter()
                .map(|block| match block {
                    MessageBlock::Notice { text }
                    | MessageBlock::RuntimeFailure { detail: text, .. } => {
                        MessageBlock::ContextCompaction {
                            text: format!("上下文压缩失败：{text}"),
                        }
                    }
                    block => block,
                })
                .collect();
        }
        self.message(message);
    }

    fn codex_fail_open_tools(&mut self) {
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        let turn_start = snapshot
            .messages
            .iter()
            .rposition(|message| message.role == MessageRole::User)
            .unwrap_or(0);
        for message in &mut snapshot.messages[turn_start..] {
            for block in &mut message.blocks {
                if let MessageBlock::Tool {
                    state, interrupted, ..
                } = block
                    && matches!(state, ToolState::Pending | ToolState::Running)
                {
                    *state = ToolState::Failed;
                    *interrupted = true;
                }
            }
        }
    }
}
