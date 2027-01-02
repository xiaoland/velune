use super::*;
use crate::local::attachments::{AttachmentWork, StagedAttachments};

pub(super) const COHUB_QUEUE_EDIT_UNAVAILABLE: &str =
    "Cohub 排队消息由服务端排序，可删除或插入当前轮次";

pub(super) const EXTERNAL_QUEUE_EDIT_UNAVAILABLE: &str =
    "此排队消息由持有方管理，Velune 无法修改或中断";

impl CoreRuntime {
    pub(crate) fn send_queue(
        &mut self,
        conversation_id: &str,
        operation: SendQueueOperation,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.send_queue_submission(conversation_id, operation, None, None)
    }

    pub(crate) fn withdraw_queued_turn(
        &mut self,
        conversation_id: &str,
        id: String,
        expected_revision: u64,
        composer: &mut crate::composer::ComposerInputs,
    ) -> Result<SnapshotResult, RuntimeError> {
        if self.session.conversation_id() != Some(conversation_id) {
            return Err(RuntimeError::invalid("排队会话已不可用"));
        }
        if id.starts_with("codex-queued:") {
            return Err(RuntimeError::invalid(EXTERNAL_QUEUE_EDIT_UNAVAILABLE));
        }
        if id.starts_with("cohub-queued:") {
            return Err(RuntimeError::invalid(COHUB_QUEUE_EDIT_UNAVAILABLE));
        }
        self.validate_local_queue_operation(&SendQueueOperation::Withdraw {
            id: id.clone(),
            expected_revision,
        })?;
        let queue = &self.session.send_queue;
        let index = queue.position_at_revision(&id, expected_revision)?;
        composer.restore_queued_turn(conversation_id, &queue.turns[index].request)?;
        self.send_queue(
            conversation_id,
            SendQueueOperation::Remove {
                id,
                expected_revision: None,
            },
        )
    }

    fn replace_queued_turn(
        &mut self,
        id: &str,
        expected_revision: u64,
        target_runtime_id: String,
        selection: Option<ModelSelection>,
        retained_attachments: Vec<u32>,
        mut turn: ComposedTurn,
    ) -> Result<SnapshotResult, RuntimeError> {
        let queue = &self.session.send_queue;
        let index = queue.position_at_revision(id, expected_revision)?;
        let queued = &queue.turns[index];
        let previous = &queued.request;
        let target_changed = previous.runtime_id != target_runtime_id;
        let config_changed = target_changed
            || previous.selection != selection
            || previous.turn.effort != turn.effort
            || previous.turn.permission_mode != turn.permission_mode;
        if config_changed
            && queue
                .preparation
                .as_ref()
                .is_some_and(|gate| gate.queued_message_id == id)
        {
            return Err(RuntimeError::invalid(
                "已为此消息准备接续，当前仅可修改正文和附件",
            ));
        }
        let mut retained = std::collections::HashSet::new();
        let mut attachments =
            Vec::with_capacity(retained_attachments.len() + turn.attachments.len());
        for index in retained_attachments {
            let path = previous
                .turn
                .attachments
                .get(index as usize)
                .filter(|_| retained.insert(index))
                .ok_or_else(|| RuntimeError::invalid("要保留的排队附件无效，请重新打开编辑"))?;
            attachments.push(path.clone());
        }
        let retained_count = attachments.len();
        attachments.append(&mut turn.attachments);
        turn.attachments = attachments;
        if turn.text.trim().is_empty() && turn.attachments.is_empty() {
            return Err(RuntimeError::invalid("请输入消息或添加附件"));
        }
        let new_inputs = if target_changed {
            turn.attachments.as_slice()
        } else {
            &turn.attachments[retained_count..]
        };
        if config_changed || !new_inputs.is_empty() {
            let conversation_id = previous.conversation_id.clone();
            let options = self.resolve_turn_request(
                &target_runtime_id,
                &conversation_id,
                selection.as_ref(),
                &turn,
            )?;
            self.prepare_turn_message(options.runtime(), "", new_inputs)?;
        }

        let mut replacement = self.session.send_queue.turns[index].clone();
        let request = replacement.edit()?;
        request.runtime_id = target_runtime_id;
        request.selection = selection;
        request.turn = turn;
        self.persist_recovered_queue_edit(id, |turns, index| {
            turns[index] = replacement.clone();
            Ok(())
        })?;
        if replacement.mcp {
            self.cancel_mcp_queued(id)?;
            replacement.mcp = false;
        }
        self.session.send_queue.turns[index] = replacement;
        self.send_next_queued();
        self.snapshot_result()
    }

