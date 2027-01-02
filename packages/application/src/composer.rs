use crate::{Error, repository::commit};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use velune_application_api::*;

mod promotion;
use promotion::apply_promotion;

mod attachments;
mod cleanup;
mod drafts;
use drafts::DraftRecords;
pub(crate) use drafts::NativeDraftObservation;
mod migration;
mod scope;
mod submission;
mod validation;
pub(crate) use migration::prepare_migration;
use validation::{validate_choices, validate_context, validate_id, validate_name, validate_state};

const CURRENT_SCHEMA: u32 = 3;
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Stored {
    schema_version: u32,
    state: ComposerInputState,
    attachments: Vec<ComposerAttachment>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    unseeded_targets: BTreeSet<ComposerContextKey>,
    #[serde(default, skip_serializing_if = "DraftRecords::is_empty")]
    drafts: DraftRecords,
}

impl Stored {
    fn insert_target(
        &mut self,
        context: ComposerContextKey,
        choices: ComposerTargetChoices,
        revision: u64,
    ) {
        if choices == ComposerTargetChoices::default() {
            self.unseeded_targets.insert(context.clone());
        }
        self.state.targets.push(ComposerTarget {
            context,
            choices,
            revision,
        });
    }

    fn ensure_target(
        &mut self,
        context: ComposerContextKey,
        seed: ComposerTargetChoices,
        revision: u64,
    ) {
        if let Some(target) = self
            .state
            .targets
            .iter_mut()
            .find(|target| target.context == context)
        {
            if seed != ComposerTargetChoices::default() && self.unseeded_targets.remove(&context) {
                target.choices = seed;
                target.revision = revision;
            }
        } else {
            self.insert_target(context, seed, revision);
        }
    }
}

fn decode_stored(value: serde_json::Value) -> Result<Stored, Error> {
    if value
        .get("schemaVersion")
        .and_then(serde_json::Value::as_u64)
        != Some(u64::from(CURRENT_SCHEMA))
    {
        return Err(Error::invalid(
            "composer-inputs.json schema 不受支持；原文件保留",
        ));
    }
    let stored: Stored = serde_json::from_value(value.clone())?;
    validate_state(&stored)?;
    if serde_json::to_value(&stored)? != value {
        return Err(Error::invalid(
            "composer input 含当前 schema 未知字段；原文件保留",
        ));
    }
    Ok(stored)
}

pub(crate) struct ComposerInputs {
    path: PathBuf,
    attachments: PathBuf,
    stored: Arc<Stored>,
}

fn identity() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("operating system randomness");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

