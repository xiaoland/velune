//! One pre-submitted command, tracked until native lifecycle evidence arrives.
use super::*;
use crate::transport::{WriteOutcome, WriteReceipt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaudeLaterState {
    Pending,
    Unknown,
    Queued,
    Started,
    Completed,
    Cancelled,
    NotWritten,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeLaterFact {
    pub message_id: String,
    pub state: ClaudeLaterState,
}

pub(super) struct LaterInput {
    message: Option<Message>,
    write: Option<WriteReceipt>,
    state: ClaudeLaterState,
    stop: bool,
    replayed: bool,
}

impl NativeSession {
    pub fn claude_later_pending(&self) -> bool {
        self.claude_later_holds(None)
    }

    pub(in crate::native) fn claude_later_holds(&self, id: Option<&str>) -> bool {
        self.claude
            .cancel
            .inputs
            .iter()
            .any(|input| input.later_pending() && id.is_none_or(|id| input.id == id))
    }

    pub fn take_claude_later_facts(&mut self) -> Vec<ClaudeLaterFact> {
        std::mem::take(&mut self.claude.cancel.later_facts)
    }

    pub(in crate::native) fn claude_later_eligible(&self) -> bool {
        !(self.config.kind != NativeKind::ClaudeCode
            || self.config.gateway.is_some()
            || self.side
            || self.failed
            || self.process_ended
            || self.compacting
            || !self.claude.background_followup_capable
            || !self.claude.cancel.cancel_queued_capable
            || self.claude.bound_session_id.is_none()
            || self.claude.bound_session_id != self.native_id
            || self
                .snapshot
                .as_ref()
                .is_none_or(|s| s.run_state != RunState::Running)
            || self.claude.foreground.is_none()
            || self.claude.composed_prompt.is_some()
            || self.dependencies.is_some()
            || self.has_pending_requests()
            || self.restart_needed()
            || self.claude_later_pending())
    }

    pub fn claude_later_state(&self, id: &str) -> Option<ClaudeLaterState> {
        self.claude
            .cancel
            .inputs
            .iter()
            .find(|input| input.id == id)
            .and_then(|input| input.later.as_ref())
            .map(|later| {
                if later.message.is_none() {
                    ClaudeLaterState::Started
                } else {
                    later.state
                }
            })
    }

    pub fn new_claude_later_id() -> Result<String> {
        claude_uuid()
    }

    pub fn queue_claude_later(&mut self, input: &crate::TurnInput) -> Result<String> {
        let id = Self::new_claude_later_id()?;
        self.queue_claude_later_with_id(input, &id)?;
        Ok(id)
    }

    pub fn queue_claude_later_with_id(&mut self, input: &crate::TurnInput, id: &str) -> Result<()> {
        if !self.claude_later_eligible()
            || input.effort.as_ref().is_some_and(|effort| {
                !self.claude.effort_confirmed || self.claude.applied_effort.as_ref() != Some(effort)
            })
            || input.permission_mode.as_deref().is_some_and(|mode| {
                self.claude.permission_unconfirmed
                    || claude_permission_mode(mode)
                        .is_none_or(|mode| Some(mode) != self.claude.permission_mode.as_deref())
            })
        {
            return Err(Error::with_code(
                "Claude Code 当前不能预交排队输入",
                "operation_pending",
            ));
        }
        let (frame, message) = self.claude_user_input(input, id);
        if input.text.trim().is_empty() && input.images.is_empty() {
            return Err(Error::new("排队输入为空"));
        }
        let (write, _) = self.rpc.enqueue_claude_frame_receipt(
            &frame,
            crate::transport::WriteClass::Ordinary,
            Instant::now() + rpc::CONTROL_TIMEOUT,
            crate::transport::writer_policy_limit(),
        )?;
        self.claude_track_later(message, Some(write));
        Ok(())
    }

    #[cfg(test)]
    pub(in crate::native) fn claude_test_track_later(
        &mut self,
        input: &crate::TurnInput,
        receipt: WriteReceipt,
    ) -> String {
        let id = claude_uuid().unwrap();
        let (_, message) = self.claude_user_input(input, &id);
        self.claude_track_later(message, Some(receipt));
        id
    }

    fn claude_track_later(&mut self, message: Message, write: Option<WriteReceipt>) {
        let state = if write.is_some() {
            ClaudeLaterState::Pending
        } else {
            ClaudeLaterState::Unknown
        };
        let id = message.id.clone();
        let replayed = write.is_none();
        self.claude.cancel.inputs.push(TrackedInput {
            id: id.clone(),
            text: String::new(),
            steer: false,
            later: Some(LaterInput {
                message: Some(message),
                write,
                replayed,
                state,
                stop: false,
            }),
        });
        self.claude_later_fact(&id, state);
    }

    pub fn cancel_claude_later(&mut self, id: &str) -> Result<()> {
        let response = self.rpc.claude_control_with_class(
            json!({"subtype":"cancel_async_message","message_uuid":id}),
            crate::transport::WriteClass::ProtocolReplyCancel,
        );
        match response {
            Ok(response) => {
                self.claude_later_cancel_receipt(id, &response);
                Ok(())
            }
            Err(error) => {
                self.claude_later_cancel_receipt(id, &Value::Null);
                Err(error)
            }
        }
    }

    pub(in crate::native) fn claude_later_cancel_receipt(&mut self, id: &str, response: &Value) {
        if response["cancelled"] == true && response["message_uuid"] == id {
            self.claude_return_inputs(|input| input.id == id && input.later_pending(), false);
        } else {
            let later = self
                .claude
                .cancel
                .inputs
                .iter_mut()
                .find(|input| input.id == id)
                .and_then(|input| input.later.as_mut());
            if let Some(later) = later {
                if later.message.is_none() {
                    return;
                }
                later.state = ClaudeLaterState::Unknown;
            }
            self.claude_later_fact(id, ClaudeLaterState::Unknown);
        }
    }

    pub(super) fn claude_later_fact(&mut self, id: &str, state: ClaudeLaterState) {
        self.claude.cancel.later_facts.push(ClaudeLaterFact {
            message_id: id.into(),
            state,
        });
    }

    pub(super) fn claude_later_lifecycle(&mut self, id: &str, record: &Value) -> Result<bool> {
        let Some(index) = self
            .claude
            .cancel
            .inputs
            .iter()
            .position(|input| input.id == id && input.later.is_some())
        else {
            return Ok(false);
        };
        // Other sessions cannot change this slot, even if a frame repeats its UUID.
        if record["session_id"].as_str() != self.native_id.as_deref() {
            return Ok(true);
        }
        let later = self.claude.cancel.inputs[index].later.as_mut().unwrap();
        if let Some(message) = &mut later.message {
            message.set_native_time(crate::activity::record_unix_ms(record));
            if !later.replayed
                && matches!(
                    record["state"].as_str(),
                    Some("queued" | "started" | "completed")
                )
            {
                message.observe_time(crate::creation::unix_ms_now());
            }
        }
        match record["state"].as_str() {
            Some("queued")
                if later.message.is_some() && later.state != ClaudeLaterState::Queued =>
            {
                later.state = ClaudeLaterState::Queued;
                later.write = None;
                self.claude_later_fact(id, ClaudeLaterState::Queued);
            }
            Some("started") if later.message.is_some() => {
                self.claude_start_later(id)?;
            }
            Some("completed") => {
                let missing_start = later.message.is_some();
                if missing_start {
                    later.stop = false;
                    self.claude_start_later(id)?;
                    // Completion proves consumption, but without a result we do not know its outcome.
                    self.claude.foreground = None;
                    self.finish_turn(RunState::Idle)?;
                }
                self.claude.cancel.inputs.remove(index);
                self.claude_later_fact(id, ClaudeLaterState::Completed);
            }
            Some("cancelled") if later.message.is_some() => {
                self.claude_return_inputs(|input| input.id == id, false);
            }
            _ => {}
        }
        Ok(true)
    }

    pub(in crate::native::claude) fn claude_start_later(&mut self, id: &str) -> Result<()> {
        if self.claude.result_is_terminal {
            self.claude_finish_received_result()?;
        }
        if self.turn_running() {
            return Err(Error::new("Claude Code 下一输入开始时上一执行尚未结束"));
        }
        let later = self
            .claude
            .cancel
            .inputs
            .iter_mut()
            .find(|input| input.id == id)
            .and_then(|input| input.later.as_mut())
            .expect("tracked later input");
        let message = later.message.take().expect("pending later input");
        let stopping = later.stop;
        let replayed = later.replayed;
        later.write = None;
        self.claude_begin_input(id);
        if let Some(snapshot) = &mut self.snapshot {
            if self.detached.replaying {
                snapshot
                    .executions
                    .records
                    .retain(|record| record.message_ids.first().is_none_or(|first| first != id));
                snapshot.executions.detach(id);
            }
            snapshot.executions.begin(ExecutionKind::UserTurn, false);
        }
        if self.detached.replaying
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.messages.iter().any(|m| m.id == id))
        {
            let snapshot = self.snapshot.as_mut().unwrap();
            if let Some(previous) = snapshot.messages.iter_mut().find(|row| row.id == id) {
                previous.inherit_metadata(&message);
                snapshot.revision += 1;
            }
            snapshot.executions.attach(id);
        } else if replayed {
            self.historical_message(message);
        } else {
            self.message(message);
        }
        self.running();
        self.confirm_detached_input(id);
        self.claude_later_fact(id, ClaudeLaterState::Started);
        if stopping && !self.detached.replaying {
            self.claude_cancel()?;
        }
        Ok(())
    }

    pub(in crate::native) fn claude_poll_later_write(&mut self) {
        let mut fact = None;
        for input in &mut self.claude.cancel.inputs {
            if let Some(later) = &mut input.later
                && let Some(outcome) = later.write.as_ref().and_then(WriteReceipt::try_outcome)
                && !matches!(outcome, WriteOutcome::ObservationTimeout { .. })
            {
                later.write = None;
                match outcome {
                    WriteOutcome::NotWritten(_) => {
                        fact = Some((input.id.clone(), ClaudeLaterState::NotWritten));
                    }
                    WriteOutcome::Indeterminate(_) => {
                        later.state = ClaudeLaterState::Unknown;
                        fact = Some((input.id.clone(), later.state));
                    }
                    WriteOutcome::Written(_) => {
                        if let Some(message) = &mut later.message {
                            message.observe_time(crate::creation::unix_ms_now());
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some((id, state)) = fact {
            if state == ClaudeLaterState::NotWritten {
                self.claude.cancel.inputs.retain(|input| input.id != id);
            }
            self.claude_later_fact(&id, state);
        }
    }

    pub(in crate::native) fn claude_mark_later_stop(&mut self) {
        for input in &mut self.claude.cancel.inputs {
            if let Some(later) = &mut input.later {
                later.stop = true;
            }
        }
    }

    pub(in crate::native) fn claude_later_stopping(&self) -> bool {
        self.claude.cancel.inputs.iter().any(|input| {
            input
                .later
                .as_ref()
                .is_some_and(|later| later.stop && (later.message.is_some() || self.turn_running()))
        })
    }

    pub(in crate::native) fn claude_replay_later(
        &mut self,
        id: &str,
        content: &Value,
        timestamp: Option<i64>,
    ) -> bool {
        if self
            .claude
            .cancel
            .inputs
            .iter()
            .any(|input| input.id == id && input.later.is_some())
        {
            return true;
        }
        if !self.claude.background_followup_capable
            || !self.claude.cancel.cancel_queued_capable
            || self
                .claude
                .foreground
                .as_ref()
                .is_some_and(|command| command.id == id)
        {
            return false;
        }
        let mut message = Self::claude_user_message(id, claude_blocks(content, None));
        message.set_native_time(timestamp);
        self.claude_track_later(message, None);
        true
    }
}

impl TrackedInput {
    pub(super) fn later_pending(&self) -> bool {
        self.later
            .as_ref()
            .is_some_and(|later| later.message.is_some())
    }
}
