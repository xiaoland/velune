use super::*;
use crate::FailureClass;

pub(in crate::service) struct WaitingIntent {
    delivery: Delivery,
    command: Box<Command>,
    cancellation: Option<ProbeCancellation>,
    first_turn_composer: Option<DeferredCohubComposer>,
    queued: std::time::Duration,
    view_created: Option<u64>,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
}

impl Owner {
    pub(super) fn user_intent_blocked(&self, command: &Command) -> bool {
        let runtime = &self.application.runtime;
        (self.storage.composer_pending && crate::service::storage::writes_composer(command))
            || configuration_environment(command)
                .is_some_and(|id| runtime.pending_environment_stop(id).is_some())
            || runtime.user_intent_blocked(command)
    }

    pub(super) fn wait_for_user_intent(
        &mut self,
        delivery: Delivery,
        command: Box<Command>,
        cancellation: Option<ProbeCancellation>,
        first_turn_composer: Option<DeferredCohubComposer>,
        queued: std::time::Duration,
    ) {
        let view_created = self.views.incarnation(&delivery.view);
        self.user_intents.push_back(WaitingIntent {
            delivery,
            command,
            cancellation,
            first_turn_composer,
            queued,
            view_created,
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        });
    }

    pub(in crate::service) fn resume_user_intents(&mut self) {
        let waiting = std::mem::take(&mut self.user_intents);
        for intent in waiting {
            if !intent
                .view_created
                .is_some_and(|created| self.views.is_current(&intent.delivery.view, created))
            {
                let environment = configuration_environment(&intent.command).is_some();
                let failure = Failure::new(
                    FailureClass::Stale,
                    format!(
                        "{:?} 等待期间，来源视图已关闭，请重新打开后操作",
                        intent.command.kind()
                    ),
                )
                .with_code(if environment {
                    "environment_view_closed"
                } else {
                    "intent_view_closed"
                });
                let _ = intent.delivery.reply.send(Err(failure));
            } else if self.user_intent_blocked(&intent.command) {
                self.user_intents.push_back(intent);
            } else {
                tracing::dispatcher::with_default(&intent.dispatch, || {
                    intent.span.in_scope(|| {
                        self.route_command(
                            intent.delivery,
                            intent.command,
                            intent.cancellation,
                            intent.first_turn_composer,
                            intent.queued,
                        )
                    });
                });
            }
        }
    }
}
