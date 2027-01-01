use super::*;

impl CoreRuntime {
    pub(super) fn read_pi_fork(
        &mut self,
        edit: &mut PiEdit,
        target: PathBuf,
    ) -> Result<EditProgress, RuntimeError> {
        edit.recovery_target = Some(target.clone());
        let current = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        self.check_edit_baseline(&current, &edit.revision)?;
        let mut reads = self.capture_pi_edit_sources(&current)?;
        reads.include_fork(
            self.prepare_history_read(
                &edit.runtime.id,
                &format!("{}:{}", edit.runtime.id, target.display()),
            )?
            .with_native_id(target.to_string_lossy().into_owned()),
        );
        edit.phase = Phase::Io(self.pi_edit_io(edit.application, move |_| {
            Ok(PiEditIoValue::ForkSources(reads.load()?))
        })?);
        Ok(EditProgress::Waiting)
    }

    pub(super) fn validate_pi_fork(
        &mut self,
        edit: &mut PiEdit,
        loaded: Vec<browsing::LoadedHistory>,
    ) -> Result<EditProgress, RuntimeError> {
        let mut sources = self.finish_pi_sources(loaded)?;
        let target = sources
            .pop()
            .ok_or_else(|| RuntimeError::invalid("原生副本没有历史"))?;
        let current = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        self.check_edit_baseline(&current, &edit.revision)?;
        self.check_pi_edit_sources(&current, edit.link.as_ref(), &sources)?;
        if sources.last().is_none_or(|source| {
            !edit.source_matches(&source.messages, &source.message_identity_confirmations)
        }) || crate::local::continuation::prefix_digest(&target.messages)
            .ok()
            .as_ref()
            != edit.prefix.as_ref().map(|prefix| &prefix.content_digest)
        {
            return Err(RuntimeError::invalid("原生副本或编辑来源未匹配保留前缀"));
        }
        let projection = self.pi_edit_fallback_projection(edit, &current, &sources, &target)?;
        let source = sources.pop().expect("verified edit source");
        edit.fallback_install = Some(Box::new(VerifiedFork {
            target,
            projection,
            source,
        }));
        edit.phase = Phase::FallbackRetire;
        Ok(EditProgress::Ready)
    }

    pub(super) fn install_pi_fork(
        &mut self,
        edit: &mut PiEdit,
    ) -> Result<EditProgress, RuntimeError> {
        if matches!(self.session.active_state, ActiveState::Pending(_)) {
            return Ok(EditProgress::Waiting);
        }
        if self.session.active_state.live().is_some() {
            let _ = self.start_native_cleanup_worker();
            return Ok(EditProgress::Waiting);
        }
        let current = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        self.check_edit_baseline(&current, &edit.revision)?;
        if !edit.fallback_closed {
            edit.fallback_closed = true;
            let mut reads = self.capture_pi_edit_sources(&current)?;
            let target = edit
                .recovery_target
                .as_ref()
                .expect("verified fork identity");
            reads.include_fork(self.prepare_history_read(
                &edit.runtime.id,
                &format!("{}:{}", edit.runtime.id, target.display()),
            )?);
            edit.phase = Phase::Io(self.pi_edit_io(edit.application, move |_| {
                Ok(PiEditIoValue::ForkSources(reads.load()?))
            })?);
            return Ok(EditProgress::Waiting);
        }

        let VerifiedFork {
            target,
            projection,
            source,
        } = *edit
            .fallback_install
            .take()
            .expect("verified fork retained");
        let receipt = self.commit_continuation(
            &projection.link,
            &source,
            continuation_commit::ContinuationPurpose::Edit,
        )?;
        if matches!(
            receipt.association,
            velune_application_api::ContinuationAssociation::Pending { .. }
        ) {
            return Ok(EditProgress::ContinuationPending(receipt));
        }
        self.continuation_replies.insert(edit.application, receipt);
        edit.link = Some(projection.link.clone());
        edit.native_id = target.conversation.id.clone();
        edit.fallback_committed = true;
        edit.branched = true;
        self.session.logical_projection = Some(projection);
        let launch = self.capture_pi_edit_launch(edit, target.try_clone()?)?;
        self.session.active_state = ActiveState::History(Box::new(target));
        edit.phase = Phase::Io(self.pi_edit_io(edit.application, launch)?);
        Ok(EditProgress::Waiting)
    }

