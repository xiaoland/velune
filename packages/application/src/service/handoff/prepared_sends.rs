use super::*;
use velune_application_api::FailureClass;

struct PendingPreparedHandoff {
    view: ClientViewId,
    context: Option<ExecutionContext>,
    command: Command,
    reply: CommandReply,
    cancellation: Option<ProbeCancellation>,
    attachments: Option<crate::local::attachments::AttachmentWork>,
}

struct PreparedSendClients {
    view: ClientViewId,
    created: Option<u64>,
    joined: Vec<CommandReply>,
}

#[derive(Default)]
pub(super) struct PreparedSends {
    pending: BTreeMap<u64, PendingPreparedHandoff>,
    clients: BTreeMap<String, PreparedSendClients>,
}

impl Owner {
    pub(in crate::service) fn send_prepared_handoff(
        &mut self,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        command: Command,
        cancellation: Option<ProbeCancellation>,
        reply: CommandReply,
        completion: mpsc::Sender<Job>,
    ) {
        if context.is_some() {
            let failure = Failure::new(
                FailureClass::Unsupported,
                "当前远程控制连接尚不支持摘要接续",
            )
            .with_code("portable_summary_unsupported_remote");
            let _ = reply.send(Err(failure));
            return;
        }
        let Command::SendPreparedHandoff {
            source_runtime_id,
            conversation_id,
            target_runtime_id,
            selection,
            turn,
            prepared_token,
            ..
        } = &command
        else {
            let _ = reply.send(Err(Failure::invalid("prepared handoff command mismatch")));
            return;
        };
        if let Err(error) = self.validate_handoff_addresses(
            source_runtime_id,
            conversation_id,
            Some(target_runtime_id),
        ) {
            let _ = reply.send(Err(error));
            return;
        }
        let attachments = match self.plan_command_files(&view, false, &command) {
            Ok(attachments) => attachments,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let request_bytes = match serde_json::to_vec(&(
            source_runtime_id,
            conversation_id,
            target_runtime_id,
            selection,
            turn,
        )) {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = reply.send(Err(Failure::from(error)));
                return;
            }
        };
        let request_digest = format!("{:x}", Sha256::digest(&request_bytes));
        let view_created = self.views.incarnation(&view);
        let prepared = {
            let Some((actual_work_id, work)) =
                self.handoff.summary_works.iter_mut().find(|(_, work)| {
                    work.prepared_token.as_deref() == Some(prepared_token)
                        && work.source_runtime_id == *source_runtime_id
                        && work.conversation_id == *conversation_id
                        && work.target_runtime_id == *target_runtime_id
                })
            else {
                let _ = reply.send(Err(Failure::new(
                    FailureClass::Stale,
                    "摘要凭据已过期或与当前来源、目标不匹配；请重新准备接续",
                )));
                return;
            };
            use velune_application_api::{FailureClass, HandoffSummaryStatus};
            let failure = if !matches!(work.status, HandoffSummaryStatus::Ready { .. }) {
                let class = if matches!(
                    work.status,
                    HandoffSummaryStatus::Running | HandoffSummaryStatus::Cancelling
                ) {
                    FailureClass::Busy
                } else {
                    FailureClass::Stale
                };
                Some(Failure::new(class, "摘要尚未准备完成，请刷新准备状态"))
            } else if work.delivery_accepted {
                let failure = Failure::new(
                    FailureClass::Unavailable,
                    "此请求已提交；请刷新会话状态，避免重复发送",
                )
                .with_code("handoff_already_delivered");
                Some(failure)
            } else if work
                .bound_request_digest
                .as_ref()
                .is_some_and(|bound| bound != &request_digest)
            {
                let failure = Failure::new(
                    FailureClass::Stale,
                    "摘要凭据已绑定另一条输入，请重新准备接续",
                )
                .with_code("prepared_request_mismatch");
                Some(failure)
            } else if work.send_pending {
                if let Some(clients) = self.handoff.prepared_sends.clients.get_mut(actual_work_id)
                    && view_created.is_some()
                    && clients.view == view
                    && clients.created == view_created
                {
                    clients.joined.push(reply);
                    return;
                }
                Some(
                    Failure::new(
                        FailureClass::Stale,
                        "此摘要凭据已由另一会话视图提交，请打开原会话查看结果",
                    )
                    .with_code("handoff_receipt_view_changed"),
                )
            } else if work.summary.is_none() {
                Some(Failure::new(
                    FailureClass::Stale,
                    "摘要或来源校验信息不可用，请重新准备接续",
                ))
            } else {
                None
            };
            if let Some(failure) = failure {
                let _ = reply.send(Err(failure));
                return;
            }
            work.bound_request_digest = Some(request_digest.clone());
            work.send_pending = true;
            (
                actual_work_id.clone(),
                work.source.clone(),
                work.facts.clone(),
                work.summary.clone().expect("validated summary"),
            )
        };
        let (work_id, source, facts, summary) = prepared;
        let (Some(source_provider_id), Some(source_model_id)) = (
            facts.source_provider_id.clone(),
            facts.source_model_id.clone(),
        ) else {
            if let Some(work) = self.handoff.summary_works.get_mut(&work_id) {
                work.send_pending = false;
            }
            let _ = reply.send(Err(Failure::new(
                FailureClass::Stale,
                "摘要来源模型已失效，请重新准备接续",
            )));
            return;
        };
        let mut job_id = self.sequence.wrapping_add(1);
        if job_id == 0 {
            job_id = 1;
        }
        self.sequence = job_id;
        let job = HistoryJob {
            completion,
            id: job_id,
            work: HistoryWork::PrepareHandoffContext {
                history: source.history,
                source_native_id: source.native_id,
                source_provider_id,
                source_model_id,
                summary,
                work_id: work_id.clone(),
            },
            queued_at: Instant::now(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        };
        if self.history.foreground.send(job).is_err() {
            if let Some(work) = self.handoff.summary_works.get_mut(&work_id) {
                work.send_pending = false;
                work.bound_request_digest = None;
            }
            self.application.runtime.unbind_queued_preparation(&work_id);
            let failure = Failure::new(
                FailureClass::Unavailable,
                "历史读取服务已停止，请重新连接后复用准备好的摘要",
            )
            .with_code("history_worker_stopped");
            let _ = reply.send(Err(failure));
            return;
        }
        self.handoff.prepared_sends.clients.insert(
            work_id,
            PreparedSendClients {
                view: view.clone(),
                created: view_created,
                joined: Vec::new(),
            },
        );
        self.handoff.prepared_sends.pending.insert(
            job_id,
            PendingPreparedHandoff {
                view,
                context,
                command,
                reply,
                cancellation,
                attachments,
            },
        );
    }

    pub(in crate::service) fn finish_prepared_handoff_context(
        &mut self,
        id: u64,
        work_id: String,
        result: Result<Retained<velune_agent_runtime::import::Context>, (String, String)>,
    ) {
        let Some(mut pending) = self.handoff.prepared_sends.pending.remove(&id) else {
            return;
        };
        if result.is_ok()
            && let Some(work) = pending.attachments.take()
        {
            let incarnation = self.views.incarnation(&pending.view);
            self.stage_turn_files(
                work.with_cancellation(pending.cancellation.clone()),
                move |owner, staged| {
                    let staged = staged.and_then(|files| {
                        if incarnation.is_none_or(|id| !owner.views.is_current(&pending.view, id)) {
                            return Err(Failure::invalid("原请求视图已关闭，附件未发送"));
                        }
                        Ok(files)
                    });
                    match staged {
                        Ok(files) => {
                            owner.dispatch_prepared_handoff(pending, work_id, result, Some(files))
                        }
                        Err(error) => {
                            owner.settle_prepared_delivery(&work_id, Err(&error.code), None);
                            owner.finish_prepared_send_reply(&work_id, pending.reply, Err(error));
                        }
                    }
                },
            );
        } else {
            self.dispatch_prepared_handoff(pending, work_id, result, None);
        }
    }

    fn dispatch_prepared_handoff(
        &mut self,
        pending: PendingPreparedHandoff,
        work_id: String,
        result: Result<Retained<velune_agent_runtime::import::Context>, (String, String)>,
        files: Option<crate::local::attachments::StagedAttachments>,
    ) {
        let remote = pending.context.is_some();
        let Some(work) = self.handoff.summary_works.get_mut(&work_id) else {
            self.finish_prepared_send_reply(
                &work_id,
                pending.reply,
                Err(Failure::new(
                    FailureClass::Stale,
                    "摘要凭据已过期，请重新准备接续",
                )),
            );
            return;
        };
        work.send_pending = false;
        let queued_message_id = work
            .queued
            .as_ref()
            .map(|binding| binding.queued_message_id.clone());
        if cancel_late_handoff_result(work, Instant::now()) {
            let failure = Failure::new(FailureClass::Unavailable, "接续提交已取消")
                .with_code("handoff_cancelled");
            self.finish_prepared_send_reply(&work_id, pending.reply, Err(failure));
            return;
        }
        let context = match result {
            Ok(context) => Arc::new(context),
            Err((code, detail)) => {
                self.application.runtime.pause_queued_preparation(&work_id);
                work.bound_request_digest = None;
                self.application.runtime.unbind_queued_preparation(&work_id);
                if code == "source_changed" {
                    work.fail(&work_id, "verify_source", code.clone(), detail.clone());
                    work.prepared_token = None;
                }
                let mut failure = Failure::new(FailureClass::Stale, detail);
                failure.code = code;
                self.finish_prepared_send_reply(&work_id, pending.reply, Err(failure));
                return;
            }
        };
        let traits = pending.command.traits();
        let changes = traits.changes_shared_state();
        self.history_reads.invalidate_affected(&traits);
        let Command::SendPreparedHandoff {
            conversation_id,
            source_runtime_id,
            ..
        } = &pending.command
        else {
            unreachable!("validated prepared handoff command")
        };
        let conversation_id = conversation_id.clone();
        let runtime_id = source_runtime_id.clone();
        if let Err(error) = self
            .application
            .runtime
            .begin_execution_command(velune_application_api::ExecutionCommandKind::Send)
        {
            self.application.runtime.pause_queued_preparation(&work_id);
            self.finish_prepared_send_reply(&work_id, pending.reply, Err(Failure::from(error)));
            return;
        }
        self.application.runtime.submission_cancellation = pending
            .cancellation
            .map(|flag| (conversation_id.clone(), flag));
        let response = self.with_view(&pending.view, remote, |application| {
            application.execute_prepared_handoff(
                pending.command,
                remote,
                &pending.view,
                crate::commands::PreparedHandoff {
                    context: &context,
                    work_id: &work_id,
                    queued_message_id: queued_message_id.as_deref(),
                    files: files.as_ref(),
                },
            )
        });
        self.application.runtime.submission_cancellation = None;
        let ticket = self.application.runtime.finish_execution_command();
        if changes {
            self.revision.0 = self.revision.0.wrapping_add(1);
        }
        if let Some(ticket) = ticket {
            if let Some(work) = self.handoff.summary_works.get_mut(&work_id) {
                work.send_pending = true;
            }
            self.register_prepared_handoff(
                ticket,
                crate::service::execution::PreparedHandoffReply {
                    work_id,
                    view: pending.view,
                    runtime_id,
                    conversation_id,
                    dispatch_failure: response.err(),
                    reply: pending.reply,
                },
            );
            return;
        }
        let execution = self.handoff.summary_works.get(&work_id).and_then(|work| {
            self.application
                .runtime
                .queued_handoff_execution(&work.conversation_id, &work.target_runtime_id)
        });
        let continuation_failure = response.as_ref().ok().and_then(|response| match response {
            Response::SendPreparedHandoff(result) => result.continuation.as_ref()?.input_failure(),
            _ => None,
        });
        self.settle_prepared_delivery(
            &work_id,
            response
                .as_ref()
                .map(|_| ())
                .map_err(|error| error.code.as_str())
                .and_then(|()| {
                    continuation_failure
                        .as_ref()
                        .map_or(Ok(()), |failure| Err(failure.code.as_str()))
                }),
            execution,
        );
        let result = response.map(|response| ApplicationReply {
            revision: self.revision,
            response,
            host_clock_unix_ms: None,
        });
        self.finish_prepared_send_reply(&work_id, pending.reply, result);
    }

    pub(in crate::service) fn finish_prepared_send_reply(
        &mut self,
        work_id: &str,
        reply: CommandReply,
        result: Result<ApplicationReply, Failure>,
    ) {
        if let Some(clients) = self.handoff.prepared_sends.clients.remove(work_id) {
            for joined in clients.joined {
                let _ = joined.send(result.clone());
            }
        }
        let _ = reply.send(result);
    }

    pub(in crate::service) fn settle_prepared_delivery(
        &mut self,
        work_id: &str,
        outcome: Result<(), &str>,
        execution: Option<String>,
    ) {
        let accepted = matches!(outcome, Ok(()) | Err("message_delivery_accepted"));
        let unknown = outcome == Err("runtime_operation_indeterminate");
        if !accepted && !unknown {
            self.application.runtime.pause_queued_preparation(work_id);
        }
        let Some(work) = self.handoff.summary_works.get_mut(work_id) else {
            return;
        };
        work.send_pending = false;
        let cancel_delivered = accepted && work.cancel_requested && work.queued.is_some();
        if accepted || unknown {
            work.delivery_accepted = accepted;
            if accepted && let Some(binding) = &mut work.queued {
                binding.accepted_execution_id = execution;
            }
            work.summary = None;
            work.prepared_token = None;
        } else {
            work.bound_request_digest = None;
            self.application.runtime.unbind_queued_preparation(work_id);
        }
        if cancel_delivered {
            let (reply, _) = mpsc::channel();
            self.cancel_handoff_summary(work_id.into(), false, reply.into());
        }
    }
}
