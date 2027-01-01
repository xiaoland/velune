use super::*;
use crate::local::execution_workers::OperationOutcome;
use velune_agent_runtime::probe::ProbeCancellation;

pub(crate) struct NativeEditRead(browsing::HistoryRead);
pub(crate) struct LoadedNativeEdit(pub(super) browsing::LoadedHistory);

impl NativeEditRead {
    pub(crate) fn load(self) -> Result<LoadedNativeEdit, RuntimeError> {
        self.0.load().map(LoadedNativeEdit)
    }
}

pub(crate) enum EditRead {
    Native(NativeEditRead),
    Sources(super::sources::EditSourceRead),
}

pub(crate) enum LoadedEditRead {
    Native(LoadedNativeEdit),
    Sources(super::sources::LoadedEditSources),
}

impl EditRead {
    pub(crate) fn load(self) -> Result<LoadedEditRead, RuntimeError> {
        match self {
            Self::Native(read) => read.load().map(LoadedEditRead::Native),
            Self::Sources(read) => read.load().map(LoadedEditRead::Sources),
        }
    }
}

pub(in crate::local) enum EditCompletion {
    Stopped(InPlaceEdit, Option<LoadedEditRead>),
    Rewind(NativeEditSend),
    Rebuild(super::in_place::RebuiltEdit),
    Fork(
        super::fork::LoadedForkCopy,
        ConversationSnapshot,
        EditRevision,
        TurnOptions,
        crate::ComposedTurn,
        Option<super::attachments::StagedAttachments>,
    ),
    Translate(super::translation::LoadedTranslation, EditRevision),
}

pub(in crate::local) struct NativeEditSend {
    source: runtime_source::RuntimeSourceKey,
    conversation_id: String,
    native_id: String,
    prompt: EditPrompt,
    cancellation: Option<ProbeCancellation>,
}

impl CoreRuntime {
    pub(crate) fn prepare_edit_read(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
        placement: EditPlacement,
        target_runtime: Option<&str>,
        expected_revision: Option<&str>,
    ) -> Result<Option<EditRead>, RuntimeError> {
        let source = self.conversation_source_address(runtime_id, conversation_id)?;
        let runtime_id = source.source_runtime_id.as_str();
        match self.prepare_native_edit_read(
            runtime_id,
            conversation_id,
            message_id,
            placement,
            target_runtime,
            expected_revision,
        )? {
            Some(read) => Ok(Some(EditRead::Native(read))),
            None => self
                .prepare_linked_edit_read(
                    runtime_id,
                    conversation_id,
                    message_id,
                    placement,
                    expected_revision,
                )
                .map(|read| read.map(EditRead::Sources)),
        }
    }

    pub(crate) fn set_edit_read(&mut self, loaded: Option<LoadedEditRead>) {
        self.edit_read = loaded;
    }

    fn prepare_native_edit_read(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
        placement: EditPlacement,
        target_runtime: Option<&str>,
        expected_revision: Option<&str>,
    ) -> Result<Option<NativeEditRead>, RuntimeError> {
        if self.link_of(conversation_id).is_some()
            || target_runtime.is_some_and(|target| target != runtime_id)
            || match self
                .resolve_runtime_address(runtime_id)
                .configured_instance()?
                .type_id
            {
                RuntimeKind::Codex166 | RuntimeKind::ClaudeCode => false,
                RuntimeKind::Pi => placement == EditPlacement::InPlace,
                _ => true,
            }
        {
            return Ok(None);
        }
        let current = self
            .current_snapshot()
            .filter(|snapshot| {
                snapshot.conversation.id == conversation_id
                    && snapshot.conversation.runtime_id == runtime_id
            })
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        let message_id = confirmed_message_id(message_id, &current.message_identity_confirmations);
        self.check_handoff_input(&current)?;
        self.check_scoped_edit_revision(
            &current,
            expected_revision,
            Some(message_id),
            placement == EditPlacement::Fork,
        )?;
        let Some(message) = current
            .messages
            .iter()
            .find(|message| message.id == message_id && message.role == MessageRole::User)
        else {
            return Err(RuntimeError::invalid("会话中没有这条用户消息"));
        };
        if message.branch_point.is_none() && pi_entry(&message.id).is_none() {
            return Ok(None);
        }
        Ok(Some(NativeEditRead(
            self.prepare_history_read(runtime_id, conversation_id)?,
        )))
    }