    pub(super) fn start_pi_edit_fallback(&mut self, edit: &mut PiEdit) -> Result<(), RuntimeError> {
        let current = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        self.check_edit_baseline(&current, &edit.revision)?;
        let (config, preparation) = self.pi_history_preparation(&edit.runtime)?;
        let runtime_id = edit.runtime.id.clone();
        let reference = edit.native_id.clone();
        let entry = edit.entry.clone();
        let expected_digest = edit
            .authorized_source_digest
            .clone()
            .ok_or_else(|| RuntimeError::invalid("编辑缺少已授权来源摘要"))?;
        edit.phase = Phase::Io(self.pi_edit_io(edit.application, move |_| {
            preparation.prepare()?;
            let location =
                pi_location::PiLocation::resolve_reference(&config, &runtime_id, &reference)?;
            let target = velune_agent_runtime::history::fork_pi_session(
                &config,
                location.path(),
                velune_agent_runtime::history::PiForkBoundary::BeforeEditedEntry {
                    entry: &entry,
                    expected_digest: &expected_digest,
                },
            )
            .map_err(crate::local::native_composition::fork_failure)?;
            Ok(PiEditIoValue::Fork(target))
        })?);
        Ok(())
    }

    fn pi_edit_fallback_projection(
        &self,
        edit: &PiEdit,
        current: &ConversationSnapshot,
        sources: &[browsing::HistorySnapshot],
        target: &ConversationSnapshot,
    ) -> Result<crate::local::continuation::LogicalProjection, RuntimeError> {
        use crate::config::{ConversationCutoff, ConversationImport, ConversationLink};
        use crate::local::continuation::{LogicalProjection, prefix_digest};
        let source = sources
            .last()
            .ok_or_else(|| RuntimeError::invalid("编辑来源缺失"))?;
        let count = edit.prefix.as_ref().expect("validated native prefix").count;
        let mut link = edit.link.clone().unwrap_or(ConversationLink {
            id: edit.conversation_id.clone(),
            segments: vec![self.segment_reference(source)?],
        });
        let display_id = if edit.link.is_some() {
            format!("segment-{}:{}", link.segments.len() - 1, edit.message_id)
        } else {
            edit.message_id.clone()
        };
        let boundary = current
            .messages
            .iter()
            .position(|message| message.id == display_id)
            .ok_or_else(|| RuntimeError::invalid("逻辑编辑边界已改变"))?;
        link.segments.last_mut().expect("native source tail").cutoff = Some(ConversationCutoff {
            message_count: count as u64,
            prefix_digest: prefix_digest(&source.messages[..count])?,
        });
        let mut segment = self.segment_reference(target)?;
        segment.imported = Some(ConversationImport {
            summary_work_id: None,
            prefix: ConversationCutoff {
                message_count: target.messages.len() as u64,
                prefix_digest: prefix_digest(&target.messages)?,
            },
        });
        link.segments.push(segment);
        let prefix = current.messages[..boundary].to_vec();
        let mut executions = current.executions.clone();
        executions.retain(&prefix);
        Ok(LogicalProjection {
            gaps: Default::default(),
            origin: self
                .session
                .logical_projection
                .as_ref()
                .map(|projection| projection.origin.clone())
                .unwrap_or_else(|| current.conversation.clone()),
            work_notification_ids: current
                .work_notification_ids
                .iter()
                .filter(|id| prefix.iter().any(|message| &message.id == *id))
                .cloned()
                .collect(),
            retained_reply_ids: current
                .retained_reply_ids
                .iter()
                .filter(|id| prefix.iter().any(|message| &message.id == *id))
                .cloned()
                .collect(),
            prefix,
            executions,
            link,
            retention: sources.iter().try_fold(
                velune_agent_runtime::creation::DataRetention::default(),
                |retention, source| {
                    source
                        .retention
                        .try_clone()
                        .map(|guard| retention.merge(guard))
                        .map_err(|error| RuntimeError::context("history edit prefix credit", error))
                },
            )?,
            sealed_sources: self
                .session
                .logical_projection
                .as_ref()
                .map(|projection| projection.sealed_sources.clone())
                .unwrap_or_default(),
        })
    }
}
