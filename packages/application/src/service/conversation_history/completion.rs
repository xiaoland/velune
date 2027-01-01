use super::*;

impl Owner {
    pub(super) fn continue_submission(
        &mut self,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        id: String,
        continuation: SubmissionContinuation,
        reply: CommandReply,
    ) {
        let SubmissionContinuation {
            command,
            execution,
            cancellation,
        } = continuation;
        if let Some(execution) = execution {
            self.begin_live_command(execution, view, context, *command, cancellation, reply);
        } else {
            self.execute_composed_command(
                view,
                context,
                *command,
                cancellation.map(|flag| (id, flag)),
                reply,
            );
        }
    }

    pub(in crate::service) fn finish_conversation_history(
        &mut self,
        id: u64,
        history: LoadedConversationHistory,
        completion: mpsc::Sender<Job>,
        dispatch: tracing::Dispatch,
        span: tracing::Span,
    ) {
        let Some(pending) = self.history_reads.pending.remove(&id) else {
            return;
        };
        let conversation_id = pending.conversation_id.clone();
        tracing::dispatcher::with_default(&dispatch, || {
            span.in_scope(|| self.complete_history_read(pending, history, completion))
        });
        self.resume_deferred_history(&conversation_id);
    }

    fn complete_history_read(
        &mut self,
        pending: PendingHistory,
        history: LoadedConversationHistory,
        completion: mpsc::Sender<Job>,
    ) {
        self.application
            .runtime
            .end_history_read(&pending.conversation_id);
        let stale_view = !self.views.is_current(&pending.view, pending.view_created);
        // A concurrent write (often the phone marking the row read) superseded
        // this observation. Recheck the head now, without applying stale data
        // or backing off as if the source had failed. Never replay a user action.
        let reread = if stale_view {
            false
        } else if pending.invalidated {
            matches!(pending.purpose, HistoryPurpose::FollowSource(_))
        } else {
            pending.writer_closed_during_read
                || !matches!(
                    self.application
                        .runtime
                        .conversation_reaping(history.runtime_id(), history.id()),
                    Ok(false)
                )
        };
        if reread {
            self.start_history(StartHistoryRequest {
                view: pending.view,
                context: pending.context,
                runtime_id: history.runtime_id().to_owned(),
                id: history.id().to_owned(),
                purpose: pending.purpose,
                reply: pending.reply,
                completion,
            });
            return;
        }
        let retry_after_read = matches!(&pending.purpose, HistoryPurpose::Retry(_));
        let pending_invalidated = pending.invalidated;
        let source_view = pending.view.clone();
        let source_context = pending.context.clone();
        let follow_generation = match &pending.purpose {
            HistoryPurpose::FollowSource(generation) => Some(*generation),
            _ => None,
        };
        let history_runtime_id = history.runtime_id().to_owned();
        let history_id = history.id().to_owned();
        let external = history.validates_external_source();
        let pending = match pending.purpose {
            HistoryPurpose::Submit(submission) => {
                let result = (|| {
                    crate::local::CoreRuntime::verify_submission_cancellation(
                        submission.cancellation.as_ref(),
                    )
                    .map_err(Failure::from)?;
                    if stale_view || pending_invalidated {
                        return Err(Failure::new(
                            FailureClass::Stale,
                            "提交准备期间会话已改变，请重试",
                        ));
                    }
                    self.with_view(&pending.view, pending.context.is_some(), |application| {
                        application.runtime.serve(
                            Focus::Conversation(history_id.clone()),
                            Login::Blocks,
                            |core| core.finish_submission_history(history),
                        )
                    })
                    .map_err(Failure::from)
                })();
                match result {
                    Ok(()) => self.continue_submission(
                        pending.view,
                        pending.context,
                        history_id,
                        submission,
                        pending.reply.primary,
                    ),
                    Err(error) => {
                        pending.reply.send(Err(error));
                    }
                }
                return;
            }
            purpose => PendingHistory { purpose, ..pending },
        };
        let result = (|| {
            if stale_view {
                return Err(Failure::new(
                    FailureClass::Stale,
                    "已切换会话视图，历史读取结果已过期",
                ));
            }
            let remote = pending.context.is_some();
            if let HistoryPurpose::BrowsePage { before, retain } = &pending.purpose {
                let first = before.is_none();
                if pending_invalidated && (first || !retain) {
                    return Err(Failure::new(
                        FailureClass::Stale,
                        "读取期间会话已改变，请重新打开",
                    ));
                }
                let page = self
                    .with_view(&pending.view, remote, |application| {
                        application.runtime.serve(
                            Focus::Conversation(history_id.clone()),
                            Login::Allows,
                            |core| {
                                let result = core.finish_conversation_history_page(
                                    history,
                                    before.as_deref(),
                                    *retain,
                                );
                                core.report_history_validation(
                                    &history_id,
                                    external && first,
                                    result,
                                )
                            },
                        )
                    })
                    .map_err(Failure::from)?;
                return self.history_page_response(&pending.view, remote, page, first);
            }
            let is_refresh = matches!(&pending.purpose, HistoryPurpose::Refresh);
            let purpose = pending.purpose;
            let (result, has_execution_context) = self
                .with_view(&pending.view, remote, |application| {
                    application.runtime.serve(
                        Focus::Conversation(history.id().to_owned()),
                        Login::Allows,
                        |core| {
                            if pending_invalidated {
                                let result = core
                                    .read_present_conversation(history.runtime_id(), history.id())?
                                    .ok_or_else(|| {
                                        Error::from(Failure::new(
                                            FailureClass::Stale,
                                            "读取期间会话已改变，请重新打开",
                                        ))
                                    })?;
                                return Ok((result, true));
                            }
                            let result = if let Some(generation) = follow_generation {
                                core.finish_source_refresh(history, generation)
                                    .map(|result| (result, false))
                            } else if is_refresh {
                                core.finish_conversation_refresh(history)
                                    .map(|result| (result, false))
                            } else {
                                core.finish_conversation_read_with_context(history)
                            };
                            core.report_history_validation(&history_id, external, result)
                        },
                    )
                })
                .map_err(Failure::from)?;
            match purpose {
                HistoryPurpose::ReadConversation => {
                    self.history_response(result, remote, has_execution_context)
                }
                HistoryPurpose::Retry(command) => match *command {
                    Command::ReadSnapshot { .. } => {
                        self.response_for(remote, Response::ReadSnapshot(result))
                    }
                    Command::ReadSnapshotUpdate { since, .. } => {
                        let update = match result.snapshot {
                            Some(snapshot) if snapshot.cursor == since => {
                                crate::SnapshotUpdate::Unchanged
                            }
                            Some(snapshot) => crate::SnapshotUpdate::Changed { snapshot },
                            None => crate::SnapshotUpdate::Absent,
                        };
                        self.response_for(remote, Response::ReadSnapshotUpdate(update))
                    }
                    command => self.execute(pending.view, pending.context, command),
                },
                HistoryPurpose::BrowsePage { .. } | HistoryPurpose::Submit(_) => {
                    unreachable!("handled separately")
                }
                HistoryPurpose::Refresh => {
                    self.response_for(remote, Response::OpenConversation(result))
                }
                HistoryPurpose::FollowSource(generation) => {
                    let _ = result;
                    let _ = generation;
                    Ok(ApplicationReply {
                        revision: self.revision,
                        response: Response::ReleaseView,
                    })
                }
            }
        })();
        if let Some(generation) = follow_generation
            && (stale_view || pending_invalidated || result.is_err())
        {
            self.application.runtime.fail_source_refresh_for(
                &history_runtime_id,
                &history_id,
                generation,
            );
        }
        if retry_after_read {
            self.schedule_source_refresh(source_view, source_context, completion);
        }
        pending.reply.send(result);
    }

    pub(super) fn history_response(
        &mut self,
        mut result: crate::SnapshotResult,
        remote: bool,
        has_execution_context: bool,
    ) -> Result<ApplicationReply, Failure> {
        if remote
            && has_execution_context
            && let Some(snapshot) = &result.snapshot
        {
            let owner = self.application.composer.owner_id();
            let context = velune_application_api::ComposerContextKey::Conversation {
                owner_id: owner.clone(),
                conversation_id: snapshot.conversation.id.clone(),
            };
            let choices = self
                .application
                .composer
                .target(&context)
                .map(|target| target.choices);
            result.composer_target_basis = self
                .application
                .runtime
                .delivered_composer_target_basis(snapshot, owner, choices)
                .ok();
        }
        if let Some(snapshot) = &result.snapshot {
            tracing::info!(target: "velune_application", event = "conversation_open_admission",
                can_send = snapshot.actions.can_send, input_access = ?snapshot.actions.input_access,
                run_state = ?snapshot.run_state, handoff = ?snapshot.follow_up.control_handoff,
                pending_interactions = snapshot.pending_interactions.len(),
                has_execution_context);
        }
        self.response_for(remote, Response::ReadConversation(result))
    }
}