    fn prepare_linked_edit_read(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
        placement: EditPlacement,
        expected_revision: Option<&str>,
    ) -> Result<Option<super::sources::EditSourceRead>, RuntimeError> {
        let current = self
            .current_snapshot()
            .filter(|view| {
                view.conversation.id == conversation_id
                    && view.conversation.runtime_id == runtime_id
            })
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        if self.has_cohub_history(&current)
            || (placement == EditPlacement::InPlace
                && self
                    .resolve_runtime_address(&current.context_runtime_id)
                    .configured_instance()?
                    .type_id
                    == RuntimeKind::Pi)
        {
            return Ok(None);
        }
        self.check_handoff_input(&current)?;
        self.check_scoped_edit_revision(
            &current,
            expected_revision,
            Some(message_id),
            placement == EditPlacement::Fork,
        )?;
        self.prepare_edit_sources(&current).map(Some)
    }

    pub(super) fn verify_native_edit_read(
        &mut self,
        current: &ConversationSnapshot,
        loaded: browsing::LoadedHistory,
        fork_target: Option<&str>,
    ) -> Result<browsing::LoadedHistory, RuntimeError> {
        if !loaded.source().is_current(self)
            || loaded.snapshot.conversation.id != current.conversation.id
            || self.link_of(&current.conversation.id).is_some()
        {
            return Err(edit_history_changed("source_read"));
        }
        let matches = match fork_target {
            Some(target) => {
                self.same_visible_fork_history(current, &loaded.snapshot.messages, target)
            }
            None => self.same_visible_edit_history(current, &loaded.snapshot.messages),
        };
        if !matches {
            let history = self.finish_history_read(loaded)?;
            if let Err(error) = self.refresh_claude_edit_baseline(current, None, vec![history]) {
                tracing::warn!(target: "velune_application", event = "conversation_edit_baseline_refresh_failed", detail = %error);
            }
            return Err(edit_history_changed("source_read"));
        }
        Ok(loaded)
    }

    pub(super) fn start_checked_native_rewind(
        &mut self,
        baseline: browsing::HistorySnapshot,
        expected: Message,
        edit: InPlaceEdit,
        fallback: Result<super::in_place::RebuildRead, RuntimeError>,
    ) -> Result<(), RuntimeError> {
        let read = self.prepare_history_read(&edit.prompt.runtime_id, &baseline.conversation.id)?;
        let source = read.source().clone();
        self.start_live_operation_with_outcome(LiveOperation::NativeEdit, move |state| {
            let result = (|| -> Result<EditCompletion, RuntimeError> {
                let ActiveState::Native(native) = state else {
                    return Err(RuntimeError::invalid("原编辑连接已关闭"));
                };
                let current = native
                    .snapshot()
                    .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
                let loaded = read.load()?;
                if current.conversation.id != baseline.conversation.id
                    || !same_edit_history(&baseline, &loaded.snapshot.messages)
                {
                    return Err(edit_history_changed("prepared_source"));
                }
                Self::verify_submission_cancellation(edit.cancellation.as_ref())?;
                native
                    .install_mutation_history(loaded.snapshot.into_retained())
                    .map_err(|error| RuntimeError::context("原生编辑版本", error))?;
                match native.branch(&expected.id, EditPlacement::InPlace) {
                    Ok(()) => Ok(EditCompletion::Rewind(NativeEditSend {
                        source,
                        conversation_id: edit.current.conversation.id,
                        native_id: baseline.conversation.id.clone(),
                        prompt: edit.prompt,
                        cancellation: edit.cancellation,
                    })),
                    Err(error) => {
                        let _ = native.shutdown();
                        if matches!(error.code(), "timeout" | "transport") {
                            return Err(RuntimeError::context("消息编辑", error));
                        }
                        fallback?(edit).map(EditCompletion::Rebuild)
                    }
                }
            })();
            OperationOutcome::edited(result)
        })
    }

