use super::*;

/// A concurrent prompt has a separate response. Ordinary turn output cannot
/// acknowledge it, nor can its response complete the foreground execution.
pub(super) struct Steering {
    pub request: u64,
    pub original: Option<(Instant, prompt::PromptEnd)>,
    message_id: String,
    confirmation: Option<PromptConfirmation>,
}

impl Client {
    pub fn can_steer(&self) -> bool {
        self.extensions.mid_turn_prompts
            && self.turn_running()
            && self.prompt_confirmation.is_none()
            && self.steering.is_none()
            && !self.connection_closed()
            && !crate::LiveConversation::has_pending_requests(self)
            && self
                .snapshot()
                .is_some_and(|s| s.run_state == RunState::Running)
    }

    pub fn steer_with_confirmation(&mut self, input: &crate::TurnInput) -> Result<PromptReceipt> {
        // A completion already on the wire must win over a stale UI action.
        self.poll()?;
        if !self.can_steer() {
            return Err(Error::new("当前 ACP 轮次不能插入消息"));
        }
        if input.effort.is_some() || input.permission_mode.is_some() {
            return Err(Error::new("插入消息不能更改正在执行的轮次设置"));
        }
        self.validate_prompt(&input.text, &input.images)?;
        let request = self.enqueue_prompt(&input.text, &input.images)?;
        let mut confirmation = None;
        let receipt = PromptConfirmation::start(&mut confirmation);
        let message_id = self.project_input(&input.text, &input.images);
        PromptConfirmation::dispatched(&mut confirmation, &message_id);
        self.steering = Some(Steering {
            request,
            original: None,
            message_id,
            confirmation,
        });
        Ok(receipt)
    }

    pub(super) fn settle_steering(&mut self, response: &Value) -> Result<()> {
        let failure = if let Some(error) = response.get("error") {
            Some(rpc_error(error)?)
        } else if response["result"]["stopReason"] == "end_turn" {
            None
        } else {
            Some(Error::new("代理未确认插入消息"))
        };
        let mut pending = self.steering.take().expect("matched steering request");
        if let Some(error) = failure {
            self.withdraw_input(&pending.message_id);
            let reset = response
                .get("error")
                .and_then(|error| self.config.adapter.rate_limit(error))
                .and_then(|limit| limit.resets_at_unix_ms);
            PromptConfirmation::refuse(&mut pending.confirmation, error.to_string(), reset);
            self.notice(&format!("插入消息失败：{error}"));
        } else {
            PromptConfirmation::accept(&mut pending.confirmation);
        }
        if let Some((_, end)) = pending.original {
            let state = end.finish(self.snapshot.as_mut());
            self.finish(state);
        }
        Ok(())
    }

    pub(super) fn steering_deadline(&self) -> Option<Instant> {
        self.steering
            .as_ref()?
            .original
            .as_ref()
            .map(|(deadline, _)| *deadline)
    }

    pub(super) fn expire_steering(&mut self) {
        if self
            .steering_deadline()
            .is_some_and(|deadline| deadline <= Instant::now())
        {
            self.finish(RunState::Idle);
        }
    }

    pub(super) fn retire_steering(&mut self) -> Option<prompt::PromptEnd> {
        let pending = self.steering.take()?;
        // Closing this receipt reports Indeterminate. A late success cannot
        // prove which turn consumed the input, so never retry it as a send.
        self.withdraw_input(&pending.message_id);
        self.notice("原轮已结束，未能确认插入消息是否生效。");
        pending.original.map(|(_, end)| end)
    }

    pub(super) fn withdraw_input(&mut self, id: &str) {
        if self.pending_user_echo.as_deref() == Some(id) {
            self.pending_user_echo = None;
        }
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.messages.retain(|message| message.id != id);
            snapshot.executions.retain_with_ids(
                &snapshot.messages,
                snapshot.retained_reply_ids.iter().map(String::as_str),
            );
        }
    }
}
