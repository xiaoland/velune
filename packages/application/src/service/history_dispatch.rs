use super::{
    Job,
    history_workers::{FinishedHistory, HistoryJob, HistoryResult, HistoryWork},
    owner::Owner,
};
use std::{sync::mpsc, time::Instant};

impl Owner {
    pub(super) fn schedule_cohub_liveness(&mut self, completion: mpsc::Sender<Job>) {
        let Some(targets) = self.application.runtime.take_cohub_liveness_scan() else {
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
            work: HistoryWork::CohubLiveness(targets),
            queued_at: Instant::now(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        };
        if self.history.maintenance.try_send(job).is_err() {
            self.application.runtime.cancel_cohub_liveness_scan();
        }
    }

    /// Reads the failure flags a page build noted as missing, or that the last list
    /// refresh may have changed.
    pub(super) fn schedule_turn_failures(&mut self) {
        if !self.application.runtime.turn_failures_pending() {
            return;
        }
        let Some(read) = self.application.runtime.prepare_turn_failure_read() else {
            return;
        };
        let job = HistoryJob {
            completion: self.owner_sender.clone(),
            id: 0,
            work: HistoryWork::TurnFailures(read),
            queued_at: Instant::now(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        };
        if self.history.maintenance.try_send(job).is_err() {
            self.application.runtime.abandon_turn_failure_read();
        }
    }

    fn finish_cohub_liveness(&mut self, results: Vec<(String, Result<Vec<String>, String>)>) {
        self.application.runtime.finish_cohub_liveness_scan(results);
    }

    pub(super) fn schedule_cohub_observation(&mut self) {
        let Some(request) = self.application.runtime.take_cohub_observation() else {
            return;
        };
        let job = HistoryJob {
            completion: self.owner_sender.clone(),
            id: 0,
            work: HistoryWork::CohubObservation(Box::new(request)),
            queued_at: Instant::now(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        };
        if let Err(mpsc::SendError(job)) = self.history.foreground.send(job)
            && let HistoryWork::CohubObservation(request) = job.work
        {
            self.application
                .runtime
                .finish_cohub_observation(request.defer());
        }
    }

    pub(super) fn finish_history(&mut self, job: FinishedHistory) {
        let FinishedHistory {
            id,
            result,
            completion,
            dispatch,
            span,
        } = job;
        let history = match result {
            HistoryResult::Continue(continuation) => {
                tracing::dispatcher::with_default(&dispatch, || {
                    span.in_scope(|| continuation(self))
                });
                return;
            }
            HistoryResult::Conversation(history) => *history,
            HistoryResult::Fork(result) => {
                self.finish_fork_read(id, *result);
                return;
            }
            HistoryResult::ListSourceIndexed(loaded, window) => {
                tracing::dispatcher::with_default(&dispatch, || {
                    span.in_scope(|| self.finish_list_source(*loaded, window));
                });
                return;
            }
            HistoryResult::ListSourceSummarized(loaded) => {
                self.finish_list_source_window(*loaded);
                return;
            }
            HistoryResult::ListRefreshed => {
                tracing::dispatcher::with_default(&dispatch, || {
                    span.in_scope(|| self.finish_list_refresh(completion));
                });
                return;
            }
            HistoryResult::ListWindowRead(loaded) => {
                tracing::dispatcher::with_default(&dispatch, || {
                    span.in_scope(|| self.finish_list_window(*loaded, completion));
                });
                return;
            }
            HistoryResult::TurnFailures(loaded) => {
                if self.application.runtime.install_turn_failures(*loaded) {
                    self.list_feed.advance();
                }
                return;
            }
            HistoryResult::CohubLiveness(results) => {
                tracing::dispatcher::with_default(&dispatch, || {
                    span.in_scope(|| self.finish_cohub_liveness(results));
                });
                self.signal(crate::local::OwnerEvent::Cohub);
                return;
            }
            HistoryResult::CohubObservation(result) => {
                self.application.runtime.finish_cohub_observation(*result);
                self.signal(crate::local::OwnerEvent::Cohub);
                return;
            }
            HistoryResult::HandoffRequirements(result) => {
                self.finish_handoff_requirements(id, *result);
                return;
            }
            HistoryResult::HandoffSummaryStarted { work_id, result } => {
                self.finish_handoff_summary_start(id, work_id, *result);
                self.signal(crate::local::OwnerEvent::Handoff);
                return;
            }
            HistoryResult::HandoffForkRecovered { work_id, result } => {
                self.finish_handoff_fork_recovery(id, work_id, result);
                self.signal(crate::local::OwnerEvent::ForkRecovery);
                return;
            }
            HistoryResult::PreparedHandoffContext { work_id, result } => {
                self.finish_prepared_handoff_context(id, work_id, *result);
                self.signal(crate::local::OwnerEvent::Handoff);
                return;
            }
        };
        self.finish_conversation_history(id, history, completion, dispatch, span);
    }
}
