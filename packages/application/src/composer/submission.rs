use super::{
    drafts::{nonempty, timestamp},
    *,
};
use ComposerSubmissionStatus as Status;

const RECEIPT_LIFETIME_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_SUBMISSIONS: usize = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RetiredSubmission {
    status: ComposerSubmissionStatus,
    retired_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DeliveryRecord {
    status: Status,
    #[serde(default = "timestamp")]
    registered_at: i64,
    #[serde(default = "timestamp")]
    status_at: i64,
    context: Option<ComposerContextKey>,
    conversation_id: Option<String>,
    source_input_id: Option<String>,
    cleared_revision: Option<u64>,
    retained_input_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    original_attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    queue_attachments: Vec<String>,
}

impl DeliveryRecord {
    pub(super) fn needs_queue_evidence(&self) -> bool {
        match self.status {
            Status::Unknown => true,
            Status::Accepted => {
                !self.original_attachments.is_empty() || !self.queue_attachments.is_empty()
            }
            Status::Registered | Status::Dispatching | Status::NotSent => false,
        }
    }

    pub(super) fn holds(&self, id: &str) -> bool {
        self.retained_input_id.as_deref() == Some(id)
    }

    pub(super) fn holds_unselectable(&self, id: &str) -> bool {
        self.holds(id) && matches!(self.status, Status::Registered | Status::Dispatching)
    }

    pub(super) fn conversation_id(&self) -> Option<&str> {
        self.conversation_id.as_deref()
    }

    pub(super) fn context(&self) -> Option<&ComposerContextKey> {
        self.context.as_ref()
    }

    pub(super) fn retained_input_id(&self) -> Option<&str> {
        self.retained_input_id.as_deref()
    }

    fn attach_conversation(
        &mut self,
        context: ComposerContextKey,
        conversation_id: String,
    ) -> bool {
        if self.context.is_none()
            || self.context == Some(ComposerContextKey::NewConversation)
            || self.conversation_id.is_none()
            || self.conversation_id().and_then(LocalConversation::of)
                == Some(LocalConversation::Draft)
        {
            self.context = Some(context);
            self.conversation_id = Some(conversation_id);
            return true;
        }
        false
    }

    fn tombstone(status: Status) -> Self {
        Self {
            status,
            registered_at: timestamp(),
            status_at: timestamp(),
            context: None,
            conversation_id: None,
            source_input_id: None,
            cleared_revision: None,
            retained_input_id: None,
            original_attachments: Vec::new(),
            queue_attachments: Vec::new(),
        }
    }
}

pub(super) fn operation_id(operation: &ComposerInputOperation) -> Option<&str> {
    use ComposerInputOperation::*;
    match operation {
        RegisterSubmission { registration } => Some(&registration.submission_id),
        RegisterEditSubmission { submission_id, .. }
        | RegisterSideChatSubmission { submission_id, .. }
        | BeginSubmission { submission_id }
        | ResolveSubmission { submission_id, .. }
        | QuerySubmission { submission_id, .. }
        | DiscardSubmission { submission_id } => Some(submission_id),
        _ => None,
    }
}

fn validate_submission_id(id: &str) -> Result<(), Error> {
    let Some((time, nonce)) = id
        .strip_prefix("submission:")
        .and_then(|value| value.split_once(':'))
    else {
        return Err(Error::invalid("发送标识格式无效"));
    };
    if time.is_empty() || time.len() > 20 || !time.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::invalid("发送标识格式无效"));
    }
    validate_id(nonce)
}

fn valid_for_dispatch(record: &DeliveryRecord) -> bool {
    timestamp().saturating_sub(record.registered_at) <= RECEIPT_LIFETIME_MS
}

fn expires(record: &DeliveryRecord) -> bool {
    let bounded = match record.status {
        Status::Accepted | Status::NotSent => true,
        Status::Unknown => record.retained_input_id.is_none(),
        Status::Registered | Status::Dispatching => false,
    };
    bounded && timestamp().saturating_sub(record.status_at) > RECEIPT_LIFETIME_MS
}

impl Stored {
    fn attach_submission_draft(
        &mut self,
        record: &mut DeliveryRecord,
        context: ComposerContextKey,
    ) {
        let previous = self.submission_draft_context(record);
        if record.attach_conversation(context.clone(), context.conversation_id().into())
            && let Some(id) = record.retained_input_id()
        {
            self.move_draft(id, previous.as_ref(), &context);
        }
    }