    pub(super) fn start_checked_edit(
        &mut self,
        operation: LiveOperation,
        read: impl FnOnce() -> Result<EditCompletion, RuntimeError> + Send + 'static,
    ) -> Result<(), RuntimeError> {
        self.start_live_operation_with_outcome(operation, move |_| OperationOutcome::edited(read()))
    }

    pub(in crate::local) fn finish_checked_edit(
        &mut self,
        ticket: super::execution_workers::ExecutionTicket,
        edit: EditCompletion,
    ) -> Result<Option<super::execution_workers::ExecutionSuccess>, RuntimeError> {
        use super::execution_workers::{ExecutionCommandKind, ExecutionSuccess};
        let (result, waiting) = self.continue_history_submission(
            ticket,
            ExecutionCommandKind::Edit,
            |core| match edit {
                EditCompletion::Stopped(edit, read) => core
                    .apply_in_place_edit(edit, read)
                    .map(|result| (result, false)),
                EditCompletion::Rewind(edit) => core
                    .send_after_native_rewind(edit)
                    .map(|result| (result, false)),
                EditCompletion::Rebuild(edit) => {
                    core.finish_rebuilt_edit(edit).map(|result| (result, false))
                }
                EditCompletion::Fork(copy, source, revision, options, turn, staged) => {
                    let current = core
                        .current_snapshot()
                        .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
                    core.check_edit_baseline(&current, &revision)?;
                    core.install_fork_copy(copy)?;
                    core.send_edited_fork(&source, options, turn, staged)
                        .map(|result| (result, true))
                }
                EditCompletion::Translate(translation, revision) => {
                    let current = core
                        .current_snapshot()
                        .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
                    core.check_edit_baseline(&current, &revision)?;
                    core.finish_translation(translation)
                        .map(|result| (result, true))
                }
            },
        );
        let (result, forked) = result?;
        if result.continuation.is_some() && !waiting {
            return Ok(Some(ExecutionSuccess::Continuation(Box::new(result))));
        }
        if forked {
            let conversation_id = self
                .session
                .conversation_id()
                .ok_or_else(|| RuntimeError::after_delivery("已发送替换内容，分叉身份暂不可读"))?
                .to_owned();
            let runtime_id = self
                .session
                .projected()
                .map(|snapshot| snapshot.conversation.runtime_id.clone())
                .ok_or_else(|| {
                    RuntimeError::after_delivery("已发送替换内容，分叉运行时暂不可读")
                })?;
            if waiting {
                self.edited_fork_replies
                    .insert(ticket, (runtime_id, conversation_id));
                Ok(None)
            } else {
                Ok(Some(ExecutionSuccess::EditedFork {
                    runtime_id,
                    conversation_id,
                    submitted: result.submitted_message_id,
                }))
            }
        } else {
            Ok((!waiting).then_some(ExecutionSuccess::Submitted(result.submitted_message_id)))
        }
    }

    fn send_after_native_rewind(
        &mut self,
        edit: NativeEditSend,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        if !edit.source.is_current(self)
            || self.session.conversation_id() != Some(&edit.conversation_id)
            || self
                .session
                .projected()
                .is_none_or(|view| view.conversation.id != edit.native_id)
        {
            return Err(RuntimeError::operation_indeterminate(
                "编辑已执行原生回退，来源已改变，未发送替换内容",
            ));
        }
        self.session.history_window = None;
        self.adopt_native_mutation_transcript();
        self.delivery
            .discard_history_pages(&edit.prompt.runtime_id, &edit.conversation_id);
        self.sync_projection()?;
        Self::verify_submission_cancellation(edit.cancellation.as_ref()).map_err(|_| {
            RuntimeError::operation_indeterminate("编辑已执行原生回退，取消后未发送替换内容")
        })?;
        self.bind_native_edit_input();
        self.send_edit_prompt(edit.prompt)
    }
}
