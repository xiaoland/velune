use super::*;

impl NativeSession {
    pub(super) fn claude_command_completed(&mut self, uuid: Option<&str>) -> Result<()> {
        if let Some(command) = self.claude.foreground.as_mut()
            && uuid == Some(command.id.as_str())
        {
            command.command_completed = true;
            self.claude_finish_correlated_foreground()?;
        }
        Ok(())
    }

    pub(super) fn claude_session_state_changed(&mut self, state: &Value) -> Result<()> {
        self.claude.session_state = SessionState::from_record(state);
        self.claude
            .task_notifications
            .observe_state(&self.claude.session_state);
        self.claude.idle_since_input = self.claude.session_state == SessionState::Idle;
        if self.claude.idle_since_input {
            self.claude_finish_received_result()?;
        }
        Ok(())
    }

    pub(super) fn claude_result_record(&mut self, record: &Value) -> Result<()> {
        self.claude.task_notifications.observe_result(record);
        if !self.claude_result_membership(record)? {
            return Ok(());
        }
        let prefix = format!("{}:stream:", self.turn_id.as_deref().unwrap_or_default());
        if let Some(snapshot) = &mut self.snapshot {
            if let Some(active) = snapshot.executions.active_record_mut() {
                active.message_ids.retain(|id| !id.starts_with(&prefix));
            }
            snapshot
                .messages
                .retain(|message| !message.id.starts_with(&prefix));
        }
        self.claude_settle_response_phases(None);
        let interrupted = matches!(
            record["terminal_reason"].as_str(),
            Some("aborted_streaming" | "aborted_tools")
        );
        let refusal = record["stop_reason"] == "refusal" || self.claude.safety_stopped;
        let failed = self.claude.api_failed
            || refusal
            || (!interrupted && (record["is_error"] == true || record["subtype"] != "success"));
        if refusal {
            self.claude_error(claude_refusal_blocks(record));
        }
        if self.compacting && self.compaction_message_id.is_none() {
            let detail = record["result"]
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .unwrap_or("运行时未确认执行压缩");
            self.claude_compaction_status(format!("上下文未压缩：{detail}"), true, None);
        }
        if self.compacting && !failed {
            self.claude_refresh_context();
        }
        if failed {
            self.claude_error(claude_error_blocks(record));
        }

        self.claude.result_is_terminal = true;
        self.claude.result = Some((
            if failed {
                TurnOutcome::Failed
            } else if interrupted {
                TurnOutcome::Cancelled
            } else {
                TurnOutcome::Completed
            },
            std::time::Instant::now(),
        ));

        if record["usage"].is_object() && !self.detached.replaying {
            let mut usage = claude_usage(&record["usage"]);
            let models = record["modelUsage"].as_object();
            if let Some((model, input, output)) = self.claude.context.take() {
                usage.context_tokens = input.checked_add(output);
                usage.context_window = models
                    .and_then(|models| models.get(&model))
                    .and_then(|entry| entry["contextWindow"].as_u64());
            }
            if models
                .is_some_and(|models| models.values().all(|entry| entry["costBasis"] != "unknown"))
            {
                usage.session_cost_micro_usd =
                    record["total_cost_usd"].as_f64().and_then(micro_usd);
            }
            self.claude.result_usage = Some(usage);
        }
        if self.claude.idle_since_input {
            self.claude_finish_received_result()?;
        } else {
            self.claude_finish_correlated_foreground()?;
        }
        Ok(())
    }

    fn claude_finish_correlated_foreground(&mut self) -> Result<()> {
        if self
            .claude
            .foreground
            .as_ref()
            .is_some_and(|command| command.result_confirmed && command.command_completed)
            && (self.claude.background_followup_capable || self.has_background_work())
        {
            self.claude_finish_received_result()?;
        }
        Ok(())
    }

    pub(in crate::native::claude) fn claude_finish_received_outcome(
        &mut self,
        outcome: TurnOutcome,
    ) {
        self.claude.result_is_terminal = false;
        if !self.failed
            && let Some(snapshot) = &mut self.snapshot
        {
            snapshot.executions.finish(Some(outcome));
            if !self.compacting {
                snapshot.follow_up.can_resume = outcome != TurnOutcome::Completed;
            }
        }
    }

    pub(in crate::native) fn claude_finish_received_result(&mut self) -> Result<()> {
        if self.turn_running()
            && let Some((outcome, _)) = self.claude.result.take()
        {
            if let Some(command) = self.claude.foreground.take()
                && !self.detached.replaying
            {
                self.claude_settle_usage(&command.id);
            }
            self.claude_finish_received_outcome(outcome);
            self.finish_turn(if outcome == TurnOutcome::Failed {
                RunState::Failed
            } else {
                RunState::Idle
            })?;
        }
        Ok(())
    }
    fn claude_settle_usage(&mut self, id: &str) {
        let Some(native_id) = self.native_id.clone() else {
            return;
        };
        if self.compacting
            || !self.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot
                    .messages
                    .iter()
                    .any(|message| message.id == id && message.role == MessageRole::User)
            })
        {
            return;
        }
        let message_id = id.to_owned();
        let prompt_id = message_id.clone();
        let config = self.history_configuration();
        let live = self.claude.result_usage.take();
        self.enqueue_turn_usage(
            message_id,
            crate::native::turn_usage::UsageUpdate::Replace,
            move || {
                crate::history::read_native_turn_usage(&config, &native_id, &prompt_id)
                    .ok()
                    .flatten()
                    .or(live)
            },
        );
    }

    pub(in crate::native) fn claude_terminal_deadline(&self) -> Option<std::time::Instant> {
        let (_, at) = self.claude.result?;
        (!self.has_background_work()
            && self.claude.session_state != SessionState::RequiresAction
            && self.interactions.is_empty())
        .then_some(at + std::time::Duration::from_secs(600))
    }

    pub(in crate::native) fn claude_api_retry(&mut self, record: &Value) {
        let attempt = record["attempt"].as_u64().unwrap_or_default();
        let max = record["max_retries"].as_u64().unwrap_or_default();
        let status = record["error_status"].as_u64().map_or_else(
            || record["error"].as_str().unwrap_or("未知错误").to_owned(),
            |s| format!("HTTP {s}"),
        );
        self.notice(&format!(
            "Claude Code 正在重试请求（{attempt}/{max}）：{status}"
        ));
    }
}
