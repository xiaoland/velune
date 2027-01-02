use super::*;

/// Freeze the native reads together. Only admission needs an identity list
/// for the later installation check.
pub(super) struct SourceReads(Vec<browsing::HistoryRead>);

impl SourceReads {
    pub(super) fn identities(&self) -> Vec<runtime_source::RuntimeSourceKey> {
        self.0.iter().map(|read| read.source().clone()).collect()
    }

    pub(super) fn include_fork(&mut self, target: browsing::HistoryRead) {
        self.0.push(target);
    }

    pub(super) fn load(self) -> Result<Vec<browsing::LoadedHistory>, RuntimeError> {
        self.0
            .into_iter()
            .map(browsing::HistoryRead::load)
            .collect()
    }
}

impl CoreRuntime {
    pub(super) fn capture_pi_edit_sources(
        &self,
        current: &ConversationSnapshot,
    ) -> Result<SourceReads, RuntimeError> {
        let Some(link) = self.link_of(&current.conversation.id) else {
            return Ok(SourceReads(vec![self.prepare_history_read(
                &current.context_runtime_id,
                &current.conversation.id,
            )?]));
        };
        link.segments
            .iter()
            .map(|segment| {
                self.prepare_history_read(
                    &segment.runtime_instance_id,
                    &segment.native_conversation_id,
                )
            })
            .collect::<Result<Vec<_>, _>>()
            .map(SourceReads)
    }

    pub(super) fn finish_pi_sources(
        &self,
        loaded: Vec<browsing::LoadedHistory>,
    ) -> Result<Vec<browsing::HistorySnapshot>, RuntimeError> {
        loaded
            .into_iter()
            .map(|loaded| self.finish_history_read(loaded))
            .collect()
    }

    pub(super) fn accept_pi_sources(
        &mut self,
        edit: &mut PiEdit,
        loaded: Vec<browsing::LoadedHistory>,
        input: Option<pi::TurnInput>,
    ) -> Result<EditProgress, RuntimeError> {
        let current = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        self.check_edit_baseline(&current, &edit.revision)?;
        let sources = self.finish_pi_sources(loaded)?;
        self.check_pi_edit_sources(&current, edit.link.as_ref(), &sources)?;
        let source = sources
            .into_iter()
            .last()
            .ok_or_else(|| RuntimeError::invalid("会话缺少来源"))?;
        if !edit.point.revalidate(&source) {
            return Err(RuntimeError::invalid("会话中没有这条用户消息"));
        }
        edit.capture_source_version(&source.messages)?;
        let boundary = source
            .messages
            .iter()
            .position(|message| message.id == edit.message_id)
            .expect("validated Pi boundary");

        let prefix = &source.messages[..boundary];
        edit.prefix = Some(RetainedPrefix {
            count: boundary,
            content_digest: crate::local::continuation::prefix_digest(prefix)?,
            native_digest: digest(prefix)?,
        });
        if input.is_some() {
            edit.input = input;
        }
        edit.source_to_prepare = Some(source);
        edit.phase = Phase::PrepareSource;
        Ok(EditProgress::Ready)
    }

    pub(super) fn prepare_pi_source(
        &mut self,
        edit: &mut PiEdit,
    ) -> Result<EditProgress, RuntimeError> {
        if self.session.work_pending() && !self.turn_running() {
            return Ok(EditProgress::Waiting);
        }
        let source = edit
            .source_to_prepare
            .take()
            .expect("captured native source");
        if self.turn_running() {
            self.session
                .pi()?
                .cancel()
                .map_err(|error| RuntimeError::context("停止编辑来源", error))?;
            self.session.cancel_requested = false;
            edit.phase = Phase::Stop;
            return Ok(EditProgress::Waiting);
        }
        self.ensure_work_ended()?;
        let reusable = matches!(self.session.active_state, ActiveState::Pi(_))
            && !self.session.configuration_changed
            && self
                .session
                .execution()
                .is_some_and(|configuration| configuration.runtime == edit.runtime)
            && self.session.model_selection.as_ref() == Some(&edit.selection);
        if reusable {
            let key = self.session.model_record_key.clone();
            edit.phase = Phase::Source(
                self.session
                    .pi()?
                    .begin_edit_history(&edit.runtime.id, key)
                    .map_err(|error| RuntimeError::context("同步编辑来源", error))?,
            );
        } else {
            if self.session.active_state.live().is_some() {
                self.start_native_cleanup_worker()?;
                edit.phase = Phase::Retire;
                return Ok(EditProgress::Waiting);
            }
            let launch = self.capture_pi_edit_launch(edit, source)?;
            edit.phase = Phase::Io(self.pi_edit_io(edit.application, launch)?);
        }
        Ok(EditProgress::Waiting)
    }

