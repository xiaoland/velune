use super::*;
use execution_workers::{ExecutionSuccess, ExecutionTicket};
use velune_agent_runtime::acp::{PromptOutcome, PromptReceipt};

pub(super) struct RpcSubmission {
    pub(super) application: ExecutionTicket,
    pub(super) receipt: PromptReceipt,
    pub(super) is_steer: bool,
    pub(super) selection: Option<crate::ModelSelection>,
    pub(super) archive: Option<organization::ArchiveBasis>,
}

impl CoreRuntime {
    pub(super) fn advance_rpc_submission(&mut self, retiring: bool) {
        let Some(submission) = &mut self.session.rpc_submission else {
            return;
        };
        let Some(outcome) = submission.receipt.take(retiring) else {
            return;
        };
        let submission = self
            .session
            .rpc_submission
            .take()
            .expect("pending ACP submission");
        let result = match outcome {
            PromptOutcome::Accepted { message_id } if submission.is_steer => {
                Ok(ExecutionSuccess::Submitted(Some(message_id)))
            }
            PromptOutcome::Accepted { message_id } => {
                self.session.model_selection = Some(submission.selection);
                self.mark_turn_analytics_dispatched();
                let archive = self.apply_accepted_unarchive(submission.archive);
                Self::with_unarchive_result(
                    Ok(ExecutionSuccess::Submitted(Some(message_id))),
                    archive,
                )
            }
            PromptOutcome::Rejected {
                detail,
                rate_limit_reset_unix_ms,
            } => {
                if !submission.is_steer {
                    self.session.transcript_projection.withdraw_request();
                    self.abort_turn_analytics();
                }
                Err(match rate_limit_reset_unix_ms {
                    Some(reset_unix_ms) => RuntimeError::RateLimited {
                        detail,
                        reset_unix_ms,
                        origin: std::panic::Location::caller(),
                    },
                    None => RuntimeError::invalid_message(format!("ACP 明确拒绝输入：{detail}")),
                })
            }
            PromptOutcome::Indeterminate => Err(RuntimeError::operation_indeterminate(
                "原 ACP 输入未取得可归属的接纳回执",
            )),
        };
        self.execution_results
            .insert(submission.application, result);
    }
}
