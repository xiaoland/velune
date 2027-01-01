use super::{CommandReply, owner::Owner};
use crate::local::{attachments::StagedAttachments, execution_workers::ExecutionSuccess};
use crate::{ClientViewId, Command, Error, ExecutionContext, Failure, Response};
use std::collections::{BTreeMap, VecDeque};
use velune_agent_runtime::probe::ProbeCancellation;
use velune_application_api::{
    ComposerInputOperation, ComposerInputUpdate, ComposerPromotion, ExecutionCommandKind,
    FirstTurnComposer,
};

struct PendingExecutionReply {
    dispatch_failure: Option<Failure>,
    delivery: ExecutionReplyDelivery,
    reply: CommandReply,
}

enum ExecutionReplyDelivery {
    Conversation(Box<ConversationExecutionReply>),
    HandoffCancellation,
    AcpConfig {
        remote: bool,
        conversation_id: String,
    },
    PreparedHandoff {
        work_id: String,
        conversation: Box<ConversationExecutionReply>,
    },
}

struct ConversationExecutionReply {
    view: ClientViewId,
    view_created: u64,
    context: Option<ExecutionContext>,
    runtime_id: String,
    conversation_id: String,
    creation: bool,
    submission: bool,
    address: Result<crate::local::execution_workers::ExecutionReplyAddress, Failure>,
    response: fn(crate::SnapshotResult) -> Response,
    first_turn_composer: Option<DeferredCohubComposer>,
    cancel: Option<PendingCancel>,
}

struct PendingCancel {
    observed_turn: Option<String>,
    joined: Vec<CommandReply>,
}

#[derive(Clone)]
pub(super) struct DeferredCohubComposer {
    pub(super) composer: FirstTurnComposer,
    pub(super) submission_id: Option<String>,
    pub(super) reply: std::sync::mpsc::Sender<ComposerInputUpdate>,
}

#[derive(Clone)]
pub(super) struct LiveExecution {
    pub(super) kind: ExecutionCommandKind,
    pub(super) runtime_id: String,
    pub(super) conversation_id: String,
    pub(super) first_turn_composer: Option<Box<DeferredCohubComposer>>,
}

/// The same command survives file staging and, for edits, a history read.
pub(super) struct StagedLiveCommand {
    pub(super) execution: LiveExecution,
    pub(super) view: ClientViewId,
    pub(super) context: Option<ExecutionContext>,
    pub(super) command: Command,
    pub(super) cancellation: Option<ProbeCancellation>,
    pub(super) reply: CommandReply,
    pub(super) files: Option<StagedAttachments>,
}

pub(super) struct PreparedHandoffReply {
    pub(super) work_id: String,
    pub(super) view: ClientViewId,
    pub(super) runtime_id: String,
    pub(super) conversation_id: String,
    pub(super) dispatch_failure: Option<Failure>,
    pub(super) reply: CommandReply,
}

struct WaitingAcpConfig {
    staged: StagedLiveCommand,
    view_created: u64,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

#[derive(Default)]
pub(super) struct ExecutionReplies {
    pending: BTreeMap<crate::local::execution_workers::ExecutionTicket, PendingExecutionReply>,
    acp_config_waiting: BTreeMap<String, VecDeque<WaitingAcpConfig>>,
}

impl ExecutionReplies {
    fn writing_acp_config(&self, id: &str) -> bool {
        self.pending.values().any(|pending| {
            matches!(
                &pending.delivery,
                ExecutionReplyDelivery::AcpConfig { conversation_id, .. } if conversation_id == id
            )
        })
    }

    pub(super) fn pending_operation_ids(&self) -> Vec<String> {
        self.pending
            .values()
            .map(|pending| match &pending.delivery {
                ExecutionReplyDelivery::Conversation(conversation) => {
                    conversation.conversation_id.clone()
                }
                ExecutionReplyDelivery::PreparedHandoff { work_id, .. } => work_id.clone(),
                ExecutionReplyDelivery::AcpConfig {
                    conversation_id, ..
                } => conversation_id.clone(),
                ExecutionReplyDelivery::HandoffCancellation => "handoff_cancellation".into(),
            })
            .collect()
    }