    pub(super) fn promote_submission(&mut self, id: &str, context: ComposerContextKey) {
        if let Some(mut record) = self.drafts.submissions.remove(id) {
            self.attach_submission_draft(&mut record, context);
            self.drafts.submissions.insert(id.into(), record);
        }
    }

    fn retire_submission(&mut self, id: &str) {
        if let Some(record) = self.drafts.submissions.remove(id) {
            self.drafts.retired_submissions.insert(
                id.into(),
                RetiredSubmission {
                    status: record.status,
                    retired_at: timestamp(),
                },
            );
            while self.drafts.retired_submissions.len() > MAX_SUBMISSIONS {
                let Some(oldest) = self
                    .drafts
                    .retired_submissions
                    .iter()
                    .min_by(|(left_id, left), (right_id, right)| {
                        (left.retired_at, *left_id).cmp(&(right.retired_at, *right_id))
                    })
                    .map(|(id, _)| id.clone())
                else {
                    break;
                };
                self.drafts.retired_submissions.remove(&oldest);
            }
        }
    }

    fn prune_submissions(&mut self) {
        let expired: Vec<_> = self
            .drafts
            .submissions
            .iter()
            .filter(|&(_, record)| expires(record))
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            self.retire_submission(&id);
        }
    }

    fn evict_terminal_receipts(&mut self) {
        let pressure = self
            .drafts
            .submissions
            .values()
            .filter(|record| matches!(record.status, Status::Accepted | Status::NotSent))
            .count();
        if pressure < MAX_SUBMISSIONS {
            return;
        }
        let mut terminal: Vec<_> = self
            .drafts
            .submissions
            .iter()
            .filter(|(_, record)| matches!(record.status, Status::Accepted | Status::NotSent))
            .map(|(id, record)| (record.status_at, id.clone()))
            .collect();
        terminal.sort();
        for (_, id) in terminal.into_iter().take(pressure + 1 - MAX_SUBMISSIONS) {
            self.retire_submission(&id);
        }
    }

    fn admit_submission(&mut self, id: &str) -> Result<(), Error> {
        validate_submission_id(id)?;
        if self.drafts.retired_submissions.contains_key(id) {
            return Err(Failure::new(FailureClass::Stale, "发送标识已登记或已结清").into());
        }
        self.prune_submissions();
        self.evict_terminal_receipts();
        let active = self
            .drafts
            .submissions
            .values()
            .filter(|record| matches!(record.status, Status::Registered | Status::Dispatching))
            .count();
        if active >= MAX_SUBMISSIONS {
            return Err(Failure::new(FailureClass::Busy, "发送登记已满，请先结清已有发送").into());
        }
        Ok(())
    }

    pub(super) fn submission_receipt(&self, id: &str) -> Option<ComposerSubmissionReceipt> {
        if let Some(record) = self.drafts.submissions.get(id) {
            return Some(ComposerSubmissionReceipt {
                submission_id: id.into(),
                status: record.status,
                conversation_id: record.conversation_id.clone(),
                retained_input_id: record.retained_input_id.clone(),
            });
        }
        self.drafts
            .retired_submissions
            .get(id)
            .map(|retired| ComposerSubmissionReceipt {
                submission_id: id.into(),
                status: retired.status,
                conversation_id: None,
                retained_input_id: None,
            })
    }

    pub(super) fn register_submission(
        &mut self,
        registration: ComposerSubmissionRegistration,
    ) -> Result<(), Error> {
        let ComposerSubmissionRegistration {
            submission_id,
            context,
            input_id,
            expected_revision,
            content,
        } = registration;
        if self.drafts.submissions.contains_key(&submission_id) {
            // A previously sealed ID cannot be reopened by a delayed registration.
            return Err(Failure::new(FailureClass::Stale, "发送标识已登记或已结清").into());
        }
        self.admit_submission(&submission_id)?;
        validate_context(&context)?;
        validate_id(&input_id)?;
        if !nonempty(&content)
            || !self
                .state
                .bindings
                .iter()
                .any(|binding| binding.context == context && binding.input_id == input_id)
        {
            return Err(Error::invalid("原稿或输入关联已变化"));
        }
        // The selected unknown original is being dispatched explicitly. The
        // providers currently give no retry-idempotency guarantee for an unknown
        // send, so seal the old original in the same write as the new registration.
        for record in self.drafts.submissions.values_mut() {
            if record.status == Status::Unknown && record.holds(&input_id) {
                record.retained_input_id = None;
            }
        }
        let source = self
            .state
            .inputs
            .iter_mut()
            .find(|input| input.id == input_id)
            .ok_or_else(|| Error::invalid("原稿输入不存在"))?;
        if source.revision != expected_revision {
            return Err(Failure::new(FailureClass::Stale, "发送前输入已在另一端更新").into());
        }
        if source.content != content {
            return Err(Failure::new(FailureClass::Stale, "发送原稿与当前输入不一致").into());
        }
        source.content = Default::default();
        source.revision = source
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::invalid("输入修订已达上限"))?;
        let cleared_revision = Some(source.revision);
        let retained_id = identity();
        let original_attachments = content
            .attachments
            .iter()
            .map(|attachment| attachment.id.clone())
            .collect();
        self.retain_draft(retained_id.clone(), content, Some(context.clone()), false);
        let conversation_id = match &context {
            ComposerContextKey::NewConversation => None,
            ComposerContextKey::Conversation {
                conversation_id, ..
            } => Some(conversation_id.clone()),
        };
        self.drafts.submissions.insert(
            submission_id,
            DeliveryRecord {
                status: Status::Registered,
                registered_at: timestamp(),
                status_at: timestamp(),
                context: Some(context),
                conversation_id,
                source_input_id: Some(input_id),
                cleared_revision,
                retained_input_id: Some(retained_id),
                original_attachments,
                queue_attachments: Vec::new(),
            },
        );
        Ok(())
    }

    pub(super) fn register_edit_submission(
        &mut self,
        id: String,
        context: ComposerContextKey,
        content: ComposerInputContent,
    ) -> Result<(), Error> {
        if self.drafts.submissions.contains_key(&id) {
            return Err(Failure::new(FailureClass::Stale, "发送标识已登记或已结清").into());
        }
        self.admit_submission(&id)?;
        validate_context(&context)?;
        let ComposerContextKey::Conversation {
            conversation_id, ..
        } = &context
        else {
            return Err(Error::invalid("历史编辑需要已有会话"));
        };
        if !nonempty(&content) {
            return Err(Error::invalid("原稿为空"));
        }
        let retained = identity();
        let mut record = DeliveryRecord::tombstone(Status::Registered);
        record.conversation_id = Some(conversation_id.clone());
        record.context = Some(context.clone());
        record.original_attachments = content
            .attachments
            .iter()
            .map(|file| file.id.clone())
            .collect();
        record.retained_input_id = Some(retained.clone());
        self.retain_draft(retained, content, Some(context), false);
        self.drafts.submissions.insert(id, record);
        Ok(())
    }

    pub(super) fn register_side_chat_submission(
        &mut self,
        id: String,
        side_chat_id: String,
    ) -> Result<(), Error> {
        if self.drafts.submissions.contains_key(&id) {
            return Err(Failure::new(FailureClass::Stale, "发送标识已登记或已结清").into());
        }
        self.admit_submission(&id)?;
        let mut record = DeliveryRecord::tombstone(Status::Registered);
        record.conversation_id = Some(side_chat_id);
        self.drafts.submissions.insert(id, record);
        Ok(())
    }

    pub(super) fn begin_submission(&mut self, id: &str) -> Result<(), Error> {
        let record = self
            .drafts
            .submissions
            .get_mut(id)
            .ok_or_else(|| Error::invalid("发送未登记"))?;
        if record.status != Status::Registered || !valid_for_dispatch(record) {
            return Err(Failure::new(FailureClass::Stale, "发送已开始或已结清").into());
        }
        record.status = Status::Dispatching;
        Ok(())
    }

    fn settle_original(&mut self, record: &mut DeliveryRecord, restore: bool) -> Result<(), Error> {
        let Some(retained_id) = record.retained_input_id.take() else {
            return Ok(());
        };
        let Some(original) = self
            .state
            .inputs
            .iter()
            .find(|input| input.id == retained_id)
            .cloned()
        else {
            return Ok(());
        };
        let bound = self
            .state
            .bindings
            .iter()
            .any(|binding| binding.input_id == retained_id);
        if restore {
            if bound {
                return Ok(());
            }
            if let Some(context) = self.submission_draft_context(record) {
                self.record_detached_draft(&retained_id, &context);
            }
            if !self.state.bindings.iter().any(|binding| {
                Some(&binding.context) == record.context()
                    && Some(binding.input_id.as_str()) == record.source_input_id.as_deref()
            }) {
                return Ok(());
            }
            let Some(source) = self.state.inputs.iter_mut().find(|input| {
                Some(input.id.as_str()) == record.source_input_id.as_deref()
                    && Some(input.revision) == record.cleared_revision
                    && !nonempty(&input.content)
            }) else {
                return Ok(());
            };
            source.content = original.content;
            source.revision = source
                .revision
                .checked_add(1)
                .ok_or_else(|| Error::invalid("输入修订已达上限"))?;
        } else if bound {
            // A user may explicitly select and edit an unknown item while a late
            // receipt arrives. Consume just the original revision, preserving edits.
            if original.revision == 1 {
                let current = self
                    .state
                    .inputs
                    .iter_mut()
                    .find(|input| input.id == retained_id)
                    .unwrap();
                current.content = Default::default();
                current.revision += 1;
            }
            return Ok(());
        }
        self.state.inputs.retain(|input| input.id != retained_id);
        Ok(())
    }

    pub(super) fn resolve_submission(
        &mut self,
        id: &str,
        status: Status,
        conversation_id: Option<String>,
        queued: Option<bool>,
    ) -> Result<(), Error> {
        if !matches!(status, Status::Accepted | Status::NotSent | Status::Unknown) {
            return Err(Error::invalid("发送结论无效"));
        }
        if self.drafts.retired_submissions.contains_key(id) {
            return Ok(());
        }
        let Some(mut record) = self.drafts.submissions.remove(id) else {
            return Err(Error::invalid("发送未登记"));
        };
        if !matches!(record.status, Status::Accepted | Status::NotSent) {
            if record.conversation_id.is_none()
                && let Some(conversation_id) = conversation_id
            {
                if status == Status::Unknown {
                    let context = ComposerContextKey::Conversation {
                        owner_id: self.state.owner_id.clone(),
                        conversation_id,
                    };
                    self.attach_submission_draft(&mut record, context);
                } else {
                    // A creation receipt can name a conversation even when binding failed.
                    record.conversation_id = Some(conversation_id);
                }
            }
            match status {
                Status::Accepted => {
                    self.settle_original(&mut record, false)?;
                    if queued == Some(true) && record.queue_attachments.is_empty() {
                        record.queue_attachments = record.original_attachments.clone();
                    }
                    if queued.is_some() {
                        record.original_attachments.clear();
                    }
                    if queued == Some(false) {
                        record.queue_attachments.clear();
                    }
                }
                Status::NotSent => {
                    self.settle_original(&mut record, true)?;
                    record.original_attachments.clear();
                    record.queue_attachments.clear();
                }
                Status::Unknown => (),
                _ => unreachable!(),
            }
            if record.status != status {
                record.status_at = timestamp();
            }
            record.status = status;
        }
        self.drafts.submissions.insert(id.into(), record);
        Ok(())
    }

    pub(super) fn query_submission(
        &mut self,
        id: &str,
        original: Option<ComposerSubmissionRegistration>,
    ) -> Result<(), Error> {
        if self.drafts.retired_submissions.contains_key(id) {
            return Ok(());
        }
        match self.drafts.submissions.get(id).map(|record| record.status) {
            None => {
                self.admit_submission(id)?;
                if let Some(original) = original {
                    if original.submission_id != id {
                        return Err(Error::invalid("原稿发送标识不匹配"));
                    }
                    // An offline caller may still hold an original whose registration
                    // never reached us. Recover it here under the same atomic barrier.
                    let unchanged = self.state.bindings.iter().any(|binding| {
                        binding.context == original.context && binding.input_id == original.input_id
                    }) && self.state.inputs.iter().any(|input| {
                        input.id == original.input_id
                            && input.revision == original.expected_revision
                            && input.content == original.content
                    });
                    if unchanged {
                        self.register_submission(original)?;
                        self.resolve_submission(id, Status::NotSent, None, None)?;
                    } else if !self.has_input_content(&original.context, &original.content) {
                        self.retain_draft(
                            identity(),
                            original.content,
                            Some(original.context),
                            false,
                        );
                    }
                }
                self.drafts
                    .submissions
                    .insert(id.into(), DeliveryRecord::tombstone(Status::NotSent));
            }
            Some(Status::Registered) => self.resolve_submission(id, Status::NotSent, None, None)?,
            _ => (),
        }
        Ok(())
    }

    pub(super) fn discard_submission(&mut self, id: &str) -> Result<(), Error> {
        let Some(mut record) = self.drafts.submissions.remove(id) else {
            return Ok(());
        };
        self.settle_original(&mut record, false)?;
        let status = match record.status {
            Status::Registered => Status::NotSent,
            Status::Dispatching => Status::Unknown,
            status => status,
        };
        // A discard still seals the sending ID, including against late requests.
        let mut tombstone = DeliveryRecord::tombstone(status);
        tombstone.original_attachments = record.original_attachments;
        tombstone.queue_attachments = record.queue_attachments;
        self.drafts.submissions.insert(id.into(), tombstone);
        Ok(())
    }

    pub(super) fn recover_submissions(&mut self) -> Result<(), Error> {
        let pending: Vec<_> = self
            .drafts
            .submissions
            .iter()
            .filter_map(|(id, record)| {
                let status = match record.status {
                    Status::Registered => Status::NotSent,
                    Status::Dispatching => Status::Unknown,
                    _ => return None,
                };
                Some((id.clone(), status))
            })
            .collect();
        if !pending.is_empty() {
            self.state.revision = self
                .state
                .revision
                .checked_add(1)
                .ok_or_else(|| Error::invalid("共享输入修订已达上限"))?;
        }
        for (id, status) in pending {
            self.resolve_submission(&id, status, None, None)?;
        }
        self.prune_submissions();
        Ok(())
    }

    pub(super) fn observe_submission_evidence(
        &mut self,
        queued_ids: &BTreeSet<String>,
        session_ids: &BTreeSet<String>,
    ) -> Result<(), Error> {
        let known: Vec<_> = self.drafts.submissions.keys().cloned().collect();
        for id in known {
            let queued = queued_ids.contains(&id);
            let session = session_ids.contains(&id);
            if queued || session {
                {
                    let record = self
                        .drafts
                        .submissions
                        .get_mut(&id)
                        .expect("known submission");
                    if queued && record.queue_attachments.is_empty() {
                        record.queue_attachments = record.original_attachments.clone();
                    }
                    if !queued {
                        record.queue_attachments.clear();
                    }
                    record.original_attachments.clear();
                }
                self.resolve_submission(&id, Status::Accepted, None, Some(queued))?;
            } else {
                let record = self
                    .drafts
                    .submissions
                    .get_mut(&id)
                    .expect("known submission");
                record.queue_attachments.clear();
                if matches!(record.status, Status::Accepted | Status::NotSent) {
                    record.original_attachments.clear();
                }
            }
        }
        Ok(())
    }

    pub(super) fn forget_submissions(&mut self, context: &ComposerContextKey) -> Result<(), Error> {
        let ids: Vec<_> = self
            .drafts
            .submissions
            .iter()
            .filter(|(_, record)| {
                record.retained_input_id().is_none()
                    && self.submission_draft_context(record).as_ref() == Some(context)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.discard_submission(&id)?;
        }
        Ok(())
    }

    /// Retained inputs keep their attachment records live. Once a submission
    /// loses its original, remove only those attachments with no other input.
    pub(super) fn prune_submission_attachments(&mut self, previous: &Stored) -> Vec<String> {
        let candidates: BTreeSet<_> = previous
            .drafts
            .submissions
            .values()
            .filter_map(|record| record.retained_input_id.as_ref())
            .filter_map(|id| previous.state.inputs.iter().find(|input| &input.id == id))
            .flat_map(|input| {
                input
                    .content
                    .attachments
                    .iter()
                    .map(|attachment| attachment.id.clone())
            })
            .chain(previous.drafts.submissions.values().flat_map(|record| {
                record
                    .original_attachments
                    .iter()
                    .chain(record.queue_attachments.iter())
                    .cloned()
            }))
            .collect();
        let referenced: BTreeSet<_> = self
            .state
            .inputs
            .iter()
            .flat_map(|input| {
                input
                    .content
                    .attachments
                    .iter()
                    .map(|attachment| &attachment.id)
            })
            .chain(self.drafts.submissions.values().flat_map(|record| {
                record
                    .original_attachments
                    .iter()
                    .chain(record.queue_attachments.iter())
            }))
            .collect();
        let removed: Vec<_> = candidates
            .into_iter()
            .filter(|id| !referenced.contains(id))
            .collect();
        self.attachments
            .retain(|attachment| !removed.contains(&attachment.id));
        removed
    }
}

#[cfg(test)]
mod edit_tests;
#[cfg(test)]
mod tests;
