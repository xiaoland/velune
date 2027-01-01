use super::*;
use std::collections::BTreeSet;

pub(in crate::service) struct WaitingCohubWrite {
    ids: BTreeSet<String>,
    view: ClientViewId,
    view_created: u64,
    context: Option<ExecutionContext>,
    command: Command,
    reply: CommandReply,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

impl Owner {
    pub(super) fn cohub_write_blocked(&self, ids: &BTreeSet<String>, resuming: bool) -> bool {
        !self.history_reads.cohub_writes.is_disjoint(ids)
            || (!resuming
                && self
                    .cohub_write_waiters
                    .iter()
                    .any(|waiter| !waiter.ids.is_disjoint(ids)))
    }

    pub(super) fn wait_for_cohub_write(
        &mut self,
        ids: BTreeSet<String>,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        command: Command,
        reply: CommandReply,
    ) {
        self.cohub_write_waiters.push_back(WaitingCohubWrite {
            ids,
            view_created: self
                .views
                .incarnation(&view)
                .expect("Cohub management view is reserved"),
            view,
            context,
            command,
            reply,
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        });
    }

    pub(in crate::service) fn resume_cohub_writes(&mut self) {
        let mut blocked = BTreeSet::new();
        for waiter in std::mem::take(&mut self.cohub_write_waiters) {
            if !self.views.is_current(&waiter.view, waiter.view_created) {
                let failure = Failure::new(
                    crate::FailureClass::Stale,
                    "修改等待期间，来源视图已关闭，请重新打开后操作",
                )
                .with_code("cohub_write_view_closed");
                let _ = waiter.reply.send(Err(failure));
            } else if self.cohub_write_blocked(&waiter.ids, true)
                || !blocked.is_disjoint(&waiter.ids)
            {
                blocked.extend(waiter.ids.iter().cloned());
                self.cohub_write_waiters.push_back(waiter);
            } else {
                tracing::dispatcher::with_default(&waiter.dispatch, || {
                    waiter.span.in_scope(|| match &waiter.command {
                        Command::RenameConversation {
                            runtime_id,
                            conversation_id,
                            title,
                        } => self.start_cohub_rename(
                            waiter.view,
                            waiter.context,
                            &waiter.command,
                            runtime_id,
                            conversation_id,
                            title,
                            waiter.reply,
                            true,
                        ),
                        Command::OrganizeConversations {
                            conversations,
                            change,
                        } => self.start_organization(
                            waiter.view,
                            waiter.context,
                            &waiter.command,
                            conversations,
                            change,
                            waiter.reply,
                            true,
                        ),
                        _ => unreachable!("only management writes wait here"),
                    })
                });
            }
        }
    }
}