    pub(super) fn register_handoff_cancellation(
        &mut self,
        ticket: crate::local::execution_workers::ExecutionTicket,
        dispatch_failure: Option<Failure>,
        reply: CommandReply,
    ) {
        self.pending.insert(
            ticket,
            PendingExecutionReply {
                dispatch_failure,
                delivery: ExecutionReplyDelivery::HandoffCancellation,
                reply,
            },
        );
    }
}

impl Owner {
    pub(super) fn register_prepared_handoff(
        &mut self,
        ticket: crate::local::execution_workers::ExecutionTicket,
        handoff: PreparedHandoffReply,
    ) {
        let PreparedHandoffReply {
            work_id,
            view,
            runtime_id,
            conversation_id,
            dispatch_failure,
            reply,
        } = handoff;
        let address = self
            .application
            .runtime
            .execution_reply_address(&runtime_id, &conversation_id)
            .map_err(Failure::from);
        let conversation = ConversationExecutionReply {
            view_created: self.views.incarnation(&view).unwrap_or_default(),
            view,
            context: None,
            runtime_id,
            conversation_id,
            address,
            creation: false,
            submission: true,
            response: Response::SendPreparedHandoff,
            first_turn_composer: None,
            cancel: None,
        };
        self.execution_replies.pending.insert(
            ticket,
            PendingExecutionReply {
                dispatch_failure,
                delivery: ExecutionReplyDelivery::PreparedHandoff {
                    work_id,
                    conversation: Box::new(conversation),
                },
                reply,
            },
        );
    }

