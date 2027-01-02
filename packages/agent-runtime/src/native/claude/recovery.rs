//! What happens to inputs and turns around an interrupt: queued inputs that must not run
//! silently, an interrupt that never ends the turn, steer echoes, and the idle read-back.
use super::*;
use std::time::{Duration, Instant};
mod later;
pub use later::{ClaudeLaterFact, ClaudeLaterState};

const INTERRUPT_GRACE: Duration = Duration::from_secs(10);
const PROBE_GRACE: Duration = Duration::from_secs(15);
const CANCEL_QUEUED_CAPABILITY: &str = "interrupt_cancel_queued_v1";

/// An input Claude accepted but had not started when the user cancelled; Velune's own queue
/// takes it back so the user can resend or discard it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeReturnedInput {
    pub message_id: String,
    pub text: String,
    /// The process went away before acknowledging it, so it may have been received. False when
    /// Claude itself reported that the input never started.
    pub unconfirmed: bool,
}

struct TrackedInput {
    id: String,
    text: String,
    steer: bool,
    later: Option<later::LaterInput>,
}

#[derive(Default)]
pub(in crate::native) struct CancelState {
    pub(in crate::native) deadline: Option<Instant>,
    request_id: Option<String>,
    cancel_queued_capable: bool,
    /// Written to Claude and not yet acknowledged (prompt: started; steer: echoed).
    inputs: Vec<TrackedInput>,
    returned: Vec<ClaudeReturnedInput>,
    later_facts: Vec<ClaudeLaterFact>,
    pub(in crate::native) probe: Option<(String, Instant)>,
}

impl NativeSession {
    pub fn take_claude_returned_inputs(&mut self) -> Vec<ClaudeReturnedInput> {
        std::mem::take(&mut self.claude.cancel.returned)
    }

    /// Ids of inputs written to Claude and not yet acknowledged.
    pub fn claude_unacknowledged_ids(&self) -> Vec<String> {
        self.claude
            .cancel
            .inputs
            .iter()
            .filter(|input| input.later.is_none() || input.later_pending())
            .map(|input| input.id.clone())
            .collect()
    }

