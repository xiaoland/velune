use super::*;
use crate::transport::{WriteOutcome, WriteReceipt};
use std::time::Instant;

#[derive(Debug, PartialEq, Eq)]
pub enum ClaudeComposedAcceptance {
    Accepted { message_id: String },
    Rejected { message_id: String, detail: String },
    Indeterminate { message_id: String, detail: String },
}

pub(super) struct PendingPrompt {
    message: Message,
    write: Option<WriteReceipt>,
    deadline: Instant,
    reported_indeterminate: bool,
}

impl PendingPrompt {
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        (!self.reported_indeterminate).then_some(self.deadline)
    }

    pub(super) fn new(message: Message, write: WriteReceipt, deadline: Instant) -> Self {
        Self {
            message,
            write: Some(write),
            deadline,
            reported_indeterminate: false,
        }
    }

    fn write_outcome(&self) -> Option<WriteOutcome> {
        self.write.as_ref().and_then(WriteReceipt::try_outcome)
    }
}

impl NativeSession {
    pub fn supports_claude_composed_acceptance(&self) -> bool {
        self.config.kind == NativeKind::ClaudeCode && !self.side
    }

    pub fn send_claude_composed(&mut self, input: &crate::TurnInput) -> Result<String> {
        let plan = self.plan_input(input);
        self.send_claude_composed_planned(input, plan)
    }

    pub fn send_claude_composed_planned(
        &mut self,
        input: &crate::TurnInput,
        plan: SendPlan,
    ) -> Result<String> {
        self.submit_claude_composed(input, plan, None)
    }

    pub fn resume_claude_composed(
        &mut self,
        input: &crate::TurnInput,
        plan: SendPlan,
        deadline: Instant,
    ) -> Result<String> {
        self.submit_claude_composed(input, plan, Some(deadline))
    }

    fn submit_claude_composed(
        &mut self,
        input: &crate::TurnInput,
        plan: SendPlan,
        resume_deadline: Option<Instant>,
    ) -> Result<String> {
        if !self.supports_claude_composed_acceptance() {
            return Err(Error::new("Claude Code 不支持此发送确认路径"));
        }
        if self.claude.composed_prompt.is_some() || self.claude.composed_acceptance.is_some() {
            return Err(Error::with_code(
                "Claude Code 上一次发送确认尚未处理",
                "operation_pending",
            ));
        }
        let message_id = claude::claude_uuid()?;
        self.start_turn(
            input,
            plan,
            turns::TurnStart::ClaudeComposed {
                message_id: &message_id,
                resume_deadline,
            },
        )?;
        Ok(message_id)
    }

    pub fn take_claude_composed_acceptance(&mut self) -> Option<ClaudeComposedAcceptance> {
        self.claude.composed_acceptance.take()
    }

    pub(super) fn claude_observe_composed_acceptance(&mut self, record: &Value) {
        // queued already proves Claude holds the input while a notification turn runs; it
        // may be a long time before started. cancelled before started proves it was dropped.
        let state = record["state"].as_str().unwrap_or_default();
        if record["type"] != "command_lifecycle"
            || !matches!(state, "queued" | "started" | "cancelled")
            || record["session_id"].as_str() != self.native_id.as_deref()
        {
            return;
        }
        let Some(prompt) = self
            .claude
            .composed_prompt
            .take_if(|prompt| record["command_uuid"].as_str() == Some(prompt.message.id.as_str()))
        else {
            return;
        };
        if state == "cancelled" {
            if !prompt.reported_indeterminate {
                self.claude.composed_acceptance = Some(ClaudeComposedAcceptance::Rejected {
                    message_id: prompt.message.id,
                    detail: "Claude Code 在开始前取消了该输入".into(),
                });
            }
            return;
        }
        if !prompt.reported_indeterminate {
            self.claude.composed_acceptance = Some(ClaudeComposedAcceptance::Accepted {
                message_id: prompt.message.id.clone(),
            });
        }
        let mut message = prompt.message;
        message.set_native_time(crate::activity::record_unix_ms(record));
        if state == "queued" {
            self.claude_track_input(&message, false);
            message.delivery = MessageDelivery::Written;
        }
        if !message.blocks.is_empty() {
            self.message(message);
        }
    }

    pub(super) fn claude_poll_composed_send(&mut self) {
        let Some(prompt) = &mut self.claude.composed_prompt else {
            return;
        };
        match prompt.write_outcome() {
            Some(WriteOutcome::NotWritten(error)) => {
                let prompt = self
                    .claude
                    .composed_prompt
                    .take()
                    .expect("pending Claude input");
                if !prompt.reported_indeterminate {
                    self.claude.composed_acceptance = Some(ClaudeComposedAcceptance::Rejected {
                        message_id: prompt.message.id,
                        detail: error.to_string(),
                    });
                }
                self.claude.foreground = None;
                self.settle(RunState::Idle);
                return;
            }
            Some(WriteOutcome::Written(_)) => {
                prompt.message.observe_time(crate::creation::unix_ms_now());
                prompt.write = None;
            }
            Some(WriteOutcome::Indeterminate(error)) => {
                prompt.write = None;
                self.claude_report_indeterminate_composed_send(error.to_string());
                return;
            }
            Some(WriteOutcome::ObservationTimeout { .. }) | None => {}
        }
        if Instant::now() >= prompt.deadline {
            self.claude_report_indeterminate_composed_send("等待 Claude Code 接收确认超时".into());
        }
    }

    fn claude_report_indeterminate_composed_send(&mut self, detail: String) {
        if let Some(prompt) = &mut self.claude.composed_prompt
            && !prompt.reported_indeterminate
        {
            prompt.reported_indeterminate = true;
            self.claude.composed_acceptance = Some(ClaudeComposedAcceptance::Indeterminate {
                message_id: prompt.message.id.clone(),
                detail,
            });
        }
    }

    pub(super) fn claude_finish_unconfirmed_composed_send(&mut self) {
        let Some(prompt) = self.claude.composed_prompt.take() else {
            return;
        };
        if prompt.reported_indeterminate {
            return;
        }
        self.claude.composed_acceptance = Some(match prompt.write_outcome() {
            Some(WriteOutcome::NotWritten(error)) => ClaudeComposedAcceptance::Rejected {
                message_id: prompt.message.id,
                detail: error.to_string(),
            },
            _ => ClaudeComposedAcceptance::Indeterminate {
                message_id: prompt.message.id,
                detail: "Claude Code 已结束当前输入，未收到接收确认".into(),
            },
        });
    }
}
