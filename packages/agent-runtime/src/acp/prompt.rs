use super::{Error, Result, rpc_error, wire};
use crate::{
    conversation::{ConversationSnapshot, RunState, RuntimeFailureKind, TurnOutcome},
    native::rpc::RpcClient,
    transport::WriteClass,
};
use serde_json::{Value, json};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

pub(crate) const FORCE_END_NOTICE: &str = "已强制结束运行时连接。本轮结果未知。";

pub(crate) fn cancel_prompt(rpc: &mut RpcClient, session_id: &str) -> Result<()> {
    rpc.notify_with_class(
        "session/cancel",
        &json!({"sessionId":session_id}),
        WriteClass::ProtocolReplyCancel,
    )
}

pub struct PromptReceipt {
    outcome: Receiver<PromptOutcome>,
}

pub enum PromptOutcome {
    Accepted {
        message_id: String,
    },
    Rejected {
        detail: String,
        rate_limit_reset_unix_ms: Option<i64>,
    },
    Indeterminate,
}

impl PromptReceipt {
    pub fn take(&mut self, retiring: bool) -> Option<PromptOutcome> {
        match self.outcome.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(TryRecvError::Empty) if !retiring => None,
            Err(_) => Some(PromptOutcome::Indeterminate),
        }
    }
}

pub(crate) struct PromptConfirmation {
    outcome: Sender<PromptOutcome>,
    message_id: Option<String>,
}

pub(crate) struct PromptEnd {
    pub(crate) notice: Option<String>,
    pub(crate) failure: Option<(RuntimeFailureKind, String)>,
    pub(crate) rejected_message_id: Option<String>,
    outcome: Option<TurnOutcome>,
}

impl PromptEnd {
    pub(crate) fn finish(self, snapshot: Option<&mut ConversationSnapshot>) -> RunState {
        if let Some(snapshot) = snapshot {
            snapshot.executions.finish(self.outcome);
        }
        if self.outcome == Some(TurnOutcome::Failed) {
            RunState::Failed
        } else {
            RunState::Idle
        }
    }
}

impl PromptConfirmation {
    pub(crate) fn start(slot: &mut Option<Self>) -> PromptReceipt {
        let (outcome, receipt) = mpsc::channel();
        *slot = Some(Self {
            outcome,
            message_id: None,
        });
        PromptReceipt { outcome: receipt }
    }

    pub(crate) fn dispatched(slot: &mut Option<Self>, message_id: &str) {
        if let Some(confirmation) = slot {
            confirmation.message_id = Some(message_id.into());
        }
    }

    pub(super) fn accept(slot: &mut Option<Self>) {
        if let Some(message_id) = slot.as_mut().and_then(|pending| pending.message_id.take())
            && let Some(receipt) = slot.take()
        {
            let _ = receipt.outcome.send(PromptOutcome::Accepted { message_id });
        }
    }

    pub(crate) fn reject(slot: &mut Option<Self>, error: &Error) {
        Self::refuse(slot, error.to_string(), None);
    }

    pub(super) fn refuse(
        slot: &mut Option<Self>,
        detail: String,
        rate_limit_reset_unix_ms: Option<i64>,
    ) {
        if let Some(receipt) = slot.take() {
            let _ = receipt.outcome.send(PromptOutcome::Rejected {
                detail,
                rate_limit_reset_unix_ms,
            });
        }
    }

    pub(crate) fn update(slot: &mut Option<Self>, update: &Value) {
        if matches!(
            update["sessionUpdate"].as_str(),
            Some(
                "user_message_chunk"
                    | "agent_message_chunk"
                    | "agent_thought_chunk"
                    | "tool_call"
                    | "tool_call_update"
                    | "plan"
            )
        ) {
            Self::accept(slot);
        }
    }

    pub(crate) fn settle(
        slot: &mut Option<Self>,
        response: &Value,
        agent: &str,
        rate_limit_reset_unix_ms: Option<i64>,
    ) -> Result<PromptEnd> {
        if let Some(error) = response.get("error") {
            let error = rpc_error(error)?;
            let detail = crate::conversation::sanitize_upstream_failure_text(&error.to_string());
            let failure = if error.code() == "authentication_required" {
                RuntimeFailureKind::Unauthorized
            } else {
                crate::conversation::classify_upstream_failure_text(&detail)
            };
            let rejected_message_id = slot.as_mut().and_then(|receipt| receipt.message_id.take());
            Self::refuse(slot, detail.clone(), rate_limit_reset_unix_ms);
            return Ok(PromptEnd {
                notice: None,
                failure: Some((failure, detail)),
                rejected_message_id,
                outcome: Some(TurnOutcome::Failed),
            });
        }
        use wire::StopReason::*;
        let reason = response["result"]["stopReason"]
            .as_str()
            .ok_or_else(|| Error::new("ACP prompt 响应缺少结束原因"))?;
        // An unrecognised reason still means the agent ended the turn; failing
        // the connection would discard a finished reply.
        let unknown;
        let (outcome, detail) = match serde_json::from_value::<wire::StopReason>(json!(reason)) {
            Ok(EndTurn) => (Some(TurnOutcome::Completed), None),
            Ok(Cancelled) => (Some(TurnOutcome::Cancelled), Some("本轮已取消。")),
            Ok(MaxTokens) => (None, Some("达到本轮输出上限。")),
            Ok(MaxTurnRequests) => (None, Some("达到本轮请求次数上限。")),
            Ok(Refusal) => (None, Some("拒绝本轮请求。")),
            _ => {
                unknown = format!("以未识别的原因（{reason}）结束了本轮。");
                (Some(TurnOutcome::Completed), Some(unknown.as_str()))
            }
        };
        Self::accept(slot);
        Ok(PromptEnd {
            notice: detail.map(|detail| format!("{agent} {detail}")),
            failure: None,
            rejected_message_id: None,
            outcome,
        })
    }
}