    pub(super) fn execute_live_command(&mut self, staged: StagedLiveCommand) {
        if staged.execution.kind == ExecutionCommandKind::AcpConfig
            && self
                .execution_replies
                .writing_acp_config(&staged.execution.conversation_id)
        {
            let view_created = self
                .views
                .incarnation(&staged.view)
                .expect("command view retained");
            self.execution_replies
                .acp_config_waiting
                .entry(staged.execution.conversation_id.clone())
                .or_default()
                .push_back(WaitingAcpConfig {
                    staged,
                    view_created,
                    dispatch: tracing::dispatcher::get_default(Clone::clone),
                    span: tracing::Span::current(),
                });
            return;
        }
        let observed_turn = match &staged.command {
            Command::Cancel { .. } => Some(None),
            Command::CancelObservedTurn { turn_id, .. } => Some(Some(turn_id.as_str())),
            _ => None,
        };
        if let Some(observed_turn) = observed_turn
            && (observed_turn.is_some()
                || self
                    .application
                    .runtime
                    .live_operation_holds_session(&staged.execution.conversation_id))
            && let Some(pending) = self
                .execution_replies
                .pending
                .values_mut()
                .find_map(|reply| {
                    let ExecutionReplyDelivery::Conversation(conversation) = &mut reply.delivery
                    else {
                        return None;
                    };
                    let same_context = conversation
                        .context
                        .as_ref()
                        .map(|context| context.expected_revision)
                        == staged
                            .context
                            .as_ref()
                            .map(|context| context.expected_revision);
                    let same_target = conversation.runtime_id == staged.execution.runtime_id
                        && conversation.conversation_id == staged.execution.conversation_id;
                    let same_view = conversation.view == staged.view
                        && self
                            .views
                            .is_current(&conversation.view, conversation.view_created);
                    conversation.cancel.as_mut().filter(|cancel| {
                        same_context
                            && same_target
                            && same_view
                            && cancel.observed_turn.as_deref() == observed_turn
                    })
                })
        {
            pending.joined.push(staged.reply);
            return;
        }
        let cancel = observed_turn.map(|turn_id| PendingCancel {
            observed_turn: turn_id.map(str::to_owned),
            joined: Vec::new(),
        });
        let StagedLiveCommand {
            execution,
            view,
            context,
            command,
            cancellation,
            reply,
            files,
        } = staged;
        let LiveExecution {
            kind,
            runtime_id,
            conversation_id,
            first_turn_composer,
        } = execution;
        let creation = kind == ExecutionCommandKind::Create;
        if let Some(deferred) = &first_turn_composer
            && let Err(error) = self
                .application
                .composer
                .validate_first_turn_composer(&deferred.composer)
        {
            let _ = reply.send(Err(Failure::from(error)));
            return;
        }
        if let Err(error) = self.application.runtime.begin_execution_command(kind) {
            let _ = reply.send(Err(Failure::from(error)));
            return;
        }
        self.application.runtime.submission_cancellation = cancellation
            .filter(|_| kind.is_submission())
            .map(|flag| (conversation_id.clone(), flag));
        // A checked rebuild hands its history to the worker before returning the ticket.
        let edit_address = (kind == ExecutionCommandKind::Edit)
            .then(|| {
                self.application
                    .runtime
                    .execution_reply_address(&runtime_id, &conversation_id)
                    .ok()
            })
            .flatten();
        let result = self.execute_with_files(view.clone(), context.clone(), command, files);
        self.application.runtime.submission_cancellation = None;
        if let Some(ticket) = self.application.runtime.finish_execution_command() {
            let (reply_runtime, reply_conversation) = if let Ok(reply) = &result
                && let Response::EditMessage(edit) = &reply.response
                && let Some(snapshot) = &edit.snapshot
            {
                (&snapshot.conversation.runtime_id, &snapshot.conversation.id)
            } else {
                (&runtime_id, &conversation_id)
            };
            let delivery = if let Some(response) = kind.response() {
                let view_created = self
                    .views
                    .incarnation(&view)
                    .expect("command view retained");
                let address = if creation {
                    self.application.runtime.execution_creation_address(ticket)
                } else if reply_runtime == &runtime_id
                    && reply_conversation == &conversation_id
                    && let Some(address) = edit_address.filter(|address| address.belongs_to(ticket))
                {
                    Ok(address)
                } else {
                    self.application
                        .runtime
                        .execution_reply_address(reply_runtime, reply_conversation)
                }
                .map_err(Failure::from);
                ExecutionReplyDelivery::Conversation(Box::new(ConversationExecutionReply {
                    view,
                    view_created,
                    context,
                    runtime_id: reply_runtime.clone(),
                    conversation_id: reply_conversation.clone(),
                    address,
                    creation,
                    submission: kind.is_submission(),
                    response,
                    first_turn_composer: first_turn_composer.map(|composer| *composer),
                    cancel,
                }))
            } else {
                ExecutionReplyDelivery::AcpConfig {
                    remote: context.is_some(),
                    conversation_id,
                }
            };
            self.execution_replies.pending.insert(
                ticket,
                PendingExecutionReply {
                    dispatch_failure: result.err(),
                    delivery,
                    reply,
                },
            );
        } else {
            let _ = reply.send(result);
        }
    }

    fn resume_acp_config(&mut self, id: &str) {
        let Some(mut queue) = self.execution_replies.acp_config_waiting.remove(id) else {
            return;
        };
        while let Some(WaitingAcpConfig {
            staged,
            view_created,
            dispatch,
            span,
        }) = queue.pop_front()
        {
            if !self.views.is_current(&staged.view, view_created) {
                let _ = staged.reply.send(Err(Failure::new(
                    crate::FailureClass::Stale,
                    "ACP 配置等待期间会话视图已关闭，请重新打开会话再修改配置",
                )
                .with_code("acp_config_view_closed")));
                continue;
            }
            tracing::dispatcher::with_default(&dispatch, || {
                span.in_scope(|| self.execute_live_command(staged))
            });
            if self.execution_replies.writing_acp_config(id) {
                if !queue.is_empty() {
                    self.execution_replies
                        .acp_config_waiting
                        .insert(id.to_owned(), queue);
                }
                break;
            }
        }
    }