    pub(in crate::local) fn capture_queued_steer_attachment_work(
        &self,
        conversation: &str,
        id: &str,
        revision: Option<u64>,
    ) -> Result<Option<AttachmentWork>, RuntimeError> {
        if id.starts_with("cohub-queued:") {
            return Ok(None);
        }
        let session = self.attachment_session(conversation)?;
        let queue = &session.send_queue;
        let index = queue.operation_position(id, revision)?;
        self.capture_active_attachment_work(
            session,
            conversation,
            &queue.turns[index].request.turn.attachments,
        )
    }

    pub(in crate::local) fn require_queue_access(&mut self) -> Result<(), RuntimeError> {
        self.require_input_access()?;
        let snapshot = self
            .native_snapshot()
            .ok_or_else(|| RuntimeError::invalid("请选择会话"))?;
        Self::submission_admission(
            &self.session,
            &ConversationHead::from_native_state(&snapshot),
        )
        .accept_queue
        .map_err(|error| RuntimeError::invalid(error))?;
        Ok(())
    }

    fn handle_external_queue_operation(
        &mut self,
        conversation_id: &str,
        operation: &SendQueueOperation,
        submission_id: Option<String>,
    ) -> Result<Option<SnapshotResult>, RuntimeError> {
        match operation {
            SendQueueOperation::Move { id, .. }
            | SendQueueOperation::Replace { id, .. }
            | SendQueueOperation::Edit { id, .. }
            | SendQueueOperation::Withdraw { id, .. }
            | SendQueueOperation::Remove { id, .. }
            | SendQueueOperation::Steer { id, .. }
            | SendQueueOperation::RetryUnknown { id, .. }
            | SendQueueOperation::DiscardUnknown { id, .. }
                if id.starts_with("codex-queued:") =>
            {
                return Err(RuntimeError::invalid(EXTERNAL_QUEUE_EDIT_UNAVAILABLE));
            }

            _ => {}
        }
        if let SendQueueOperation::Add {
            source_runtime_id,
            target_runtime_id,
            selection,
            turn,
        } = operation
        {
            return self.submit_to_external_queue(&TurnRequest {
                question_id: None,
                submission_id: submission_id.clone(),
                cohub_source: Default::default(),
                source_runtime_id: source_runtime_id.clone(),
                conversation_id: conversation_id.to_owned(),
                runtime_id: target_runtime_id.clone(),
                selection: selection.clone(),
                turn: turn.clone(),
            });
        }
        Ok(None)
    }