    pub(in crate::native) fn claude_track_input(&mut self, message: &Message, steer: bool) {
        if steer {
            self.claude.steers.insert(message.id.clone());
        }
        let text: String = message
            .blocks
            .iter()
            .filter_map(|block| match block {
                MessageBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.claude.cancel.inputs.push(TrackedInput {
            id: message.id.clone(),
            text,
            steer,
            later: None,
        });
    }

    fn claude_set_delivery(&mut self, id: &str, delivery: MessageDelivery) {
        let Some(mut message) = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.messages.iter().find(|m| m.id == id).cloned())
        else {
            return;
        };
        if message.delivery != delivery {
            message.delivery = delivery;
            self.publish_message(message, false);
        }
    }

    pub(super) fn claude_confirm_input(&mut self, id: &str) {
        let inputs = &mut self.claude.cancel.inputs;
        if let Some(position) = inputs
            .iter()
            .position(|input| input.id == id && input.later.is_none())
        {
            inputs.remove(position);
            self.claude_set_delivery(id, MessageDelivery::Confirmed);
        }
    }

    /// Tracks which accepted inputs Claude has not started yet, and the capability it declares.
    pub(super) fn claude_observe_input_record(&mut self, record: &Value) -> Result<()> {
        let cancel = &mut self.claude.cancel;
        match (record["type"].as_str(), record["subtype"].as_str()) {
            (Some("system"), Some("init")) => {
                cancel.cancel_queued_capable = record["capabilities"]
                    .as_array()
                    .is_some_and(|list| list.iter().any(|c| c == CANCEL_QUEUED_CAPABILITY));
            }
            (Some("assistant" | "stream_event"), _) => self.claude_reply_stamp(record)?,
            (Some("command_lifecycle"), _) => {
                let Some(id) = record["command_uuid"].as_str() else {
                    return Ok(());
                };
                if self.claude_later_lifecycle(id, record)? {
                    return Ok(());
                }
                match record["state"].as_str() {
                    Some("started") => {
                        self.claude_confirm_input(id);
                        self.claude_accept_steer(id)?;
                    }
                    Some("completed") => self.claude_confirm_input(id),
                    Some("cancelled") => self.claude_return_inputs(|input| input.id == id, false),
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Hands inputs back to the caller and marks their rows as not confirmed.
    fn claude_return_inputs(&mut self, matches: impl Fn(&TrackedInput) -> bool, unconfirmed: bool) {
        let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.claude.cancel.inputs)
            .into_iter()
            .partition(|input| matches(input));
        self.claude.cancel.inputs = kept;
        for input in taken {
            if input.later.is_some() {
                if input.later_pending() {
                    self.claude_later_fact(
                        &input.id,
                        if unconfirmed {
                            ClaudeLaterState::Unknown
                        } else {
                            ClaudeLaterState::Cancelled
                        },
                    );
                }
                continue;
            }
            self.claude.steers.remove(&input.id);
            self.claude_set_delivery(&input.id, MessageDelivery::Unconfirmed);
            self.claude.cancel.returned.push(ClaudeReturnedInput {
                message_id: input.id,
                text: input.text,
                unconfirmed,
            });
        }
    }

    /// The process is gone or about to be: nothing written to it can be assumed received.
    pub(in crate::native) fn claude_unconfirm_inputs(&mut self) {
        self.claude_return_inputs(|_| true, true);
        self.claude.steers.clear();
    }

    fn claude_interrupt_request(&self) -> Value {
        let cancel = &self.claude.cancel;
        if self.claude_later_pending()
            || cancel.cancel_queued_capable && cancel.inputs.iter().any(|input| !input.steer)
        {
            json!({"subtype":"interrupt","cancel_queued":true})
        } else {
            json!({"subtype":"interrupt"})
        }
    }

    /// A direct child answers in line, so a rejected interrupt reaches the caller as an error.
    /// A detached turn must not block the calling thread: it sends the request and lets
    /// `claude_control_response` read the receipt later.
    pub(in crate::native) fn claude_start_interrupt(&mut self) -> Result<()> {
        if self.detached_handle().is_some() {
            return self.claude_start_interrupt_async(Instant::now() + rpc::CONTROL_TIMEOUT);
        }
        self.claude_mark_later_stop();
        let request = self.claude_interrupt_request();
        match self
            .rpc
            .claude_control_with_class(request, crate::transport::WriteClass::ProtocolReplyCancel)
        {
            Ok(receipt) => self.claude_interrupt_receipt(&receipt),
            Err(error) => {
                if self.claude_later_stopping() {
                    self.claude_fail_later_stop();
                }
                return Err(error);
            }
        }
        self.claude.cancel.deadline = Some(Instant::now() + INTERRUPT_GRACE);
        Ok(())
    }

    pub(in crate::native) fn claude_start_interrupt_async(
        &mut self,
        deadline: Instant,
    ) -> Result<()> {
        self.claude_mark_later_stop();
        let request = self.claude_interrupt_request();
        self.claude.cancel.deadline = Some(Instant::now() + INTERRUPT_GRACE);
        let id = self.rpc.begin_claude_control(
            &request,
            crate::transport::WriteClass::ProtocolReplyCancel,
            deadline,
        )?;
        self.claude.cancel.request_id = Some(id);
        Ok(())
    }

    fn claude_fail_later_stop(&mut self) {
        self.claude_unconfirm_inputs();
        if self.detached_handle().is_some() && self.cancel_detached_process().is_ok() {
            self.notice("Claude Code 未能撤回排队输入，已终止独立进程。");
        } else {
            self.fail_connection("Claude Code 未能撤回排队输入");
        }
    }

    pub(in crate::native) fn claude_interrupt_receipt(&mut self, response: &Value) {
        let ids = |key: &str| -> Vec<String> {
            response[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|id| id.as_str().map(str::to_owned))
                .collect()
        };
        let cancelled = ids("cancelled");
        self.claude_return_inputs(|input| cancelled.contains(&input.id), false);
        let still_queued = ids("still_queued");
        if still_queued
            .iter()
            .any(|id| self.claude_later_holds(Some(id)))
        {
            self.claude_fail_later_stop();
            return;
        }
        let running_after: Vec<_> = self
            .claude
            .cancel
            .inputs
            .iter()
            .filter(|input| !input.steer && still_queued.contains(&input.id))
            .map(|input| input.text.clone())
            .collect();
        if !running_after.is_empty() {
            // Without the cancel_queued capability these cannot be withdrawn from Claude;
            // returning them would run them twice, so say so instead.
            self.notice(&format!(
                "Claude Code 无法撤回已排队的输入，中断后会继续执行：{}",
                running_after.join(" / ")
            ));
        }
    }

    pub(super) fn claude_control_response(&mut self, record: &Value) -> Result<()> {
        let response = &record["response"];
        let id = response["request_id"].as_str();
        if id.is_some() && id == self.claude.cancel.request_id.as_deref() {
            self.claude.cancel.request_id = None;
            if response["subtype"] == "success" {
                self.claude_interrupt_receipt(&response["response"]);
            } else {
                let native = response["error"].as_str().unwrap_or_default();
                self.notice(&format!("Claude Code 拒绝中断：{native}"));
                if self.claude_later_stopping() {
                    self.claude_fail_later_stop();
                }
            }
        } else if id.is_some() && id == self.claude.cancel.probe.as_ref().map(|(id, _)| id.as_str())
        {
            self.claude.cancel.probe = None;
            self.notice("Claude Code 未上报空闲状态，但进程仍有响应；已按已返回的结果收口。");
            self.claude_session_state_changed(&json!("idle"))?;
        }
        Ok(())
    }

    pub(in crate::native) fn claude_check_interrupt_timeout(&mut self) {
        let Some(at) = self.claude.cancel.deadline else {
            return;
        };
        let stopping = self
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.run_state == RunState::Stopping);
        if !stopping && !self.claude_later_stopping() {
            self.claude.cancel.deadline = None;
        } else if at <= Instant::now() {
            self.claude.cancel.deadline = None;
            let background = self.has_background_work();
            let lost = self
                .claude
                .cancel
                .inputs
                .iter()
                .filter(|input| input.later.is_none())
                .count();
            self.claude_unconfirm_inputs();
            if self.detached_handle().is_some() {
                if self.cancel_detached_process().is_err() {
                    self.fail_connection("Claude Code 中断后无法终止独立进程");
                }
            } else {
                self.fail_connection("Claude Code 已接受中断但当前轮次仍未结束");
            }
            let mut text =
                "Claude Code 已接受中断但当前轮次仍未结束，已终止运行时进程；可恢复会话继续。"
                    .to_owned();
            if background {
                text.push_str("进行中的后台任务随进程中断。");
            }
            if lost > 0 {
                text.push_str(&format!("{lost} 条输入未确认送达，已退回队列。"));
            }
            self.notice(&text);
        }
    }

    pub(in crate::native) fn claude_probe_deadline(&self) -> Option<Instant> {
        self.claude.cancel.probe.as_ref().map(|(_, at)| *at)
    }

    /// Claude stayed silent after the result. A live control channel proves the process is fine
    /// and only the idle report is missing; otherwise the failure says which one it is.
    pub(in crate::native) fn claude_check_terminal_timeout(&mut self) {
        let now = Instant::now();
        if let Some((_, by)) = &self.claude.cancel.probe {
            if *by <= now {
                self.claude.cancel.probe = None;
                self.claude_fail_after_result(
                    "Claude Code 返回结果后状态未更新，且控制请求无应答；请检查原生运行时状态。",
                );
            }
            return;
        }
        if self.claude_terminal_deadline().is_some_and(|at| at <= now) {
            match self.rpc.begin_claude_control(
                &json!({"subtype":"get_settings"}),
                crate::transport::WriteClass::Ordinary,
                now + rpc::CONTROL_TIMEOUT,
            ) {
                Ok(id) => self.claude.cancel.probe = Some((id, now + PROBE_GRACE)),
                Err(_) => self
                    .claude_fail_after_result("Claude Code 进程已无法写入；返回结果后未确认空闲。"),
            }
        }
    }

    fn claude_fail_after_result(&mut self, text: &str) {
        self.claude.result = None;
        self.claude.result_is_terminal = false;
        self.claude.safety_stopped = false;
        self.fail_connection(text);
        self.notice(text);
    }

    /// With --replay-user-messages Claude echoes each stdin user frame once it has read it.
    pub(super) fn claude_user_echo(&mut self, record: &Value) -> Result<()> {
        let Some(id) = record["uuid"].as_str() else {
            return Ok(());
        };
        if let Some(timestamp) = crate::activity::record_unix_ms(record)
            && let Some(snapshot) = &mut self.snapshot
            && let Some(message) = snapshot.messages.iter_mut().find(|m| m.id == id)
            && (message.timestamp_is_observed || message.timestamp_unix_ms.is_none())
        {
            message.set_native_time(Some(timestamp));
            snapshot.revision += 1;
        }
        if self.claude.steers.contains(id) {
            self.claude_confirm_input(id);
            self.claude_accept_steer(id)?;
        }
        Ok(())
    }
}
