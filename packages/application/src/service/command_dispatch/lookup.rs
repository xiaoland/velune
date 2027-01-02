use super::*;
use crate::local::list_refresh::LookupStep;

impl Owner {
    pub(super) fn start_find_conversation(&mut self, delivery: Delivery, id: String) {
        let remote = delivery.context.is_some();
        let step = self.with_view(&delivery.view, remote, |application| {
            application.runtime.prepare_find_conversation(id)
        });
        let incarnation = self.views.incarnation(&delivery.view).expect("view exists");
        self.advance_find_conversation(delivery, incarnation, step, true);
    }

    fn advance_find_conversation(
        &mut self,
        delivery: Delivery,
        incarnation: u64,
        step: LookupStep,
        can_retry: bool,
    ) {
        let remote = delivery.context.is_some();
        match step {
            LookupStep::Ready(result) => {
                let result = (*result)
                    .map_err(Failure::from)
                    .and_then(|row| self.response_for(remote, Response::FindConversation(row)));
                let _ = delivery.reply.send(result);
            }
            LookupStep::Read(read) => {
                let revision = self.revision;
                let generation = self.application.runtime.list_index_generation();
                self.schedule_history_read_task(Box::new(move |worker| {
                    let result = worker.map(|worker| read.load(worker));
                    Box::new(move |owner| {
                        let (step, can_retry) = match result {
                            Ok(result) if owner.views.is_current(&delivery.view, incarnation) => {
                                if owner.revision != revision
                                    || owner.application.runtime.list_index_generation()
                                        != generation
                                {
                                    if can_retry {
                                        let step = owner.with_view(&delivery.view, remote, |app| {
                                            app.runtime.prepare_find_conversation(
                                                result.requested().to_owned(),
                                            )
                                        });
                                        (step, false)
                                    } else {
                                        let _ = delivery.reply.send(Err(Failure::new(
                                            velune_application_api::FailureClass::Unavailable,
                                            "运行时历史来源已改变，请刷新后重试",
                                        )
                                        .with_code("history_source_changed")));
                                        return;
                                    }
                                } else {
                                    (
                                        owner.with_view(&delivery.view, remote, |app| {
                                            result.install(&app.runtime)
                                        }),
                                        can_retry,
                                    )
                                }
                            }
                            Ok(_) => {
                                let _ = delivery.reply.send(Err(Failure::new(
                                    velune_application_api::FailureClass::Stale,
                                    "会话视图已经关闭",
                                )));
                                return;
                            }
                            Err(error) => {
                                let _ = delivery.reply.send(Err(error));
                                return;
                            }
                        };
                        owner.advance_find_conversation(delivery, incarnation, step, can_retry);
                    })
                }));
            }
        }
    }
}