    pub(crate) fn send_queue_submission(
        &mut self,
        conversation_id: &str,
        operation: SendQueueOperation,
        submission_id: Option<String>,
        files: Option<&StagedAttachments>,
    ) -> Result<SnapshotResult, RuntimeError> {
        if let Some(result) = self.handle_external_queue_operation(
            conversation_id,
            &operation,
            submission_id.clone(),
        )? {
            return Ok(result);
        }
        match &operation {
            SendQueueOperation::Move { id, .. }
            | SendQueueOperation::Replace { id, .. }
            | SendQueueOperation::Edit { id, .. }
            | SendQueueOperation::Withdraw { id, .. }
                if id.starts_with("cohub-queued:") =>
            {
                return Err(RuntimeError::invalid(COHUB_QUEUE_EDIT_UNAVAILABLE));
            }
            SendQueueOperation::Remove { id, .. } if id.starts_with("cohub-queued:") => {
                return self.edit_cohub_queue(id, false);
            }
            SendQueueOperation::Steer { id, .. } if id.starts_with("cohub-queued:") => {
                return self.edit_cohub_queue(id, true);
            }
            _ => {}
        }
        if matches!(
            operation,
            SendQueueOperation::Add { .. }
                | SendQueueOperation::Resume
                | SendQueueOperation::RetryUnknown { .. }
        ) {
            self.require_queue_access()?;
        }
        let interrupted_idle = if self.turn_running() {
            None
        } else {
            self.session.send_queue.interrupted.clone()
        };
        let added_id = matches!(&operation, SendQueueOperation::Add { .. }).then(queued_id);
        if let SendQueueOperation::Add {
            target_runtime_id,
            selection,
            turn,
            ..
        } = &operation
        {
            if turn.text.trim().is_empty() && turn.attachments.is_empty() {
                return Err(RuntimeError::invalid("请输入消息正文"));
            }
            let options = self.resolve_turn_request(
                target_runtime_id,
                conversation_id,
                selection.as_ref(),
                turn,
            )?;
            if self.can_queue_cohub(&self.session, options.runtime()) {
                return self.queue_cohub_followup(options, turn, submission_id.as_deref(), files);
            }
            if files.is_none() && !turn.attachments.is_empty() {
                self.prepare_turn_message(options.runtime(), "", &turn.attachments)?;
            }
        }
        self.validate_local_queue_operation(&operation)?;
        let queue = &mut self.session.send_queue;
        let home = &self.options.home_directory;
        match &operation {
            SendQueueOperation::Remove { id, .. }
            | SendQueueOperation::DiscardUnknown { id, .. } => {
                queue.persist_edit(home, id, |turns, index| {
                    turns.remove(index);
                    Ok(())
                })?;
            }
            SendQueueOperation::Move { id, index, .. } => {
                queue.persist_edit(home, id, |turns, saved_index| {
                    let turn = turns.remove(saved_index).expect("saved turn");
                    let position = queue
                        .turns
                        .iter()
                        .filter(|item| item.id != *id)
                        .take(*index as usize)
                        .filter(|item| turns.iter().any(|saved| saved.id == item.id))
                        .count();
                    turns.insert(position, turn);
                    Ok(())
                })?;
            }
            SendQueueOperation::RetryUnknown { id, .. } => {
                queue.persist_edit(home, id, |turns, index| {
                    let mut turn = turns.remove(index).expect("saved unknown turn");
                    turn.delivery = QueueDelivery::Ready;
                    turns.push_front(turn);
                    Ok(())
                })?;
            }
            _ => {}
        }
        let affects_preparation = queue
            .preparation
            .as_ref()
            .is_some_and(|gate| match &operation {
                SendQueueOperation::Remove { id, .. }
                | SendQueueOperation::DiscardUnknown { id, .. } => id == &gate.queued_message_id,
                SendQueueOperation::Move { id, index, .. } => {
                    id == &gate.queued_message_id || *index == 0
                }
                _ => false,
            });
        if affects_preparation {
            if let Some(gate) = &mut queue.preparation {
                gate.state = PreparationState::Cancelled;
            }
            if queue.paused == Some(QueuePause::DeliveryUnknown) {
                queue.paused = None;
            }
            queue.paused.get_or_insert(QueuePause::TurnStopped);
        }
        match operation {
            SendQueueOperation::Add {
                source_runtime_id,
                target_runtime_id,
                selection,
                turn,
            } => {
                if queue.turns.is_empty() && queue.paused.is_none() {
                    queue.paused = interrupted_idle;
                }
                queue.turns.push_back(QueuedTurn::new(
                    added_id.clone().expect("Add request identity"),
                    TurnRequest {
                        question_id: None,
                        submission_id,
                        cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
                        source_runtime_id,
                        conversation_id: conversation_id.to_owned(),
                        runtime_id: target_runtime_id,
                        selection,
                        turn,
                    },
                ));
            }
            SendQueueOperation::Edit { id, text } => {
                let index = queue.editable_position(&id)?;
                let mut turn = queue.turns[index].clone();
                if text.trim().is_empty() && turn.request.turn.attachments.is_empty() {
                    return Err(RuntimeError::invalid("请输入消息正文"));
                }
                turn.edit()?.turn.text = text;
                queue.persist_edit(home, &id, |turns, index| {
                    turns[index] = turn.clone();
                    Ok(())
                })?;
                if turn.mcp {
                    self.cancel_mcp_queued(&id)?;
                    turn.mcp = false;
                }
                self.session.send_queue.turns[index] = turn;
            }
            SendQueueOperation::Replace {
                id,
                expected_revision,
                target_runtime_id,
                selection,
                retained_attachments,
                turn,
            } => {
                return self.replace_queued_turn(
                    &id,
                    expected_revision,
                    target_runtime_id,
                    selection,
                    retained_attachments,
                    turn,
                );
            }
            SendQueueOperation::Remove { id, .. }
            | SendQueueOperation::DiscardUnknown { id, .. } => {
                let index = queue.position(&id)?;
                if queue.turns[index].mcp {
                    self.cancel_mcp_queued(&id)?;
                }
                let queue = &mut self.session.send_queue;
                if queue.turns[index].delivery.blocking_class()
                    == Some(FailureClass::OutcomeUnknown)
                    && queue.paused == Some(QueuePause::DeliveryUnknown)
                {
                    queue.paused = None;
                }
                queue.turns.remove(index);
                if queue
                    .preparation
                    .as_ref()
                    .is_some_and(|gate| gate.queued_message_id == id)
                {
                    queue.preparation = None;
                }
                if queue.turns.is_empty() {
                    queue.paused = None;
                }
            }
            SendQueueOperation::Move { id, index, .. } => {
                let from = queue.position(&id)?;
                let turn = queue.turns.remove(from).expect("queued turn");
                let to = (index as usize).min(queue.turns.len());
                queue.turns.insert(to, turn);
            }
            SendQueueOperation::Resume => {
                if let Some(class) = queue.delivery_block() {
                    return Err(RuntimeError::classified_invalid(
                        "请等待当前发送确认，或先处理结果未知的消息".into(),
                        class,
                    ));
                }
                if queue
                    .preparation
                    .as_ref()
                    .is_some_and(|gate| gate.state != PreparationState::Ready)
                {
                    return Err(RuntimeError::invalid(
                        "接续压缩尚未完成；失败或取消后请明确重新准备摘要",
                    ));
                }
                queue.paused = None;
            }
            SendQueueOperation::RetryUnknown { .. } => {
                queue
                    .turns
                    .front_mut()
                    .expect("checked unknown head")
                    .delivery = QueueDelivery::Ready;
                if queue.paused == Some(QueuePause::DeliveryUnknown) {
                    queue.paused = None;
                }
            }
            SendQueueOperation::Withdraw { .. } => {
                return Err(RuntimeError::invalid("撤回排队消息需要共享输入存储"));
            }
            SendQueueOperation::Steer { id, .. } => {
                self.steer_queued_turn(&id, files)?;
                if self.session.send_queue.turns.is_empty() {
                    self.session.send_queue.paused = None;
                }
            }
        }
        self.send_next_queued();
        if let Some(queue_id) = added_id {
            let queued = self
                .session
                .send_queue
                .turns
                .iter()
                .any(|turn| turn.id == queue_id);
            let receipt = if queued {
                crate::SubmissionReceipt::Queued { queue_id }
            } else {
                crate::SubmissionReceipt::Sending
            };
            self.accepted_submission_result(receipt)
        } else {
            self.snapshot_result()
                .map_err(|error| RuntimeError::after_delivery(error))
        }
    }
}
