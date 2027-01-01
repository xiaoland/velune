use super::*;

impl CoreRuntime {
    pub(in crate::local) fn capture_created_draft(&mut self) -> Option<CreationToken> {
        self.session.native_controls.created_draft = None;
        if !self.session.owns_native_control()
            || self.session.logical_projection.is_some()
            || self.session.pending_native_fork.is_some()
            || self.session.configuration_changed
        {
            return None;
        }
        let configuration = self.session.execution()?;
        let selection = self.session.model_selection.as_ref()?;
        if configuration.native_project
            || matches!(selection, Some(crate::ModelSelection::Managed { .. }))
            || !self
                .resolve_runtime_address(&configuration.runtime.id)
                .configured_instance()
                .is_ok_and(|runtime| {
                    self.runtime_execution_enabled(runtime) && runtime == &configuration.runtime
                })
        {
            return None;
        }
        let source = self.session_execution_source(configuration).ok()?;
        if !source.is_current(self) {
            return None;
        }
        let snapshot = self.session.projected()?;
        let draft = self.session.unsubmitted_draft.as_ref()?;
        if !snapshot.messages.is_empty()
            || snapshot.context_runtime_id != configuration.runtime.id
            || snapshot.conversation.runtime_id != configuration.runtime.id
            || draft.native_id != snapshot.conversation.id
            || draft.public_id != draft.native_id
            || draft.runtime_id != configuration.runtime.id
            || draft.original_runtime_id != configuration.runtime.id
        {
            return None;
        }
        let cwd = snapshot.conversation.cwd.as_ref()?;
        let target = self.read_control_target(snapshot, None).ok().flatten()?;
        target.execution.validate_path(Path::new(cwd)).ok()?;
        if !matches!(&self.session.active_state, ActiveState::Native(native)
            if !native.restart_needed() && native.owns_control(&target))
        {
            return None;
        }
        let token = CreationToken::next()?;
        let grant = CreatedDraft {
            token,
            session: self.session.key,
            source,
            configuration: configuration.runtime.clone(),
            selection: selection.clone(),
            native_id: snapshot.conversation.id.clone(),
            cwd: cwd.clone(),
            target,
        };
        self.session.native_controls.created_draft = Some(grant);
        Some(token)
    }

    pub(super) fn created_draft_grant(&self) -> Option<&CreatedDraft> {
        let grant = self.session.native_controls.created_draft.as_ref()?;
        let draft = self.session.unsubmitted_draft.as_ref()?;
        let configuration = self.session.execution()?;
        let snapshot = self.session.projected()?;
        if grant.session != self.session.key
            || draft.creation_token != Some(grant.token)
            || !grant.source.is_current(self)
            || configuration.runtime != grant.configuration
            || self.session.model_selection.as_ref() != Some(&grant.selection)
            || self.session.logical_projection.is_some()
            || self.session.side.is_some()
            || self.session.pending_native_fork.is_some()
            || configuration.native_project
            || configuration.gateway().is_some()
            || self.session.configuration_changed
            || draft.native_id != grant.native_id
            || draft.public_id != grant.native_id
            || draft.runtime_id != grant.configuration.id
            || draft.original_runtime_id != grant.configuration.id
            || snapshot.conversation.id != grant.native_id
            || snapshot.context_runtime_id != grant.configuration.id
            || snapshot.conversation.runtime_id != grant.configuration.id
            || snapshot.conversation.cwd.as_deref() != Some(grant.cwd.as_str())
            || snapshot
                .messages
                .iter()
                .any(|message| message.role == crate::conversation::MessageRole::User)
        {
            return None;
        }
        let target = self.read_control_target(snapshot, None).ok().flatten()?;
        if target != grant.target
            || !matches!(&self.session.active_state, ActiveState::Native(native)
            if !native.restart_needed() && native.owns_control(&target))
        {
            return None;
        }
        Some(grant)
    }

    pub(super) fn settle_created_draft(
        &mut self,
        token: CreationToken,
        source: &runtime_source::RuntimeSourceKey,
    ) {
        let Some(grant) = self.session.native_controls.created_draft.as_ref() else {
            return;
        };
        let matches_original = grant.token == token
            && grant.session == self.session.key
            && &grant.source == source
            && self
                .session
                .unsubmitted_draft
                .as_ref()
                .is_some_and(|draft| {
                    draft.creation_token == Some(token)
                        && draft.native_id == grant.native_id
                        && draft.public_id == grant.native_id
                        && draft.runtime_id == grant.configuration.id
                        && draft.original_runtime_id == grant.configuration.id
                })
            && self.session.projected().is_some_and(|snapshot| {
                snapshot.conversation.id == grant.native_id
                    && snapshot.context_runtime_id == grant.configuration.id
            });
        if matches_original {
            self.session.unsubmitted_draft = None;
            self.session.native_controls.created_draft = None;
        }
    }
}
