use super::blocks::claude_failure_kind;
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
        if let Some(run) = record["origin"]["runId"].as_str()
            && (record["origin"]["kind"] == "task-notification"
                || self.claude.task_notifications.pending_run(run))
        {
            self.diagnostic_task_notification(
                "reminder_response",
                "observed",
                run,
                "native_result",
            );
        }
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
            let blocks = claude_error_blocks(record);
            let failure = claude_failure_kind(record, &blocks);
            self.claude_error_with_failure(blocks, failure);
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
                usage.context_window = models.and_then(|models| {
                    velune_conversation::model_variant::claude_reported_window(&model, models)
                });
                usage.context_model = Some(model);
                let cache = self.snapshot.as_ref().and_then(|snapshot| {
                    snapshot
                        .messages
                        .iter()
                        .rev()
                        .filter_map(|message| message.turn_usage.as_ref())
                        .find(|usage| usage.context_model.is_some())
                        .and_then(|usage| usage.prompt_cache)
                });
                usage.prompt_cache = cache;
                self.context_usage(usage.context_tokens, usage.context_window);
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
        self.claude_settle_retry(Some(if outcome == TurnOutcome::Completed {
            RuntimeRetry::Recovered
        } else {
            RuntimeRetry::Cancelled
        }));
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
            if outcome == TurnOutcome::Cancelled {
                self.claude_retire_when_idle();
            }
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
                let history =
                    crate::history::read_native_turn_usage(&config, &native_id, &prompt_id)
                        .ok()
                        .flatten();
                match (history, live) {
                    (Some(mut history), Some(live)) => {
                        history.context_window = live.context_window.or(history.context_window);
                        history.context_model = live.context_model.or(history.context_model);
                        history.prompt_cache = live.prompt_cache.or(history.prompt_cache);
                        history.session_cost_micro_usd = live
                            .session_cost_micro_usd
                            .or(history.session_cost_micro_usd);
                        Some(history)
                    }
                    (history, live) => history.or(live),
                }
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
}
