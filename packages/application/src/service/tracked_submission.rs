use super::{CommandReply, Job, command_dispatch::Delivery, owner::Owner};
use crate::{ApplicationReply, ClientViewId, Command, Failure, FailureClass, Response};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
use velune_application_api::{
    ComposerInputOperation, ComposerSubmissionStatus as Status, FirstTurnOutcome, SubmissionReceipt,
};

#[derive(Default)]
pub(super) struct SubmissionEvidenceScan {
    applied_memory: Option<crate::local::SubmissionEvidenceIds>,
}

pub(super) struct SubmissionSettlement {
    pub(super) submission_id: String,
    pub(super) status: Status,
    pub(super) conversation_id: Option<String>,
    pub(super) queued: Option<bool>,
    attempts: u32,
    next_attempt: Option<Instant>,
}

impl SubmissionSettlement {
    fn new(
        submission_id: String,
        status: Status,
        conversation_id: Option<String>,
        queued: Option<bool>,
    ) -> Self {
        Self {
            submission_id,
            status,
            conversation_id,
            queued,
            attempts: 0,
            next_attempt: None,
        }
    }
}

struct SettlementTap {
    sender: mpsc::Sender<Job>,
    id: String,
    conversation: Option<String>,
    fired: AtomicBool,
}

impl SettlementTap {
    fn attach(
        reply: &CommandReply,
        sender: mpsc::Sender<Job>,
        id: String,
        conversation: Option<String>,
    ) -> CommandReply {
        let tap = Self {
            sender,
            id,
            conversation,
            fired: AtomicBool::new(false),
        };
        reply.with_tap(move |result| tap.settle(status(result), queue_evidence(result)))
    }

    fn settle(&self, status: Status, queued: Option<bool>) {
        if self.fired.swap(true, Ordering::AcqRel) {
            return;
        }
        let settlement =
            SubmissionSettlement::new(self.id.clone(), status, self.conversation.clone(), queued);
        if self.sender.send(Job::SettleSubmission(settlement)).is_err() {
            tracing::warn!(target: "velune_application", event = "submission_settlement_dropped");
        }
    }
}

impl Drop for SettlementTap {
    fn drop(&mut self) {
        self.settle(Status::Unknown, None);
    }
}

#[cfg(test)]
static SETTLEMENT_RETRIES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
static SUBMISSION_EVIDENCE_SCANS: std::sync::Mutex<
    std::collections::BTreeMap<std::path::PathBuf, usize>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(test)]
fn note_submission_evidence_scan(home: &std::path::Path) {
    *SUBMISSION_EVIDENCE_SCANS
        .lock()
        .unwrap()
        .entry(home.to_owned())
        .or_default() += 1;
}

#[cfg(test)]
pub(crate) fn submission_evidence_scan_count(home: &std::path::Path) -> usize {
    SUBMISSION_EVIDENCE_SCANS
        .lock()
        .unwrap()
        .get(home)
        .copied()
        .unwrap_or_default()
}

#[cfg(test)]
pub(super) fn settlement_retry_count() -> usize {
    SETTLEMENT_RETRIES.load(Ordering::Relaxed)
}

fn retry_delay(attempts: u32) -> Duration {
    let shift = attempts.saturating_sub(1).min(5);
    Duration::from_millis(100 << shift)
}

fn retryable_settlement(error: &Failure) -> bool {
    matches!(
        error.class(),
        FailureClass::Io | FailureClass::Unavailable | FailureClass::Busy
    )
}

pub(super) fn tracked_id(command: &Command) -> Option<&str> {
    let id = match command {
        Command::SendTurn { submission_id, .. }
        | Command::EditSendQueue { submission_id, .. }
        | Command::SteerTurn { submission_id, .. }
        | Command::EditMessage { submission_id, .. }
        | Command::SendSideChat { submission_id, .. }
        | Command::QueueHandoffSummary { submission_id, .. } => submission_id.as_deref()?,
        _ => return None,
    };
    id.strip_prefix("submission:")?.split_once(':')?;
    Some(id)
}