impl ComposerInputs {
    pub(crate) fn legacy_drafts(&self) -> Vec<ComposerDraft> {
        self.stored
            .state
            .bindings
            .iter()
            .filter_map(|binding| {
                let conversation_id = match &binding.context {
                    ComposerContextKey::Conversation { owner_id, .. }
                        if owner_id != &self.stored.state.owner_id =>
                    {
                        return None;
                    }
                    context => context.conversation_id().to_owned(),
                };
                self.stored
                    .state
                    .inputs
                    .iter()
                    .find(|input| input.id == binding.input_id)
                    .map(|input| ComposerDraft {
                        conversation_id,
                        text: input.content.text.clone(),
                    })
            })
            .collect()
    }
    pub(crate) fn legacy_intents(&self) -> Vec<NextTurnIntent> {
        self.stored
            .state
            .targets
            .iter()
            .filter_map(|target| {
                let conversation_id = match &target.context {
                    ComposerContextKey::Conversation { owner_id, .. }
                        if owner_id != &self.owner_id() =>
                    {
                        return None;
                    }
                    context => context.conversation_id().to_owned(),
                };
                Some(NextTurnIntent {
                    conversation_id,
                    runtime_id: target.choices.runtime_id.clone(),
                    choices: target
                        .choices
                        .choices
                        .iter()
                        .filter(|choice| choice.owner_id == self.owner_id())
                        .map(|choice| RuntimeTurnChoice {
                            runtime_id: choice.runtime_id.clone(),
                            choice: choice.choice.clone(),
                        })
                        .collect(),
                })
            })
            .collect()
    }
    fn legacy_context(&self, id: &str) -> ComposerContextKey {
        if id.is_empty() || id == LocalConversation::LEGACY_NEW_CONVERSATION_ID {
            ComposerContextKey::NewConversation
        } else {
            ComposerContextKey::Conversation {
                owner_id: self.owner_id(),
                conversation_id: id.into(),
            }
        }
    }
    fn legacy_input(&self, id: &str) -> Option<&ComposerInput> {
        let context = self.legacy_context(id);
        let binding = self
            .stored
            .state
            .bindings
            .iter()
            .find(|binding| binding.context == context)?;
        self.stored
            .state
            .inputs
            .iter()
            .find(|input| input.id == binding.input_id)
    }
    pub(crate) fn legacy_edit(
        &mut self,
        id: String,
        text: Option<String>,
        intent: Option<NextTurnIntent>,
    ) -> Result<(), Error> {
        let context = self.legacy_context(&id);
        self.operate(ComposerInputOperation::Ensure {
            context: context.clone(),
            input_id: identity(),
            seed: Default::default(),
        })?;
        let input = self.legacy_input(&id).unwrap();
        let (id, revision, mut content) = (input.id.clone(), input.revision, input.content.clone());
        if let Some(text) = text {
            content.text = text;
        }
        if let Some(intent) = intent {
            let owner_id = self.owner_id();
            let target = self
                .stored
                .state
                .targets
                .iter()
                .find(|target| target.context == context);
            let mut choices = target
                .map(|target| target.choices.clone())
                .unwrap_or_default();
            let expected_revision = target.map(|target| target.revision);
            choices.runtime_owner_id = intent.runtime_id.as_ref().map(|_| owner_id.clone());
            choices.runtime_id = intent.runtime_id;
            choices.choices.retain(|choice| choice.owner_id != owner_id);
            choices
                .choices
                .extend(
                    intent
                        .choices
                        .into_iter()
                        .map(|choice| ComposerRuntimeChoice {
                            owner_id: owner_id.clone(),
                            runtime_id: choice.runtime_id,
                            choice: choice.choice,
                        }),
                );
            choices.choice_edited = true;
            self.operate(ComposerInputOperation::SaveTarget {
                context,
                expected_revision,
                choices,
            })?;
        }
        self.operate(ComposerInputOperation::Save {
            input_id: id,
            expected_revision: Some(revision),
            content,
        })?;
        Ok(())
    }

