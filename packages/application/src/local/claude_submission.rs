use super::*;
use execution_workers::{ExecutionSuccess, ExecutionTicket};
use velune_agent_runtime::native::ClaudeComposedAcceptance;
use velune_agent_runtime::send_plan::SendPlan;

/// What the user originally composed, kept until Claude starts the input so a cancel or a crash
/// can hand back the whole entry with its attachments instead of a text rebuild.
#[derive(Clone)]
pub(super) struct ClaudeOrigin {
    pub(super) turn: crate::ComposedTurn,
    pub(super) files: Option<crate::local::attachments::StagedAttachments>,
}

pub(super) struct ClaudeSubmission {
    origin: Option<ClaudeOrigin>,
    application: ExecutionTicket,
    message_id: String,
    selection: Option<crate::ModelSelection>,
    archive: Option<organization::ArchiveBasis>,
}

impl CoreRuntime {
    pub(super) fn try_start_claude_composed(
        &mut self,
        input: &pi::TurnInput,
        plan: &mut Option<SendPlan>,
        selection: Option<crate::ModelSelection>,
        resume_deadline: Option<std::time::Instant>,
        application: Option<ExecutionTicket>,
        archive: Option<organization::ArchiveBasis>,
    ) -> Option<Result<(), velune_agent_runtime::LiveError>> {
        if !matches!(&self.session.active_state, ActiveState::Native(native)
            if native.supports_claude_composed_acceptance())
        {
            return None;
        }
        let application = application?;
        let origin = self.session.claude_pending_origin.take();
        let plan = plan.take().expect("Claude send plan");
        if matches!(plan, SendPlan::Relaunch { .. }) && resume_deadline.is_none() {
            let input = input.clone();
            return Some(
                self.start_live_operation_with_outcome(
                    LiveOperation::ClaudeRelaunch,
                    move |state| {
                        let ActiveState::Native(native) = state else {
                            unreachable!("Claude relaunch owns its session")
                        };
                        match native.send_claude_composed_planned(&input, plan) {
                            Ok(message_id) => execution_workers::OperationOutcome::completed(Ok(
                                OperationCompletion::Claude(Box::new(ClaudeSubmission {
                                    origin,
                                    application,
                                    message_id,
                                    selection,
                                    archive,
                                })),
                            )),
                            Err(error) => {
                                Err(RuntimeError::context("Claude Code 重连后发送", error)).into()
                            }
                        }
                    },
                )
                .map_err(Into::into),
            );
        }
        let ActiveState::Native(native) = &mut self.session.active_state else {
            unreachable!("checked supported Claude session");
        };
        let sent = if let Some(deadline) = resume_deadline {
            native.resume_claude_composed(input, plan, deadline)
        } else {
            native.send_claude_composed_planned(input, plan)
        };
        Some(
            sent.map(|message_id| {
                self.session.claude_submission = Some(ClaudeSubmission {
                    origin,
                    application,
                    message_id,
                    selection,
                    archive,
                });
                self.mark_execution_started(application);
            })
            .map_err(Into::into),
        )
    }

    pub(super) fn advance_claude_submission(&mut self, retiring: bool) {
        let Some(mut submission) = self.session.claude_submission.take() else {
            return;
        };
        let result = match &mut self.session.active_state {
            ActiveState::Native(native) => match native.take_claude_composed_acceptance() {
                None if retiring => Err(execution_workers::retired_submission()),
                None => {
                    self.session.claude_submission = Some(submission);
                    return;
                }
                Some(ClaudeComposedAcceptance::Accepted { message_id })
                    if message_id == submission.message_id =>
                {
                    Ok(ExecutionSuccess::Submitted(Some(message_id)))
                }
                Some(ClaudeComposedAcceptance::Rejected { message_id, detail })
                    if message_id == submission.message_id =>
                {
                    Err(RuntimeError::invalid_message(format!(
                        "Claude Code 明确拒绝输入：{detail}"
                    )))
                }
                Some(ClaudeComposedAcceptance::Indeterminate { message_id, detail })
                    if message_id == submission.message_id =>
                {
                    Err(RuntimeError::operation_indeterminate(detail))
                }
                Some(_) => Err(RuntimeError::operation_indeterminate(
                    "Claude Code 输入回执身份与原提交不一致",
                )),
            },
            _ => Err(RuntimeError::operation_indeterminate(
                "Claude Code 确认输入前，原运行时连接已改变",
            )),
        };
        let archive = if result.is_ok() {
            if let Some(origin) = submission.origin.take() {
                self.session
                    .claude_origins
                    .push((submission.message_id.clone(), origin));
            }
            self.session.model_selection = Some(submission.selection);
            self.mark_turn_analytics_dispatched();
            self.apply_accepted_unarchive(submission.archive)
        } else {
            if matches!(&result, Err(RuntimeError::Invalid(..))) {
                self.session.transcript_projection.withdraw_request();
                self.abort_turn_analytics();
            }
            Ok(())
        };
        let result = Self::with_unarchive_result(result, archive);
        if !self.settle_restart_submission(submission.application, &result) {
            self.execution_results
                .insert(submission.application, result);
        }
    }

    /// Inputs Claude did not start (cancelled, or the process went away before acknowledging
    /// them) come back to the head of Velune's queue, paused, so the user resends or discards
    /// them instead of finding them silently executed or silently gone. The original entry is
    /// restored when it is still known; resending writes it again under a new uuid.
    pub(super) fn take_claude_returned_inputs(&mut self) {
        let (returned, live) = match &mut self.session.active_state {
            ActiveState::Native(native) => (
                native.take_claude_returned_inputs(),
                native.claude_unacknowledged_ids(),
            ),
            _ => return,
        };
        self.session
            .claude_origins
            .retain(|(id, _)| live.contains(id) || returned.iter().any(|r| &r.message_id == id));
        if returned.is_empty() {
            return;
        }
        let (Some(snapshot), Some(runtime_id)) = (
            self.current_snapshot(),
            self.session.execution_runtime_id().map(str::to_owned),
        ) else {
            return;
        };
        let selection = self.session.model_selection.clone().flatten();
        for input in returned.into_iter().rev() {
            let origin = self
                .session
                .claude_origins
                .iter()
                .position(|(id, _)| *id == input.message_id)
                .map(|index| self.session.claude_origins.remove(index).1);
            let (turn, files) = match origin {
                Some(origin) => (origin.turn, origin.files),
                None => (
                    crate::ComposedTurn {
                        ignore_daily_limit: false,
                        text: input.text,
                        attachments: Vec::new(),
                        effort: None,
                        permission_mode: None,
                    },
                    None,
                ),
            };
            let request = conversations::TurnRequest {
                question_id: None,
                submission_id: None,
                cohub_source: velune_agent_runtime::cohub::CohubPromptSource::PublicApi,
                source_runtime_id: snapshot.conversation.runtime_id.clone(),
                conversation_id: snapshot.conversation.id.clone(),
                runtime_id: runtime_id.clone(),
                selection: selection.clone(),
                turn,
            };
            self.session.send_queue.return_to_front(request, files);
        }
        self.session.send_queue.pause_after_stop();
    }
}
