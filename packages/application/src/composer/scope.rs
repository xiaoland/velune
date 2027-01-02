use super::{drafts::nonempty, submission::DeliveryRecord, *};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DraftOrigin {
    // None is a recovery item in the new-conversation list, not part of a new session.
    context: Option<ComposerContextKey>,
    #[serde(default)]
    pub(super) outcome_unknown: bool,
}

impl Stored {
    pub(super) fn bind_input(
        &mut self,
        context: ComposerContextKey,
        input_id: String,
        expected_revision: Option<u64>,
        revision: u64,
    ) -> Result<(), Error> {
        validate_context(&context)?;
        if !self.state.inputs.iter().any(|input| input.id == input_id) {
            return Err(Error::invalid("composer input does not exist"));
        }
        self.check_draft_binding(&input_id, &context, false)?;
        match self
            .state
            .bindings
            .iter_mut()
            .find(|binding| binding.context == context)
        {
            // A late request for the association already in place has nothing to overwrite.
            Some(binding) if binding.input_id == input_id => {}
            Some(binding) if expected_revision == Some(binding.revision) => {
                binding.input_id = input_id;
                binding.revision = revision;
            }
            None if expected_revision.is_none() => self.state.bindings.push(ComposerInputBinding {
                context,
                input_id,
                revision,
            }),
            _ => {
                return Err(Failure::new(
                    FailureClass::Stale,
                    "输入关联已在另一端更新，当前输入已保留",
                )
                .into());
            }
        }
        Ok(())
    }

    /// Clients save an input and bind it in separate steps, so a prompt send can
    /// arrive before its binding. A binding already in place is never replaced.
    pub(super) fn bind_if_unclaimed(
        &mut self,
        context: &ComposerContextKey,
        input_id: &str,
        revision: u64,
    ) -> Result<(), Error> {
        if self.state.bindings.iter().any(|b| &b.context == context) {
            return Ok(());
        }
        self.bind_input(context.clone(), input_id.into(), None, revision)
    }

    pub(super) fn input_binding(&self, id: &str) -> Option<&ComposerInputBinding> {
        self.state
            .bindings
            .iter()
            .filter(|binding| binding.input_id == id)
            .max_by_key(|binding| binding.revision)
    }

    pub(super) fn retain_draft(
        &mut self,
        id: String,
        content: ComposerInputContent,
        context: Option<ComposerContextKey>,
        outcome_unknown: bool,
    ) {
        if !nonempty(&content) || self.input_binding(&id).is_some() {
            return;
        }
        match self.state.inputs.iter().find(|input| input.id == id) {
            Some(input) if input.content != content => return,
            Some(_) => (),
            None => self.state.inputs.push(ComposerInput {
                id: id.clone(),
                revision: 1,
                content,
            }),
        }
        self.drafts.origins.entry(id).or_insert(DraftOrigin {
            context,
            outcome_unknown,
        });
    }

    pub(super) fn submission_draft_context(
        &self,
        record: &DeliveryRecord,
    ) -> Option<ComposerContextKey> {
        match (record.context(), record.conversation_id()) {
            (Some(ComposerContextKey::Conversation { .. }), _) => record.context().cloned(),
            (_, Some(conversation_id)) => Some(ComposerContextKey::Conversation {
                owner_id: self.state.owner_id.clone(),
                conversation_id: conversation_id.into(),
            }),
            _ => record.context().cloned(),
        }
    }

    pub(super) fn recorded_draft_context(
        &self,
        id: &str,
        submission: Option<&DeliveryRecord>,
    ) -> Option<ComposerContextKey> {
        match self.drafts.origins.get(id) {
            Some(origin) => origin.context.clone(),
            None => submission.and_then(|record| self.submission_draft_context(record)),
        }
    }

    pub(super) fn has_input_content(
        &self,
        context: &ComposerContextKey,
        content: &ComposerInputContent,
    ) -> bool {
        self.state
            .inputs
            .iter()
            .filter(|input| &input.content == content)
            .any(|input| {
                if self.input_binding(&input.id).is_some() {
                    return self.state.bindings.iter().any(|binding| {
                        binding.input_id == input.id && &binding.context == context
                    });
                }
                let submission = self
                    .drafts
                    .submissions
                    .values()
                    .find(|record| record.holds(&input.id));
                context.includes_draft_from(
                    self.recorded_draft_context(&input.id, submission).as_ref(),
                )
            })
    }

    pub(super) fn check_draft_binding(
        &self,
        id: &str,
        context: &ComposerContextKey,
        selecting: bool,
    ) -> Result<(), Error> {
        let submission = self
            .drafts
            .submissions
            .values()
            .find(|record| record.holds(id));
        if submission.is_some_and(|record| record.holds_unselectable(id)) {
            return Err(Error::invalid("输入正在派发，须先确认发送结果"));
        }
        // Bind and Ensure also associate new inputs and share inputs already in use.
        if self.input_binding(id).is_none()
            && (selecting || self.drafts.origins.contains_key(id) || submission.is_some())
            && !context.includes_draft_from(self.recorded_draft_context(id, submission).as_ref())
        {
            return Err(
                Failure::new(FailureClass::Stale, "草稿不属于当前会话，当前输入已保留").into(),
            );
        }
        Ok(())
    }

    pub(super) fn record_detached_draft(&mut self, id: &str, context: &ComposerContextKey) {
        self.drafts
            .origins
            .entry(id.into())
            .or_insert_with(|| DraftOrigin {
                context: Some(context.clone()),
                outcome_unknown: false,
            });
    }

    pub(super) fn move_draft(
        &mut self,
        id: &str,
        from: Option<&ComposerContextKey>,
        to: &ComposerContextKey,
    ) {
        match self.drafts.origins.get_mut(id) {
            Some(origin) if origin.context.as_ref() == from => origin.context = Some(to.clone()),
            Some(_) => (),
            None => self.record_detached_draft(id, to),
        }
    }

    pub(super) fn move_drafts(&mut self, from: &ComposerContextKey, to: &ComposerContextKey) {
        for origin in self.drafts.origins.values_mut() {
            if origin.context.as_ref() == Some(from) {
                origin.context = Some(to.clone());
            }
        }
        let legacy: Vec<_> = self
            .drafts
            .submissions
            .values()
            .filter_map(|record| {
                let id = record.retained_input_id()?;
                Some(id)
                    .filter(|id| {
                        self.submission_draft_context(record).as_ref() == Some(from)
                            && !self.drafts.origins.contains_key(*id)
                    })
                    .map(str::to_owned)
            })
            .collect();
        for id in legacy {
            self.record_detached_draft(&id, to);
        }
    }

    pub(super) fn orphan_drafts(&mut self, context: &ComposerContextKey) {
        for origin in self.drafts.origins.values_mut() {
            if origin.context.as_ref() == Some(context) {
                origin.context = None;
            }
        }
        let detached = self
            .state
            .bindings
            .iter()
            .find(|binding| {
                &binding.context == context
                    && !self.state.bindings.iter().any(|other| {
                        other.input_id == binding.input_id && &other.context != context
                    })
            })
            .map(|binding| binding.input_id.as_str());
        let submissions = self
            .drafts
            .submissions
            .values()
            .filter(|record| self.submission_draft_context(record).as_ref() == Some(context))
            .filter_map(DeliveryRecord::retained_input_id);
        let ids: Vec<_> = detached
            .into_iter()
            .chain(submissions)
            .map(str::to_owned)
            .collect();
        for id in ids {
            self.drafts.origins.entry(id).or_insert(DraftOrigin {
                context: None,
                outcome_unknown: false,
            });
        }
    }
}
