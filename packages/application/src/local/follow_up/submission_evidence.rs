use super::*;

impl QueuedTurn {
    pub(in crate::local) fn submission_id(&self) -> Option<&str> {
        self.request.submission_id.as_deref()
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct SubmissionEvidenceIds {
    pub(crate) queued: BTreeSet<String>,
    pub(crate) session: BTreeSet<String>,
}

impl CoreRuntime {
    pub(crate) fn memory_submission_evidence_ids(&self) -> SubmissionEvidenceIds {
        let mut evidence = SubmissionEvidenceIds::default();
        for session in std::iter::once(&self.session).chain(&self.parked) {
            evidence.queued.extend(
                session
                    .send_queue
                    .turns
                    .iter()
                    .filter_map(|turn| turn.submission_id().map(str::to_owned)),
            );
            if let Some(snapshot) = session.projected() {
                evidence.queued.extend(
                    snapshot
                        .follow_up
                        .queue
                        .iter()
                        .filter_map(|turn| turn.submission_id.clone()),
                );
                evidence.session.extend(
                    snapshot
                        .message_identity_confirmations
                        .iter()
                        .filter(|confirmation| confirmation.previous_id.starts_with("submission:"))
                        .filter(|confirmation| {
                            snapshot
                                .messages
                                .iter()
                                .any(|message| message.id == confirmation.current_id)
                        })
                        .map(|confirmation| confirmation.previous_id.clone()),
                );
            }
        }
        evidence
    }

    pub(crate) fn ledger_queued_submission_ids(&self) -> Option<BTreeSet<String>> {
        self.restart_recovery.queued_submission_ids()
    }
}
