use super::continuation::{prefix_digest, prefix_digest_matches};
use super::{CoreRuntime, RuntimeError};
use crate::config::{ConversationCutoff, ConversationLink};
use crate::{Failure, SnapshotResult};
use serde::{Deserialize, Serialize};
use velune_application_api::{
    ContinuationAssociation, ContinuationDispatch, ContinuationReceipt, ContinuationTarget,
    SubmissionReceipt,
};
use velune_conversation::ConversationSnapshot;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PendingAssociation {
    recovery_id: String,
    failure: Failure,
    previous: Option<ConversationLink>,
    backup_edit: bool,
    candidate: ConversationLink,
    source_runtime_id: String,
    source_native_id: String,
    source: ConversationCutoff,
}

fn association_file(home: &std::path::Path, conversation_id: &str) -> std::path::PathBuf {
    use sha2::{Digest, Sha256};
    home.join("continuation-associations").join(format!(
        "{:x}.json",
        Sha256::digest(conversation_id.as_bytes())
    ))
}

impl PendingAssociation {
    fn receipt(&self) -> ContinuationReceipt {
        let tail = self
            .candidate
            .segments
            .last()
            .expect("persisted continuation target");
        ContinuationReceipt {
            conversation_id: self.candidate.id.clone(),
            target: ContinuationTarget::Imported {
                runtime_id: tail.runtime_instance_id.clone(),
                native_conversation_id: tail.native_conversation_id.clone(),
            },
            association: ContinuationAssociation::Pending {
                failure: self.failure.clone(),
                recovery_id: Some(self.recovery_id.clone()),
                recovery_failure: None,
            },
            dispatch: ContinuationDispatch::NotAttempted,
        }
    }
}

fn conflict() -> RuntimeError {
    Failure::new(
        velune_application_api::FailureClass::Stale,
        "交接来源或原生副本已变化，请重新读取会话",
    )
    .into()
}

pub(super) enum ContinuationPurpose {
    Handoff,
    Edit,
}

impl CoreRuntime {
    pub(super) fn commit_continuation(
        &mut self,
        link: &ConversationLink,
        source: &ConversationSnapshot,
        purpose: ContinuationPurpose,
    ) -> Result<ContinuationReceipt, RuntimeError> {
        let tail = link.segments.last().expect("continuation target");
        let (runtime_id, native_conversation_id) = (
            tail.runtime_instance_id.clone(),
            tail.native_conversation_id.clone(),
        );
        let backup_edit = matches!(purpose, ContinuationPurpose::Edit);
        let imported = tail.imported.is_some();
        let target = if imported {
            ContinuationTarget::Imported {
                runtime_id,
                native_conversation_id,
            }
        } else {
            ContinuationTarget::Prepared {
                runtime_id,
                native_conversation_id,
            }
        };
        let mut receipt = ContinuationReceipt {
            conversation_id: link.id.clone(),
            target,
            association: ContinuationAssociation::Committed,
            dispatch: ContinuationDispatch::NotAttempted,
        };
        let result = (|| {
            if backup_edit {
                self.backup_edit_links()?;
            }
            self.install_continuation_link(link)
        })();
        if let Err(error) = result {
            if !imported {
                return Err(error);
            }
            let failure = Failure::from(error);
            let saved = (|| -> Result<_, RuntimeError> {
                let pending = PendingAssociation {
                    recovery_id: super::execution_workers::submission_id()?,
                    failure: failure.clone(),
                    previous: self
                        .conversation_links
                        .iter()
                        .find(|existing| existing.id == link.id)
                        .cloned(),
                    candidate: link.clone(),
                    backup_edit,
                    source_runtime_id: source.conversation.runtime_id.clone(),
                    source_native_id: source.conversation.id.clone(),
                    source: ConversationCutoff {
                        message_count: source.messages.len() as u64,
                        prefix_digest: prefix_digest(&source.messages)?,
                    },
                };
                let path = association_file(&self.options.home_directory, &link.id);
                std::fs::create_dir_all(path.parent().expect("association directory"))?;
                crate::repository::commit(&path, &serde_json::to_vec(&pending)?)?;
                Ok(pending.receipt())
            })();
            receipt = match saved {
                Ok(receipt) => receipt,
                Err(error) => {
                    receipt.association = ContinuationAssociation::Pending {
                        failure,
                        recovery_id: None,
                        recovery_failure: Some(error.into()),
                    };
                    receipt
                }
            };
        }
        Ok(receipt)
    }

