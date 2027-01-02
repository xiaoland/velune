use super::*;

#[derive(Default)]
pub(super) struct DeferredHistory {
    waiting: BTreeMap<String, VecDeque<WaitingHistory>>,
}

struct WaitingHistory {
    view_created: u64,
    request: StartHistoryRequest,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

impl HistoryPurpose {
    fn same_older_page(&self, other: &Self) -> bool {
        matches!(
            (self, other),
            (
                Self::BrowsePage { before: Some(a), retain: retain_a },
                Self::BrowsePage { before: Some(b), retain: retain_b },
            ) if a == b && retain_a == retain_b
        )
    }
}

impl DeferredHistory {
    pub(super) fn wait(
        &mut self,
        active: &mut PendingHistory,
        view_created: u64,
        request: StartHistoryRequest,
    ) {
        let matches = |view: &ClientViewId,
                       created,
                       runtime: &str,
                       context: &Option<ExecutionContext>,
                       purpose: &HistoryPurpose| {
            view == &request.view
                && created == view_created
                && runtime == request.runtime_id
                && context.as_ref().map(|ctx| ctx.expected_revision)
                    == request.context.as_ref().map(|ctx| ctx.expected_revision)
                && purpose.same_older_page(&request.purpose)
        };
        if self.waiting.get(&request.id).is_none_or(VecDeque::is_empty)
            && active.refresh_read
            && !active.invalidated
            && active.runtime_id == request.runtime_id
            && matches!(request.purpose, HistoryPurpose::Refresh)
        {
            active.joined_refreshes.push(JoinedRefresh {
                view_created,
                request,
            });
            return;
        }
        let waiting = self.waiting.entry(request.id.clone()).or_default();
        let joined = if let Some(last) = waiting.back_mut() {
            let last_request = &mut last.request;
            matches(
                &last_request.view,
                last.view_created,
                &last_request.runtime_id,
                &last_request.context,
                &last_request.purpose,
            )
            .then_some(&mut last_request.reply)
        } else {
            matches(
                &active.view,
                active.view_created,
                &active.runtime_id,
                &active.context,
                &active.purpose,
            )
            .then_some(&mut active.reply)
        };
        if let Some(joined) = joined {
            joined.join(request.reply);
        } else {
            waiting.push_back(WaitingHistory {
                view_created,
                request,
                dispatch: tracing::dispatcher::get_default(Clone::clone),
                span: tracing::Span::current(),
            });
        }
    }

    fn pop(&mut self, id: &str) -> Option<WaitingHistory> {
        let waiting = self.waiting.get_mut(id)?;
        let next = waiting.pop_front();
        if waiting.is_empty() {
            self.waiting.remove(id);
        }
        next
    }
}

impl Owner {
    pub(super) fn resume_deferred_history(&mut self, id: &str) {
        while !self
            .history_reads
            .pending
            .values()
            .any(|pending| pending.conversation_id == id)
        {
            let Some(waiting) = self.history_reads.deferred.pop(id) else {
                break;
            };
            let WaitingHistory {
                view_created,
                request,
                dispatch,
                span,
            } = waiting;
            tracing::dispatcher::with_default(&dispatch, || {
                span.in_scope(|| {
                    if self.views.is_current(&request.view, view_created) {
                        self.start_history(request);
                    } else {
                        self.postpone_source_request(&request);
                        request.reply.send(Err(Failure::new(
                            FailureClass::Stale,
                            "历史读取等待期间会话视图已关闭，请重新打开会话",
                        )
                        .with_code("history_view_closed")));
                    }
                })
            });
        }
    }
}
