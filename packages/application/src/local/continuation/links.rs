use super::*;

impl CoreRuntime {
    pub(in crate::local) fn store_links(
        &mut self,
        links: Vec<ConversationLink>,
    ) -> Result<(), RuntimeError> {
        let existing: BTreeSet<_> = self
            .conversation_links
            .iter()
            .flat_map(|link| {
                link.segments
                    .iter()
                    .map(|segment| segment.native_conversation_id.as_str())
            })
            .collect();
        for segment in links.iter().flat_map(|link| &link.segments) {
            if !segment.deleted && !existing.contains(segment.native_conversation_id.as_str()) {
                self.retain_link_file_origin(&segment.native_conversation_id)?;
            }
        }
        self.repository.store_conversation_links(&links)?;
        let changed = self.changed_history_sources(&links);
        self.conversation_links = links;
        for id in changed {
            self.advance_history_source(&id);
        }
        self.signal_owner(OwnerEvent::Changes);
        Ok(())
    }

    pub(in crate::local) fn replace_unsubmitted_target(
        &mut self,
        runtime_id: &str,
        selection: Option<&crate::ModelSelection>,
    ) -> Result<(), RuntimeError> {
        self.validate_acp_handoff_target(
            self.resolve_runtime_address(runtime_id)
                .configured_instance()?,
        )?;
        let draft = self
            .session
            .unsubmitted_draft
            .as_ref()
            .ok_or_else(|| RuntimeError::invalid("未提交草稿不可用"))?;
        let public_id = draft.public_id.clone();
        let previous = self
            .owned_native_snapshot()?
            .ok_or_else(|| RuntimeError::invalid("未提交草稿不可用"))?;
        let previous_selection = self.session.model_selection.clone();
        let previous_projection = self.session.logical_projection.take();
        let mut target = previous.clone();
        let native_title = match &target.conversation.title {
            velune_conversation::ConversationTitle::Native(title) => Some(title.clone()),
            _ => None,
        };
        target.conversation.runtime_id = runtime_id.into();
        let prepared = (|| {
            self.prepare_with_selection(target, selection, true)?;
            if let ActiveState::Pi(session) = &mut self.session.active_state
                && let Some(title) = native_title
            {
                session
                    .set_name(&title)
                    .map_err(|error| RuntimeError::context("Pi 草稿名称转交", error))?;
                self.sync_projection()?;
            }
            Ok(())
        })();
        if let Err(error) = prepared {
            let _ = self.shutdown_active();
            self.session.model_record_key = previous.model_record_key.clone();
            self.session.model_selection = previous_selection;
            self.session.set_history(previous);
            self.session.logical_projection = previous_projection;
            return Err(error);
        }
        let native = self
            .native_snapshot()
            .expect("created replacement conversation");
        let link = ConversationLink {
            id: public_id.clone(),
            segments: vec![self.segment_reference(&native)?],
        };
        let mut origin = native.conversation.clone();
        origin.id = public_id;
        self.session.logical_projection = Some(LogicalProjection {
            retained_reply_ids: Vec::new(),
            work_notification_ids: Vec::new(),
            link,
            origin,
            prefix: Vec::new(),
            executions: Default::default(),
            gaps: Default::default(),
            sealed_sources: Default::default(),
            retention: DataRetention::default(),
        });
        let draft = self
            .session
            .unsubmitted_draft
            .as_mut()
            .expect("unsubmitted replacement");
        draft.native_id = native.conversation.id;
        draft.runtime_id = native.conversation.runtime_id;
        Ok(())
    }

    pub(in crate::local) fn commit_unsubmitted_alias(&mut self) -> Result<(), RuntimeError> {
        if self.session.unsubmitted_draft.is_some()
            && let Some(projection) = &self.session.logical_projection
        {
            let mut links = self.conversation_links.clone();
            links.retain(|link| link.id != projection.link.id);
            links.push(projection.link.clone());
            self.store_links(links)?;
        }
        Ok(())
    }

    pub(in crate::local) fn segment_reference(
        &self,
        snapshot: &ConversationSnapshot,
    ) -> Result<ConversationSegmentReference, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&snapshot.conversation.runtime_id)
            .configured_instance()?;
        self.observe_file_origin(&snapshot.conversation.id, || {
            if self
                .session
                .projected()
                .is_some_and(|native| native.conversation.id == snapshot.conversation.id)
                && self
                    .session
                    .execution()
                    .is_some_and(|execution| execution.runtime.id == runtime.id)
            {
                self.active_agent_files()
            } else {
                self.agent_files_for_runtime(runtime)
            }
        });
        Ok(ConversationSegmentReference {
            excluded_message_ids: Vec::new(),
            message_origins: BTreeMap::new(),
            runtime_instance_id: snapshot.conversation.runtime_id.clone(),
            runtime_type_id: runtime.type_id,
            native_conversation_id: snapshot.conversation.id.clone(),
            cwd: snapshot.conversation.cwd.clone(),
            cutoff: None,
            handoff: None,
            imported: None,
            deleted: false,
        })
    }
}