    pub(crate) fn update(
        &mut self,
        operation: ComposerInputOperation,
        view: &str,
    ) -> Result<ComposerInputUpdate, Error> {
        if matches!(operation, ComposerInputOperation::Read { since_revision: Some(revision) } if revision == self.stored.state.revision)
        {
            return Ok(ComposerInputUpdate {
                revision: self.stored.state.revision,
                state: None,
                atomic_creation: true,
                submission: None,
            });
        }
        let submission_id = submission::operation_id(&operation).map(str::to_owned);
        let state = self.operate_as(operation, view)?;
        let submission = submission_id.and_then(|id| self.stored.submission_receipt(&id));
        Ok(ComposerInputUpdate {
            revision: state.revision,
            state: Some(state),
            atomic_creation: true,
            submission,
        })
    }
    pub(crate) fn open(home: &Path) -> Result<Self, Error> {
        let path = home.join("composer-inputs.json");
        let stored = match fs::read(&path) {
            Ok(bytes) => {
                let mut stored = decode_stored(serde_json::from_slice(&bytes)?)?;
                let previous = stored.clone();
                stored.recover_submissions()?;
                stored.prune_draft_records();
                if previous.drafts != stored.drafts || previous.state != stored.state {
                    commit(&path, &serde_json::to_vec_pretty(&stored)?)?;
                }
                stored
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                migration::guard_missing_catalog(home)?;
                let input = ComposerInput {
                    id: identity(),
                    revision: 1,
                    content: Default::default(),
                };
                let stored = Stored {
                    schema_version: CURRENT_SCHEMA,
                    state: ComposerInputState {
                        owner_id: identity(),
                        revision: 1,
                        creations: Vec::new(),
                        drafts: Vec::new(),
                        targets: vec![ComposerTarget {
                            context: ComposerContextKey::NewConversation,
                            revision: 1,
                            choices: Default::default(),
                        }],
                        bindings: vec![ComposerInputBinding {
                            context: ComposerContextKey::NewConversation,
                            input_id: input.id.clone(),
                            revision: 1,
                        }],
                        inputs: vec![input],
                    },
                    attachments: Vec::new(),
                    drafts: Default::default(),
                    unseeded_targets: BTreeSet::from([ComposerContextKey::NewConversation]),
                };
                commit(&path, &serde_json::to_vec_pretty(&stored)?)?;
                stored
            }
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            path,
            attachments: home.join("composer-attachments"),
            stored: Arc::new(stored),
        })
    }

    pub(crate) fn operate(
        &mut self,
        operation: ComposerInputOperation,
    ) -> Result<ComposerInputState, Error> {
        self.operate_as(operation, "")
    }

    pub(crate) fn operate_as(
        &mut self,
        operation: ComposerInputOperation,
        view: &str,
    ) -> Result<ComposerInputState, Error> {
        use ComposerInputOperation as Op;
        if matches!(operation, Op::Read { .. }) {
            return Ok(self.stored.snapshot());
        }
        let mut next = self.stored.as_ref().clone();
        let revision = next
            .state
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::invalid("共享输入修订已达上限"))?;
        match operation {
            Op::Read { .. } => unreachable!(),
            Op::Ensure {
                context,
                input_id,
                mut seed,
            } => {
                validate_context(&context)?;
                validate_id(&input_id)?;
                if !next
                    .state
                    .bindings
                    .iter()
                    .any(|binding| binding.context == context)
                {
                    self.resolve_content_attachments(&mut seed)?;
                    next.check_draft_binding(&input_id, &context, false)?;
                    if !next.state.inputs.iter().any(|input| input.id == input_id) {
                        next.state.inputs.push(ComposerInput {
                            id: input_id.clone(),
                            revision: 1,
                            content: seed,
                        });
                    }
                    next.state.bindings.push(ComposerInputBinding {
                        context,
                        input_id,
                        revision,
                    });
                } else if context == ComposerContextKey::NewConversation {
                    let id = &next
                        .state
                        .bindings
                        .iter()
                        .find(|binding| binding.context == context)
                        .unwrap()
                        .input_id;
                    let input = next
                        .state
                        .inputs
                        .iter_mut()
                        .find(|input| &input.id == id)
                        .unwrap();
                    if input.revision == 1
                        && input.content == ComposerInputContent::default()
                        && seed != ComposerInputContent::default()
                    {
                        self.resolve_content_attachments(&mut seed)?;
                        input.content = seed;
                        input.revision += 1;
                    }
                }
            }
            Op::Save {
                input_id,
                expected_revision,
                mut content,
            } => {
                validate_id(&input_id)?;
                self.resolve_content_attachments(&mut content)?;
                next.save_input(input_id, expected_revision, content, view)?;
            }
            Op::RetainDraft {
                context,
                input_id,
                mut content,
                outcome_unknown,
            } => {
                validate_context(&context)?;
                validate_id(&input_id)?;
                self.resolve_content_attachments(&mut content)?;
                next.retain_draft(input_id, content, Some(context), outcome_unknown);
            }
            Op::EnsureTarget { context, seed } => {
                validate_context(&context)?;
                validate_choices(&seed)?;
                next.ensure_target(context, normalize_composer_target_choices(seed), revision);
            }
            Op::SaveTarget {
                context,
                expected_revision,
                choices,
            } => {
                validate_context(&context)?;
                validate_choices(&choices)?;
                let choices = normalize_composer_target_choices(choices);
                match next
                    .state
                    .targets
                    .iter_mut()
                    .find(|target| target.context == context)
                {
                    Some(target) if expected_revision == Some(target.revision) => {
                        if target.choices != choices {
                            next.unseeded_targets.remove(&context);
                            target.choices = choices;
                            target.revision = revision;
                        }
                    }
                    None if expected_revision.is_none() => {
                        next.insert_target(context, choices, revision);
                    }
                    _ => {
                        return Err(Failure::new(
                            FailureClass::Stale,
                            "目标执行配置已在另一端更新，当前选择已保留",
                        )
                        .into());
                    }
                }
            }
            Op::Bind {
                context,
                input_id,
                expected_revision,
            } => {
                next.bind_input(context, input_id, expected_revision, revision)?;
            }
            Op::SelectDraft { context, input_id } => {
                validate_context(&context)?;
                validate_id(&input_id)?;
                next.select_draft(context, input_id, revision)?;
            }
            Op::Promote {
                input_id,
                owner_id,
                conversation_id,
                runtime_id,
            } => {
                apply_promotion(
                    &mut next,
                    revision,
                    ComposerPromotion {
                        input_id,
                        owner_id,
                        conversation_id,
                        runtime_id,
                        choices: None,
                        source_draft_id: None,
                        submission_id: None,
                    },
                )?;
            }
            Op::PromoteWithTarget { promotion } => {
                apply_promotion(&mut next, revision, promotion)?;
            }
            Op::DiscardDraft {
                context,
                input_id,
                expected_binding_revision,
                expected_input_revision,
            } => {
                validate_context(&context)?;
                validate_id(&input_id)?;
                if !matches!(&context, ComposerContextKey::NewConversation)
                    && !matches!(&context, ComposerContextKey::Conversation { conversation_id, .. }
                        if LocalConversation::of(conversation_id) == Some(LocalConversation::Draft))
                {
                    return Err(Error::invalid("只能丢弃未发送的会话草稿"));
                }
                let binding = next
                    .state
                    .bindings
                    .iter_mut()
                    .find(|binding| binding.context == context);
                let input_revision = next
                    .state
                    .inputs
                    .iter()
                    .find(|input| input.id == input_id)
                    .map(|input| input.revision);
                let binding_matches = match &binding {
                    Some(binding) => {
                        binding.input_id == input_id
                            && expected_binding_revision == Some(binding.revision)
                            && input_revision.is_some()
                    }
                    None => expected_binding_revision.is_none() && input_revision.is_none(),
                };
                if !binding_matches || input_revision != expected_input_revision {
                    return Err(Failure::new(
                        FailureClass::Stale,
                        "草稿已在另一端更新，未丢弃内容",
                    )
                    .into());
                }
                let fresh = ComposerInput {
                    id: identity(),
                    revision: 1,
                    content: Default::default(),
                };
                if let Some(binding) = binding {
                    binding.input_id = fresh.id.clone();
                    binding.revision = revision;
                } else {
                    next.state.bindings.push(ComposerInputBinding {
                        context,
                        input_id: fresh.id.clone(),
                        revision,
                    });
                }
                next.state.inputs.push(fresh);
            }
            Op::Forget { context } => {
                next.forget(&context)?;
            }
            Op::RegisterSubmission { mut registration } => {
                self.resolve_content_attachments(&mut registration.content)?;
                next.bind_if_unclaimed(&registration.context, &registration.input_id, revision)?;
                next.register_submission(registration)?;
            }
            Op::RegisterEditSubmission {
                submission_id,
                context,
                mut content,
            } => {
                self.resolve_content_attachments(&mut content)?;
                next.register_edit_submission(submission_id, context, content)?;
            }
            Op::RegisterSideChatSubmission {
                submission_id,
                side_chat_id,
            } => next.register_side_chat_submission(submission_id, side_chat_id)?,
            Op::BeginSubmission { submission_id } => next.begin_submission(&submission_id)?,
            Op::ResolveSubmission {
                submission_id,
                status,
                conversation_id,
                queued,
            } => {
                next.resolve_submission(&submission_id, status, conversation_id, queued)?;
            }
            Op::QuerySubmission {
                submission_id,
                mut original,
            } => {
                if next.submission_receipt(&submission_id).is_none()
                    && let Some(original) = &mut original
                {
                    self.resolve_content_attachments(&mut original.content)?;
                }
                next.query_submission(&submission_id, original)?;
            }
            Op::DiscardSubmission { submission_id } => next.discard_submission(&submission_id)?,
        }
        if next.state != self.stored.state || next.drafts != self.stored.drafts {
            next.state.revision = revision;
            self.publish(next)?;
        }
        Ok(self.stored.snapshot())
    }

    fn resolve_content_attachments(&self, content: &mut ComposerInputContent) -> Result<(), Error> {
        let mut attachments = BTreeSet::new();
        for file in &mut content.attachments {
            let canonical = self
                .stored
                .attachments
                .iter()
                .find(|attachment| {
                    attachment.id == file.id
                        && attachment.name == file.name
                        && attachment.bytes == file.bytes
                })
                .ok_or_else(|| Error::invalid("输入引用的附件不存在或不匹配"))?;
            if !attachments.insert(&canonical.id)
                || (file.delivery_issue.is_some()
                    && file.delivery_issue != canonical.delivery_issue)
            {
                return Err(Error::invalid("输入引用的附件不存在或不匹配"));
            }
            file.delivery_issue.clone_from(&canonical.delivery_issue);
        }
        Ok(())
    }

    fn publish(&mut self, mut next: Stored) -> Result<(), Error> {
        next.reconcile_drafts(&self.stored);
        let removed = next.prune_submission_attachments(&self.stored);
        commit(&self.path, &serde_json::to_vec_pretty(&next)?)?;
        self.stored = Arc::new(next);
        for id in removed {
            let _ = fs::remove_dir_all(self.attachments.join(id));
        }
        Ok(())
    }

    pub(crate) fn restore_queued_turn(
        &mut self,
        conversation_id: &str,
        request: &crate::local::TurnRequest,
    ) -> Result<(), Error> {
        let owner_id = self.owner_id();
        let context = ComposerContextKey::Conversation {
            owner_id: owner_id.clone(),
            conversation_id: conversation_id.into(),
        };
        let mut next = self.stored.as_ref().clone();
        let state = &mut next.state;
        let revision = state
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::invalid("共享输入修订已达上限"))?;
        let input_id = identity();
        state.bindings.retain(|binding| binding.context != context);
        state.bindings.push(ComposerInputBinding {
            context: context.clone(),
            input_id: input_id.clone(),
            revision,
        });
        let mut target = self.target(&context).unwrap_or(ComposerTarget {
            context,
            revision: 0,
            choices: ComposerTargetChoices::default(),
        });
        target.choices.choice_edited = true;
        target.choices.runtime_id = Some(request.runtime_id.clone());
        target.choices.runtime_owner_id = Some(owner_id.clone());
        target.choices.choices.retain(|choice| {
            choice.owner_id != owner_id || choice.runtime_id != request.runtime_id
        });
        let choice = TurnChoice {
            model: request.selection.clone(),
            effort: request.turn.effort.clone(),
            permission_mode: request.turn.permission_mode.clone(),
        };
        if !choice.is_empty() {
            target.choices.choices.push(ComposerRuntimeChoice {
                owner_id,
                runtime_id: request.runtime_id.clone(),
                choice,
            });
        }
        validate_choices(&target.choices)?;
        target.revision = revision;
        next.unseeded_targets.remove(&target.context);
        state
            .targets
            .retain(|record| record.context != target.context);
        state.targets.push(target);

        let mut added = Vec::new();
        let result = (|| {
            let mut attachments: Vec<ComposerAttachment> = Vec::new();
            for path in &request.turn.attachments {
                let path = Path::new(path);
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| Error::invalid("排队附件名称不可用"))?;
                if !path.is_absolute() || !fs::metadata(path)?.is_file() {
                    return Err(Error::invalid("排队附件已不可用"));
                }
                let stored = path.parent().and_then(Path::file_name).and_then(|id| {
                    self.stored.attachments.iter().find(|record| {
                        id == record.id.as_str()
                            && path == self.attachments.join(&record.id).join(&record.name)
                    })
                });
                if let Some(stored) = stored.filter(|record| !attachments.contains(record)) {
                    fs::File::open(path)?;
                    attachments.push(stored.clone());
                    continue;
                }
                let bytes = crate::commands::read_content(path)?;
                let attachment = self.write_attachment(name.to_owned(), bytes)?;
                added.push(attachment.clone());
                attachments.push(attachment);
            }
            let state = &mut next.state;
            state.inputs.push(ComposerInput {
                id: input_id,
                revision: 1,
                content: ComposerInputContent {
                    text: request.turn.text.clone(),
                    attachments,
                },
            });
            state.revision = revision;
            next.attachments.extend(added.iter().cloned());
            self.publish(next)
        })();
        if result.is_err() {
            for attachment in added {
                let _ = fs::remove_dir_all(self.attachments.join(attachment.id));
            }
        }
        result
    }

    pub(crate) fn has_submission_records(&self) -> bool {
        self.stored
            .drafts
            .submissions
            .values()
            .any(|record| record.needs_queue_evidence())
    }

    pub(crate) fn submission_receipt(&self, id: &str) -> Option<ComposerSubmissionReceipt> {
        self.stored.submission_receipt(id)
    }

    pub(crate) fn observe_submission_evidence(
        &mut self,
        queued_ids: &BTreeSet<String>,
        session_ids: &BTreeSet<String>,
    ) -> Result<(), Error> {
        let mut next = self.stored.as_ref().clone();
        next.observe_submission_evidence(queued_ids, session_ids)?;
        if next.drafts != self.stored.drafts || next.state != self.stored.state {
            next.state.revision = next
                .state
                .revision
                .checked_add(1)
                .ok_or_else(|| Error::invalid("共享输入修订已达上限"))?;
            self.publish(next)?;
        }
        Ok(())
    }

    pub(crate) fn revision(&self) -> u64 {
        self.stored.state.revision
    }
    pub(crate) fn owner_id(&self) -> String {
        self.stored.state.owner_id.clone()
    }
}

#[cfg(test)]
mod tests;