fn status(result: &Result<ApplicationReply, Failure>) -> Status {
    let outcome = match result {
        Ok(reply) => match &reply.response {
            Response::SendTurn(result)
            | Response::EditSendQueue(result)
            | Response::SteerTurn(result)
            | Response::EditMessage(result)
            | Response::SendSideChat(result) => FirstTurnOutcome::of_result(result.clone()),
            Response::QueueHandoffSummary(_) => return Status::Accepted,
            _ => return Status::Unknown,
        },
        Err(failure) => FirstTurnOutcome::of_failure(failure.clone()),
    };
    match outcome {
        FirstTurnOutcome::Sent { .. } | FirstTurnOutcome::Accepted { .. } => Status::Accepted,
        FirstTurnOutcome::NotSent { .. } => Status::NotSent,
        FirstTurnOutcome::Unknown { .. } => Status::Unknown,
    }
}

fn queue_evidence(result: &Result<ApplicationReply, Failure>) -> Option<bool> {
    let Ok(reply) = result else { return None };
    match &reply.response {
        Response::SendTurn(result)
        | Response::EditSendQueue(result)
        | Response::SteerTurn(result) => Some(matches!(
            &result.submission_receipt,
            Some(SubmissionReceipt::Queued { .. })
        )),
        Response::QueueHandoffSummary(_) => Some(true),
        _ => None,
    }
}

fn failure_for(status: Status) -> Failure {
    match status {
        Status::Accepted => Failure::new(FailureClass::Unavailable, "发送已接纳")
            .with_code("message_delivery_accepted"),
        Status::NotSent => {
            Failure::new(FailureClass::Stale, "发送未派发").with_code("submission_not_dispatched")
        }
        Status::Registered | Status::Dispatching | Status::Unknown => {
            Failure::new(FailureClass::OutcomeUnknown, "发送结果未确认")
        }
    }
}

fn not_sent_after(error: Failure) -> Failure {
    let class = match error.class() {
        FailureClass::OutcomeUnknown => FailureClass::Unavailable,
        class => class,
    };
    Failure::new(class, format!("发送未派发：{}", error.message))
        .with_code("submission_not_dispatched")
}

fn receipt_status(result: Result<ApplicationReply, Failure>) -> Option<Status> {
    match result {
        Ok(ApplicationReply {
            response: Response::ManageComposerInputs(update),
            ..
        }) => update.submission.map(|receipt| receipt.status),
        _ => None,
    }
}

fn conversation_id(command: &Command) -> Option<String> {
    match command {
        Command::SendTurn {
            conversation_id, ..
        }
        | Command::EditSendQueue {
            conversation_id, ..
        }
        | Command::SteerTurn {
            conversation_id, ..
        }
        | Command::EditMessage {
            conversation_id, ..
        }
        | Command::QueueHandoffSummary {
            conversation_id, ..
        } => Some(conversation_id.clone()),
        Command::SendSideChat { side_chat_id, .. } => Some(side_chat_id.clone()),
        _ => None,
    }
}

impl Owner {
    pub(super) fn observe_submission_queue(&mut self, ledger_changed: bool) {
        if self.storage.composer_pending || !self.application.composer.has_submission_records() {
            return;
        }
        #[cfg(test)]
        note_submission_evidence_scan(self.application.runtime.home_directory());
        let memory = self.application.runtime.memory_submission_evidence_ids();
        if !ledger_changed
            && self
                .submission_evidence
                .applied_memory
                .as_ref()
                .is_some_and(|applied| applied == &memory)
        {
            return;
        }
        let Some(ledger_ids) = self.application.runtime.ledger_queued_submission_ids() else {
            self.submission_evidence.applied_memory = None;
            return;
        };
        let mut queued = memory.queued.clone();
        queued.extend(ledger_ids);
        match self
            .application
            .composer
            .observe_submission_evidence(&queued, &memory.session)
        {
            Ok(()) => self.submission_evidence.applied_memory = Some(memory),
            Err(error) => {
                self.submission_evidence.applied_memory = None;
                tracing::warn!(target: "velune_application", event = "submission_queue_evidence_failed", detail = %error);
            }
        }
    }

