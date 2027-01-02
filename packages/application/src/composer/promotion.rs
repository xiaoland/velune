use super::*;

pub(super) fn apply_promotion(
    next: &mut Stored,
    revision: u64,
    promotion: ComposerPromotion,
) -> Result<(), Error> {
    let ComposerPromotion {
        input_id,
        owner_id,
        conversation_id,
        runtime_id,
        choices,
        source_draft_id,
        submission_id,
    } = promotion;
    let context = ComposerContextKey::Conversation {
        owner_id: owner_id.clone(),
        conversation_id: conversation_id.clone(),
    };
    validate_context(&context)?;
    if LocalConversation::of(&conversation_id).is_some() {
        return Err(Error::invalid(
            "composer promotion requires a native identity",
        ));
    }
    validate_promotion_source(source_draft_id.as_deref())?;
    let source = source_draft_id.map(|conversation_id| ComposerContextKey::Conversation {
        owner_id: owner_id.clone(),
        conversation_id,
    });
    if let Some(choices) = &choices {
        validate_choices(choices)?;
    }
    if runtime_id.is_empty() {
        return Err(Error::invalid("创建记录缺少执行代理标识"));
    }
    if let Some(creation) = next.state.creations.iter().find(|creation| {
        creation.owner_id == owner_id && creation.conversation_id == conversation_id
    }) {
        if creation.input_id != input_id || creation.runtime_id != runtime_id {
            return Err(Error::invalid("composer creation identity changed"));
        }
        return Ok(());
    }
    next.state.creations.push(ComposerCreation {
        input_id: input_id.clone(),
        owner_id: owner_id.clone(),
        runtime_id: runtime_id.clone(),
        conversation_id: conversation_id.clone(),
        revision,
        submission_id: submission_id.clone(),
    });
    if !next.state.inputs.iter().any(|input| input.id == input_id) {
        return Err(Error::invalid("composer input does not exist"));
    }
    let new_context = ComposerContextKey::NewConversation;
    if let Some(source) = source.as_ref().or_else(|| {
        let bound_to_new = next
            .state
            .bindings
            .iter()
            .any(|binding| binding.context == new_context && binding.input_id == input_id);
        let recorded_in_new =
            next.recorded_draft_context(&input_id, None).as_ref() == Some(&new_context);
        let submitted_from_new = submission_id
            .as_ref()
            .and_then(|id| next.drafts.submissions.get(id))
            .is_some_and(|record| record.context() == Some(&new_context));
        (bound_to_new || recorded_in_new || submitted_from_new).then_some(&new_context)
    }) {
        next.move_drafts(source, &context);
    }
    if let Some(submission_id) = submission_id {
        next.promote_submission(&submission_id, context.clone());
    }
    if let Some(seed) = choices.map(normalize_composer_target_choices) {
        next.ensure_target(context.clone(), seed, revision);
    } else if !next
        .state
        .targets
        .iter()
        .any(|target| target.context == context)
    {
        next.insert_target(
            context.clone(),
            ComposerTargetChoices {
                runtime_id: Some(runtime_id),
                runtime_owner_id: Some(owner_id),
                ..Default::default()
            },
            revision,
        );
    }
    if let Some(binding) = next
        .state
        .bindings
        .iter_mut()
        .find(|binding| binding.context == context)
    {
        if binding.input_id != input_id {
            binding.input_id = input_id.clone();
            binding.revision = revision;
        }
    } else {
        next.state.bindings.push(ComposerInputBinding {
            context,
            input_id: input_id.clone(),
            revision,
        });
    }
    let new = next
        .state
        .bindings
        .iter_mut()
        .find(|binding| binding.context == ComposerContextKey::NewConversation)
        .unwrap();
    if new.input_id == input_id {
        let fresh = ComposerInput {
            id: identity(),
            revision: 1,
            content: Default::default(),
        };
        new.input_id = fresh.id.clone();
        new.revision = revision;
        next.state.inputs.push(fresh);
    }
    if let Some(source) = source
        && next
            .state
            .bindings
            .iter()
            .any(|binding| binding.context == source && binding.input_id == input_id)
    {
        next.state
            .bindings
            .retain(|binding| binding.context != source);
        next.state.targets.retain(|target| target.context != source);
        next.unseeded_targets.remove(&source);
    }
    Ok(())
}

fn validate_promotion_source(source: Option<&str>) -> Result<(), Error> {
    if source.is_some_and(|id| LocalConversation::of(id) != Some(LocalConversation::Draft)) {
        return Err(Error::invalid(
            "composer promotion source must be a local draft",
        ));
    }
    Ok(())
}

impl ComposerInputs {
    pub(crate) fn target(&self, context: &ComposerContextKey) -> Option<ComposerTarget> {
        self.stored
            .state
            .targets
            .iter()
            .find(|target| &target.context == context)
            .cloned()
    }

    pub(crate) fn validate_first_turn_composer(
        &self,
        composer: &FirstTurnComposer,
    ) -> Result<(), Error> {
        validate_id(&composer.owner_id)?;
        validate_promotion_source(composer.source_draft_id.as_deref())?;
        if let Some(choices) = &composer.choices {
            validate_choices(choices)?;
        }
        if !self
            .stored
            .state
            .inputs
            .iter()
            .any(|input| input.id == composer.input_id)
        {
            return Err(Error::invalid("composer input does not exist"));
        }
        Ok(())
    }
}
