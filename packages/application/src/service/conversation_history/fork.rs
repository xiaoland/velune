use super::*;

pub(super) struct PendingFork {
    view: ClientViewId,
    view_created: u64,
    context: Option<ExecutionContext>,
    pub(super) runtime_id: String,
    pub(super) conversation_id: String,
    message_id: String,
    reply: HistoryReplies,
}

impl PendingFork {
    fn same_intent(&self, other: &Self) -> bool {
        self.view == other.view
            && self.view_created == other.view_created
            && self.runtime_id == other.runtime_id
            && self.message_id == other.message_id
            && self.context.as_ref().map(|ctx| ctx.expected_revision)
                == other.context.as_ref().map(|ctx| ctx.expected_revision)
    }
}

pub(super) struct WaitingFork {
    request: PendingFork,
    requires_revision: bool,
    completion: mpsc::Sender<Job>,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

impl Owner {
    pub(in crate::service) fn start_fork_read(
        &mut self,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        command: Box<Command>,
        reply: CommandReply,
        completion: mpsc::Sender<Job>,
    ) {
        let requires_revision = command.traits().requires_revision();
        let Command::ForkConversation {
            runtime_id,
            conversation_id,
            message_id,
        } = *command
        else {
            unreachable!("fork command route");
        };
        let view_created = self
            .views
            .incarnation(&view)
            .expect("fork view is reserved");
        let request = PendingFork {
            view,
            view_created,
            context,
            runtime_id,
            conversation_id,
            message_id,
            reply: reply.into(),
        };
        let waiting = WaitingFork {
            request,
            requires_revision,
            completion,
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        };
        let id = &waiting.request.conversation_id;
        let Some(active) = self
            .history_reads
            .forks
            .values_mut()
            .find(|fork| &fork.conversation_id == id)
        else {
            self.dispatch_fork_read(waiting);
            return;
        };
        let queue = self
            .history_reads
            .waiting_forks
            .entry(id.clone())
            .or_default();
        let last = queue
            .back_mut()
            .map_or(active, |queued| &mut queued.request);
        if last.same_intent(&waiting.request) {
            last.reply.join(waiting.request.reply);
        } else {
            queue.push_back(waiting);
        }
    }

    fn dispatch_fork_read(&mut self, waiting: WaitingFork) -> bool {
        let WaitingFork {
            request,
            requires_revision,
            completion,
            dispatch,
            span,
        } = waiting;
        if !self.views.is_current(&request.view, request.view_created) {
            request.reply.send(Err(Failure::new(
                FailureClass::Stale,
                "分叉等待期间会话视图已关闭，请重新打开会话",
            )
            .with_code("fork_view_closed")));
            return false;
        }
        if requires_revision
            && request.context.is_some()
            && let Err(error) = self.check_revision(request.context.as_ref())
        {
            request.reply.send(Err(error));
            return false;
        }
        let work = tracing::dispatcher::with_default(&dispatch, || {
            span.in_scope(|| {
                self.with_view(&request.view, request.context.is_some(), |application| {
                    application.runtime.serve(
                        Focus::Conversation(request.conversation_id.clone()),
                        Login::Allows,
                        |core| {
                            core.prepare_fork(
                                &request.runtime_id,
                                &request.conversation_id,
                                &request.message_id,
                                true,
                            )
                        },
                    )
                })
            })
        });
        let work = match work {
            Ok(work) => work,
            Err(error) => {
                request.reply.send(Err(Failure::from(error)));
                return false;
            }
        };
        let job = HistoryJob {
            completion,
            id: self.sequence,
            work: HistoryWork::Fork(Box::new(work)),
            queued_at: Instant::now(),
            dispatch,
            span,
        };
        if self.history.foreground.send(job).is_err() {
            request.reply.send(Err(Failure::new(
                FailureClass::Unavailable,
                "会话历史读取服务已停止，请重新连接后再分叉",
            )
            .with_code("history_worker_stopped")));
            return false;
        }
        self.history_reads.forks.insert(self.sequence, request);
        true
    }

    fn resume_fork_reads(&mut self, id: &str) {
        let Some(mut queue) = self.history_reads.waiting_forks.remove(id) else {
            return;
        };
        while let Some(waiting) = queue.pop_front() {
            if self.dispatch_fork_read(waiting) {
                if !queue.is_empty() {
                    self.history_reads.waiting_forks.insert(id.into(), queue);
                }
                break;
            }
        }
    }

    pub(in crate::service) fn finish_fork_read(
        &mut self,
        id: u64,
        result: Result<crate::local::editing::LoadedFork, Error>,
    ) {
        let Some(pending) = self.history_reads.forks.remove(&id) else {
            return;
        };
        let result = result.map_err(Failure::from).and_then(|fork| {
            if !self.views.is_current(&pending.view, pending.view_created) {
                return Err(if fork.created_in_worker() {
                    Failure::from(Error::operation_indeterminate(
                        "Cohub 已创建分叉，请在当前会话列表中打开",
                    ))
                } else {
                    Failure::new(FailureClass::Stale, "分叉准备期间会话视图已改变，请重试")
                });
            }
            let remote = pending.context.is_some();
            let result = self
                .with_view(&pending.view, remote, |application| {
                    application.runtime.serve(
                        Focus::Conversation(pending.conversation_id.clone()),
                        Login::Blocks,
                        |core| core.finish_fork(fork),
                    )
                })
                .map_err(Failure::from)?;
            Ok(result)
        });
        use crate::local::editing::ForkStep;
        let conversation_id = pending.conversation_id.clone();
        match result {
            Ok(ForkStep::Completed(result)) => {
                self.revision.0 = self.revision.0.wrapping_add(1);
                pending.reply.send(self.response_for(
                    pending.context.is_some(),
                    Response::ForkConversation(*result),
                ));
            }
            Ok(ForkStep::Read(read)) => {
                self.history_reads.forks.insert(id, pending);
                self.schedule_history_task(Box::new(move |availability| {
                    let result = availability.map_err(Error::from).and_then(|_| read.load());
                    Box::new(move |owner| owner.finish_fork_read(id, result))
                }));
                return;
            }
            Err(error) => {
                pending.reply.send(Err(error));
            }
        }
        self.resume_fork_reads(&conversation_id);
    }
}