    fn install_continuation_link(&mut self, link: &ConversationLink) -> Result<(), RuntimeError> {
        let mut links = self.conversation_links.clone();
        links.retain(|existing| existing.id != link.id);
        links.push(link.clone());
        self.store_links(links)
    }

    fn pending_association(
        &self,
        conversation_id: &str,
    ) -> Result<Option<PendingAssociation>, RuntimeError> {
        let path = association_file(&self.options.home_directory, conversation_id);
        let Some(bytes) = crate::persistence_migrations::read_optional(&path)? else {
            return Ok(None);
        };
        let pending: PendingAssociation = serde_json::from_slice(&bytes)?;
        if pending.candidate.id != conversation_id || pending.candidate.segments.len() < 2 {
            return Err(RuntimeError::invalid("关联恢复记录无效"));
        }
        Ok(Some(pending))
    }

    pub(super) fn interrupted_continuation(
        &mut self,
        conversation_id: &str,
    ) -> Result<Option<SnapshotResult>, RuntimeError> {
        let Some(pending) = self.pending_association(conversation_id)? else {
            return Ok(None);
        };
        let previous = self
            .conversation_links
            .iter()
            .find(|link| link.id == conversation_id);
        if previous != pending.previous.as_ref() || previous == Some(&pending.candidate) {
            return Ok(None);
        }
        let Some(active) = self.session.projected() else {
            return Ok(None);
        };
        if active.conversation.runtime_id != pending.source_runtime_id
            || active.conversation.id != pending.source_native_id
        {
            return Ok(None);
        }
        let source = self.read_history(&pending.source_runtime_id, &pending.source_native_id)?;
        if source.messages.len() as u64 != pending.source.message_count
            || !prefix_digest_matches(&source.messages, &pending.source.prefix_digest)?
        {
            return Ok(None);
        }
        Ok(Some(self.continuation_result(pending.receipt())))
    }

    pub(crate) fn recover_continuation_association(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        recovery_id: &str,
    ) -> Result<ContinuationReceipt, RuntimeError> {
        let pending = self
            .pending_association(conversation_id)?
            .filter(|pending| pending.recovery_id == recovery_id)
            .ok_or_else(conflict)?;
        let candidate = &pending.candidate;
        let first = candidate.segments.first().ok_or_else(conflict)?;
        let tail = candidate.segments.last().ok_or_else(conflict)?;
        if candidate.id != conversation_id || first.runtime_instance_id != runtime_id {
            return Err(conflict());
        }
        let imported = tail.imported.as_ref().ok_or_else(conflict)?;
        let disk = self.repository.load_conversation_links()?;
        let previous = disk.iter().find(|link| link.id == candidate.id);
        if previous != Some(candidate) {
            if previous != pending.previous.as_ref()
                || disk != self.conversation_links
                || disk.iter().any(|link| {
                    link.segments.iter().any(|segment| {
                        segment.runtime_instance_id == tail.runtime_instance_id
                            && segment.native_conversation_id == tail.native_conversation_id
                    })
                })
            {
                return Err(conflict());
            }
            self.with_conversation_focus(conversation_id, |core| -> Result<(), RuntimeError> {
                core.ensure_work_ended()?;
                if core.turn_running() || core.session.executing() {
                    return Err(RuntimeError::busy());
                }
                core.require_input_access()?;
                Ok(())
            })?;
            let source =
                self.read_history(&pending.source_runtime_id, &pending.source_native_id)?;
            if source.messages.len() as u64 != pending.source.message_count
                || !prefix_digest_matches(&source.messages, &pending.source.prefix_digest)?
                || source.conversation.id != pending.source_native_id
            {
                return Err(conflict());
            }
            let mut checked_source = Some(source);
            let (snapshot, projection) = self.read_link_with(candidate, |segment| {
                if segment.deleted {
                    return Err(conflict());
                }
                if segment.runtime_instance_id == pending.source_runtime_id
                    && segment.native_conversation_id == pending.source_native_id
                    && let Some(source) = checked_source.take()
                {
                    return Ok(source);
                }
                self.read_segment(segment)
            })?;
            if !projection.gaps.is_empty()
                || snapshot.messages.len() as u64 != imported.prefix.message_count
                || !prefix_digest_matches(&snapshot.messages, &imported.prefix.prefix_digest)?
                || snapshot.conversation.id != tail.native_conversation_id
            {
                return Err(conflict());
            }
            self.with_conversation_focus(conversation_id, |core| -> Result<(), RuntimeError> {
                if pending.backup_edit {
                    core.backup_edit_links()?;
                }
                core.invalidate_execution()?;
                core.install_continuation_link(candidate)?;
                core.present_history(snapshot, Some(projection));
                Ok(())
            })?;
        }
        Ok(ContinuationReceipt {
            conversation_id: candidate.id.clone(),
            target: ContinuationTarget::Imported {
                runtime_id: tail.runtime_instance_id.clone(),
                native_conversation_id: tail.native_conversation_id.clone(),
            },
            association: ContinuationAssociation::Committed,
            dispatch: ContinuationDispatch::NotAttempted,
        })
    }