    fn submission_settlement_deadline(&self) -> Option<Instant> {
        self.submission_settlements
            .values()
            .filter_map(|settlement| settlement.next_attempt)
            .min()
    }

    fn schedule_submission_settlements(&mut self) {
        self.arm(
            crate::local::OwnerEvent::SubmissionSettlement,
            self.submission_settlement_deadline(),
        );
    }

    pub(super) fn advance_submission_settlements(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let due: Vec<_> = self
            .submission_settlements
            .iter()
            .filter(|&(_, settlement)| settlement.next_attempt <= Some(now))
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            if let Some(settlement) = self.submission_settlements.remove(&id) {
                self.settle_submission(settlement);
            }
        }
        self.submission_settlement_deadline()
    }

    pub(super) fn settle_submission(&mut self, mut settlement: SubmissionSettlement) {
        settlement.next_attempt = None;
        let id = settlement.submission_id.clone();
        let result = self.composer_operation(
            &ClientViewId("composer-submission-settlement".into()),
            &None,
            ComposerInputOperation::ResolveSubmission {
                submission_id: settlement.submission_id.clone(),
                status: settlement.status,
                conversation_id: settlement.conversation_id.clone(),
                queued: settlement.queued,
            },
        );
        if let Err(error) = result {
            if !retryable_settlement(&error) {
                tracing::warn!(target: "velune_application", event = "submission_settlement_failed", submission = %id, detail = %error);
                return;
            }
            #[cfg(test)]
            SETTLEMENT_RETRIES.fetch_add(1, Ordering::Relaxed);
            settlement.attempts += 1;
            settlement.next_attempt = Some(Instant::now() + retry_delay(settlement.attempts));
            tracing::warn!(target: "velune_application", event = "submission_settlement_retry", submission = %id, attempt = settlement.attempts, detail = %error);
            self.submission_settlements.insert(id, settlement);
            self.schedule_submission_settlements();
            return;
        }
        self.observe_submission_queue(false);
    }

    fn composer_operation(
        &mut self,
        view: &crate::ClientViewId,
        context: &Option<crate::ExecutionContext>,
        operation: ComposerInputOperation,
    ) -> Result<ApplicationReply, Failure> {
        self.execute(
            view.clone(),
            context.clone(),
            Command::ManageComposerInputs { operation },
        )
    }

    /// Marks the persistent dispatch boundary and intercepts exactly one caller
    /// receipt. Returning false means the command was not dispatched.
    pub(super) fn track_submission(
        &mut self,
        delivery: &mut Delivery,
        command: &Command,
        id: String,
    ) -> bool {
        let view = delivery.view.clone();
        let context = delivery.context.clone();
        let mut prior = self
            .application
            .composer
            .submission_receipt(&id)
            .map(|receipt| receipt.status);
        // The host registers a side chat question on arrival. A client that already asked
        // about this ID sealed it, so a late command still cannot run.
        if prior.is_none()
            && let Command::SendSideChat { side_chat_id, .. } = command
        {
            if let Err(error) = self.composer_operation(
                &view,
                &context,
                ComposerInputOperation::RegisterSideChatSubmission {
                    submission_id: id.clone(),
                    side_chat_id: side_chat_id.clone(),
                },
            ) {
                let _ = delivery.reply.send(Err(not_sent_after(error)));
                return false;
            }
            prior = Some(Status::Registered);
        }
        let Some(prior) = prior else {
            let queried = self.composer_operation(
                &view,
                &context,
                ComposerInputOperation::QuerySubmission {
                    submission_id: id,
                    original: None,
                },
            );
            let status = receipt_status(queried).unwrap_or(Status::NotSent);
            let _ = delivery.reply.send(Err(failure_for(status)));
            return false;
        };
        if prior != Status::Registered {
            let _ = delivery.reply.send(Err(failure_for(prior)));
            return false;
        }
        if let Err(error) = self.composer_operation(
            &view,
            &context,
            ComposerInputOperation::BeginSubmission {
                submission_id: id.clone(),
            },
        ) {
            // The record was Registered on this same owner turn, so failing the
            // begin write means this command never crossed the dispatch boundary.
            // Settling may itself hit the same storage failure; the caller-facing
            // classification must still remain NotSent.
            let _ = self.composer_operation(
                &view,
                &context,
                ComposerInputOperation::ResolveSubmission {
                    submission_id: id,
                    status: Status::NotSent,
                    conversation_id: conversation_id(command),
                    queued: Some(false),
                },
            );
            let _ = delivery.reply.send(Err(not_sent_after(error)));
            return false;
        }

        delivery.reply = SettlementTap::attach(
            &delivery.reply,
            self.owner_sender.clone(),
            id,
            conversation_id(command),
        );
        true
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn last_unanswered_reply_settles_unknown_but_sent_reply_settles_only_once() {
        for answer in [false, true] {
            let (owner, jobs) = mpsc::channel();
            let (sender, receiver) = mpsc::channel();
            let reply = SettlementTap::attach(
                &sender.into(),
                owner,
                "submission".into(),
                Some("conversation".into()),
            );
            let last = reply.clone();
            drop(reply);
            assert!(matches!(jobs.try_recv(), Err(mpsc::TryRecvError::Empty)));
            if answer {
                last.send(Err(Failure::invalid("明确拒绝"))).unwrap();
                assert!(receiver.recv().unwrap().is_err());
            }
            drop(last);
            let Job::SettleSubmission(settlement) = jobs.try_recv().unwrap() else {
                panic!("expected settlement");
            };
            assert_eq!(settlement.submission_id, "submission");
            assert_eq!(settlement.conversation_id.as_deref(), Some("conversation"));
            assert_eq!(
                settlement.status,
                if answer {
                    Status::NotSent
                } else {
                    Status::Unknown
                }
            );
            assert!(matches!(
                jobs.try_recv(),
                Err(mpsc::TryRecvError::Disconnected)
            ));
        }
    }

    #[test]
    fn invalid_settlement_does_not_retry() {
        assert!(!retryable_settlement(&Failure::invalid("发送未登记")));
        for class in [
            FailureClass::Io,
            FailureClass::Unavailable,
            FailureClass::Busy,
        ] {
            assert!(retryable_settlement(&Failure::new(class, "暂未写入")));
        }
    }

    use super::*;

    #[test]
    fn receipt_classification_uses_the_core_outcome() {
        let accepted = Err(Failure::new(FailureClass::Unavailable, "刷新失败")
            .with_code("message_delivery_accepted"));
        assert_eq!(status(&accepted), Status::Accepted);
        let unknown = Err(Failure::new(FailureClass::OutcomeUnknown, "超时"));
        assert_eq!(status(&unknown), Status::Unknown);
        let rejected = Err(Failure::new(FailureClass::Defect, "明确拒绝"));
        assert_eq!(status(&rejected), Status::NotSent);
    }

    #[test]
    fn queue_receipt_is_the_only_positive_attachment_evidence() {
        let result = |receipt| velune_application_api::SnapshotResult {
            snapshot: None,
            composer_target_basis: None,
            submitted_message_id: None,
            submission_receipt: receipt,
            continuation: None,
        };
        for (receipt, expected) in [
            (
                Some(SubmissionReceipt::Queued {
                    queue_id: "queue".into(),
                }),
                Some(true),
            ),
            (Some(SubmissionReceipt::Sending), Some(false)),
            (None, Some(false)),
        ] {
            let reply = Ok(ApplicationReply {
                revision: crate::Revision(0),
                response: Response::SendTurn(result(receipt)),
                host_clock_unix_ms: None,
            });
            assert_eq!(queue_evidence(&reply), expected);
        }
        let accepted_error = Err(Failure::new(FailureClass::Unavailable, "刷新失败")
            .with_code("message_delivery_accepted"));
        assert_eq!(
            queue_evidence(&accepted_error),
            None,
            "an accepted transport error cannot prove whether the input was queued"
        );
    }

    #[test]
    fn pre_dispatch_failure_is_forced_to_not_sent() {
        let failure = not_sent_after(Failure::new(
            FailureClass::OutcomeUnknown,
            "登记写入结果未知",
        ));
        assert_eq!(failure.code, "submission_not_dispatched");
        assert_ne!(failure.class(), FailureClass::OutcomeUnknown);
    }
}