    pub(super) fn reload_pi_sources(
        &mut self,
        edit: &mut PiEdit,
    ) -> Result<EditProgress, RuntimeError> {
        if matches!(self.session.active_state, ActiveState::Pending(_))
            || self.turn_running()
            || self.session.work_pending()
        {
            return Ok(EditProgress::Waiting);
        }
        let current = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        self.check_edit_baseline(&current, &edit.revision)?;
        let reads = self.capture_pi_edit_sources(&current)?;
        edit.phase = Phase::Io(self.pi_edit_io(edit.application, move |_| {
            Ok(PiEditIoValue::Sources(reads.load()?, None))
        })?);
        Ok(EditProgress::Waiting)
    }

    pub(super) fn confirm_pi_source(
        &mut self,
        edit: &mut PiEdit,
        ticket: pi::PiTicket,
    ) -> Result<EditProgress, RuntimeError> {
        let Some(result) = self
            .session
            .pi()?
            .take_confirmation(ticket)
            .map_err(|error| RuntimeError::context("编辑来源票据", error))?
        else {
            return Ok(EditProgress::Waiting);
        };
        result.map_err(|error| RuntimeError::context("同步编辑来源", error))?;
        if self.session.projected().is_none_or(|snapshot| {
            !edit.source_matches(&snapshot.messages, &snapshot.message_identity_confirmations)
        }) {
            return Err(edit_history_changed("prepared_source"));
        }
        edit.phase = Phase::SourceVerified;
        Ok(EditProgress::Ready)
    }

    pub(super) fn verify_pi_sources(
        &mut self,
        edit: &mut PiEdit,
    ) -> Result<EditProgress, RuntimeError> {
        if self.session.work_pending() {
            return Ok(EditProgress::Waiting);
        }
        let current = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        let reads = self.capture_pi_edit_sources(&current)?;
        let runtime_id = edit.runtime.id.clone();
        let reference = edit.native_id.clone();
        let (config, preparation) = self.pi_history_preparation(&edit.runtime)?;
        edit.phase = Phase::Io(self.pi_edit_io(edit.application, move |_| {
            use sha2::{Digest, Sha256};
            preparation.prepare()?;
            let source =
                pi_location::PiLocation::resolve_reference(&config, &runtime_id, &reference)?;
            let execution = &config.execution;
            let before = execution
                .read_file(source.path())
                .map_err(|error| RuntimeError::context("捕获编辑来源摘要", error))?;
            let loaded = reads.load()?;
            if execution
                .read_file(source.path())
                .map_err(|error| RuntimeError::context("核对编辑来源摘要", error))?
                != before
            {
                return Err(RuntimeError::invalid("编辑来源读取期间已改变"));
            }
            Ok(PiEditIoValue::VerifiedSources(
                loaded,
                format!("{:x}", Sha256::digest(before)),
            ))
        })?);
        Ok(EditProgress::Waiting)
    }

    pub(super) fn authorize_pi_edit(
        &mut self,
        edit: &mut PiEdit,
        loaded: Vec<browsing::LoadedHistory>,
        source_digest: String,
    ) -> Result<EditProgress, RuntimeError> {
        let sources = self.finish_pi_sources(loaded)?;
        let current = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        self.check_pi_edit_sources(&current, edit.link.as_ref(), &sources)?;
        if sources.last().is_none_or(|source| {
            !edit.source_matches(&source.messages, &source.message_identity_confirmations)
        }) {
            return Err(edit_history_changed("source_read"));
        }
        let source = sources.last().expect("verified source tail");
        if !edit.point.revalidate(source) {
            return Err(edit_history_changed("source_read"));
        }
        if edit.point.operation().is_deletion() {
            // The execution owns the input gate while the deletion is pending.
            // Fresh native entry uniqueness is checked independently of that gate.
            if !edit.point.exact_pi_entry(source) {
                return Err(edit_history_changed("deletion_source"));
            }
        }
        edit.authorized_source_digest = Some(source_digest);
        self.require_input_access()?;
        if edit.point.operation().is_deletion() {
            edit.phase = Phase::DeleteRetire;
            return Ok(EditProgress::Ready);
        }
        edit.phase = Phase::Branch(
            edit.point
                .begin_pi_rewind(self.session.pi()?)
                .map_err(|error| RuntimeError::context("消息编辑", error))?,
        );
        Ok(EditProgress::Waiting)
    }

    pub(super) fn check_pi_edit_sources(
        &self,
        current: &ConversationSnapshot,
        link: Option<&crate::config::ConversationLink>,
        sources: &[browsing::HistorySnapshot],
    ) -> Result<(), RuntimeError> {
        let mut displayed = Vec::new();
        for (index, source) in sources.iter().enumerate() {
            if let Some(link) = link {
                let segment = &link.segments[index];
                let verified =
                    crate::local::continuation::verify_segment(segment, &source.messages)
                        .map_err(crate::local::continuation::SegmentGap::into_error)?;
                crate::local::continuation::append_displayed_segment(
                    link,
                    index,
                    &mut displayed,
                    verified.display(index),
                    || self.boundary_message(segment, index),
                );
            } else {
                displayed.extend(source.messages.iter().cloned());
            }
        }
        if !self.same_visible_edit_history(current, &displayed) {
            return Err(edit_history_changed("source_read"));
        }
        Ok(())
    }
}