    pub(super) fn continuation_result(&mut self, receipt: ContinuationReceipt) -> SnapshotResult {
        let mut result = self.snapshot_result().unwrap_or(SnapshotResult {
            snapshot: None,
            composer_target_basis: None,
            submitted_message_id: None,
            submission_receipt: None,
            continuation: None,
        });
        if result
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.conversation.id != receipt.conversation_id)
        {
            result.snapshot = None;
            result.composer_target_basis = None;
        }
        result.continuation = Some(receipt);
        result
    }

    pub(super) fn unassociated_import(
        &mut self,
        conversation_id: String,
        runtime_id: String,
        native_conversation_id: String,
        error: RuntimeError,
    ) -> SnapshotResult {
        self.continuation_result(ContinuationReceipt {
            conversation_id,
            target: ContinuationTarget::Imported {
                runtime_id,
                native_conversation_id,
            },
            association: ContinuationAssociation::NotAttempted {
                failure: error.into(),
            },
            dispatch: ContinuationDispatch::NotAttempted,
        })
    }

    pub(super) fn continuation_dispatch(
        &mut self,
        mut receipt: ContinuationReceipt,
        result: Result<SnapshotResult, RuntimeError>,
    ) -> SnapshotResult {
        if let Some(ticket) = self.started_execution_ticket() {
            self.continuation_replies.insert(ticket, receipt.clone());
            receipt.dispatch = ContinuationDispatch::AwaitingReceipt;
        } else {
            receipt.dispatch = match &result {
                Ok(SnapshotResult {
                    submission_receipt: Some(SubmissionReceipt::Queued { queue_id }),
                    ..
                }) => ContinuationDispatch::Queued {
                    queue_id: queue_id.clone(),
                },
                Ok(_) => ContinuationDispatch::Accepted { diagnostic: None },
                Err(error) => continuation_dispatch_failure(error),
            };
        }
        let mut result = result.unwrap_or_else(|_| self.continuation_result(receipt.clone()));
        result.continuation = Some(receipt);
        result
    }

    pub(crate) fn take_continuation_reply(
        &mut self,
        ticket: super::execution_workers::ExecutionTicket,
    ) -> Option<ContinuationReceipt> {
        self.continuation_replies.remove(&ticket)
    }
}

pub(crate) fn continuation_dispatch_failure(error: &RuntimeError) -> ContinuationDispatch {
    let failure = Failure::from(error);
    if error.delivery_accepted() {
        ContinuationDispatch::Accepted {
            diagnostic: Some(failure),
        }
    } else if error.delivery_unknown() {
        ContinuationDispatch::Unknown { failure }
    } else {
        ContinuationDispatch::Rejected { failure }
    }
}