    pub(super) fn finish_execution_commands(&mut self) {
        // A Cohub first-turn association can write the same composer catalog.
        if self.storage.composer_pending {
            return;
        }
        for (ticket, conversation_id) in self.application.runtime.take_cohub_created_identities() {
            let Some(pending) = self.execution_replies.pending.get_mut(&ticket) else {
                continue;
            };
            let ExecutionReplyDelivery::Conversation(execution) = &mut pending.delivery else {
                continue;
            };
            let Some(DeferredCohubComposer {
                composer,
                submission_id,
                reply,
            }) = execution.first_turn_composer.take()
            else {
                continue;
            };
            let result = self.application.composer.update(
                ComposerInputOperation::PromoteWithTarget {
                    promotion: ComposerPromotion {
                        input_id: composer.input_id,
                        owner_id: composer.owner_id,
                        conversation_id,
                        runtime_id: execution.runtime_id.clone(),
                        choices: composer.choices,
                        source_draft_id: composer.source_draft_id,
                        submission_id,
                    },
                },
                "",
            );
            match result {
                Ok(update) => {
                    self.revision.0 = self.revision.0.wrapping_add(1);
                    let _ = reply.send(update);
                }
                Err(error) => {
                    tracing::warn!(target: "velune_application", event = "cohub_composer_association_failed", detail = %error);
                }
            }
        }
        for (ticket, result) in self.application.runtime.drain_execution_results() {
            use velune_application_api::{ContinuationDispatch, SubmissionReceipt};
            let mut continuation = self.application.runtime.take_continuation_reply(ticket);
            if let Some(receipt) = &mut continuation {
                receipt.dispatch = match &result {
                    Ok(ExecutionSuccess::Cohub {
                        receipt: Some(SubmissionReceipt::Queued { queue_id }),
                        ..
                    }) => ContinuationDispatch::Queued {
                        queue_id: queue_id.clone(),
                    },
                    Ok(_) => ContinuationDispatch::Accepted { diagnostic: None },
                    Err(error) => {
                        crate::local::continuation_commit::continuation_dispatch_failure(error)
                    }
                };
            }
            let Some(PendingExecutionReply {
                dispatch_failure,
                delivery,
                reply,
            }) = self.execution_replies.pending.remove(&ticket)
            else {
                if let Err(error) = result {
                    tracing::warn!(target: "velune_application", event = "runtime_operation_failed", detail = %error);
                }
                continue;
            };
            let (mut pending, prepared) = match delivery {
                ExecutionReplyDelivery::Conversation(pending) => (pending, None),
                ExecutionReplyDelivery::PreparedHandoff {
                    work_id,
                    conversation,
                } => (conversation, Some(work_id)),
                ExecutionReplyDelivery::AcpConfig {
                    remote,
                    conversation_id,
                } => {
                    let result = result.map_err(Failure::from).and_then(|success| {
                        let ExecutionSuccess::AcpConfig(options) = success else {
                            unreachable!("ACP configuration ticket")
                        };
                        self.response_for(remote, Response::SetAcpSessionConfig(options))
                    });
                    let _ = reply.send(result);
                    self.resume_acp_config(&conversation_id);
                    continue;
                }
                ExecutionReplyDelivery::HandoffCancellation => {
                    let result = result.map_err(Failure::from).and_then(|_| {
                        if let Some(error) = dispatch_failure {
                            return Err(error);
                        }
                        self.handoff_cancelled_response()
                    });
                    let _ = reply.send(result);
                    continue;
                }
            };
            let continuation_failure = result
                .as_ref()
                .ok()
                .and_then(ExecutionSuccess::submission_failure);
            let prepared_execution = prepared.as_ref().and_then(|_| {
                self.application.runtime.settle_prepared_queue_submission(
                    ticket,
                    result
                        .as_ref()
                        .map(|_| ())
                        .and_then(|()| continuation_failure.as_ref().map_or(Ok(()), Err)),
                )
            });
            let submission = pending.submission;
            let input_accepted = submission
                || matches!(
                    result,
                    Ok(ExecutionSuccess::Submitted(_)
                        | ExecutionSuccess::EditedFork { .. }
                        | ExecutionSuccess::Cohub {
                            receipt: Some(_),
                            ..
                        })
                );
            let refresh_error = |error: String| {
                Failure::from(if input_accepted {
                    Error::after_delivery(error)
                } else {
                    Error::operation_completed(error)
                })
            };
            let recover_reply = |continuation| crate::SnapshotResult {
                snapshot: None,
                composer_target_basis: None,
                submitted_message_id: None,
                submission_receipt: None,
                continuation: Some(continuation),
            };
            let response = pending.response;
            let remote = pending.context.is_some();
            let cancel = pending.cancel.take();
            let result = result
                .map_err(Failure::from)
                .and_then(|success| {
                    let success = match success {
                        ExecutionSuccess::Continuation(result) => {
                            return self.response_for(remote, response(*result));
                        }
                        success => success,
                    };
                    if let Some(error) = dispatch_failure {
                        return Err(refresh_error(error.to_string()));
                    }
                    if !self.views.is_current(&pending.view, pending.view_created) {
                        return Err(refresh_error("原请求视图已关闭".into()));
                    }
                    let mut receipt = pending
                        .submission
                        .then_some(crate::SubmissionReceipt::Sending);
                    let (address, runtime_id, conversation_id, submitted) = match success {
                        ExecutionSuccess::Cohub {
                            conversation_id,
                            submitted,
                            receipt: cohub_receipt,
                        } => {
                            receipt = cohub_receipt.or(receipt);
                            (
                                pending
                                    .address
                                    .map_err(|error| refresh_error(error.to_string()))?,
                                pending.runtime_id,
                                conversation_id,
                                submitted,
                            )
                        }
                        ExecutionSuccess::EditedFork {
                            runtime_id,
                            conversation_id,
                            submitted,
                        } => {
                            let address = self
                                .application
                                .runtime
                                .execution_reply_address(&runtime_id, &conversation_id)
                                .map_err(|error| refresh_error(error.to_string()))?;
                            (address, runtime_id, conversation_id, submitted)
                        }
                        success => (
                            pending
                                .address
                                .map_err(|error| refresh_error(error.to_string()))?,
                            pending.runtime_id,
                            pending.conversation_id,
                            match success {
                                ExecutionSuccess::Submitted(id) => id,
                                ExecutionSuccess::Completed => None,
                                _ => unreachable!("conversation ticket"),
                            },
                        ),
                    };
                    let mut snapshot_result = self
                        .with_view(&pending.view, remote, |application| {
                            if pending.creation {
                                application.runtime.completed_creation_snapshot(address)
                            } else {
                                application.runtime.completed_execution_snapshot(
                                    address,
                                    &runtime_id,
                                    &conversation_id,
                                    submitted,
                                )
                            }
                        })
                        .map_err(|error| refresh_error(error.to_string()))?;
                    snapshot_result.submission_receipt = receipt;
                    snapshot_result.continuation = continuation.clone();
                    self.response_for(remote, response(snapshot_result))
                        .map_err(|error| refresh_error(error.to_string()))
                })
                .or_else(|failure| {
                    let Some(mut continuation) = continuation else {
                        return Err(failure);
                    };
                    if let ContinuationDispatch::Accepted { diagnostic: None } =
                        continuation.dispatch
                    {
                        continuation.dispatch = ContinuationDispatch::Accepted {
                            diagnostic: Some(failure),
                        };
                    }
                    self.response_for(remote, response(recover_reply(continuation)))
                });
            if let Some(work_id) = prepared {
                self.settle_prepared_delivery(
                    &work_id,
                    result
                        .as_ref()
                        .map(|_| ())
                        .map_err(|error| error.code.as_str())
                        .and(match &continuation_failure {
                            Some(Error::Contract(failure)) => Err(failure.code.as_str()),
                            _ => Ok(()),
                        }),
                    prepared_execution,
                );
                self.finish_prepared_send_reply(&work_id, reply, result);
            } else {
                if let Some(cancel) = cancel {
                    for joined in cancel.joined {
                        let _ = joined.send(result.clone());
                    }
                }
                let _ = reply.send(result);
            }
        }
    }
}
