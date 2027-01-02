use super::*;

impl VeluneApplication {
    fn composer_target_identity(
        &self,
        request: ComposerTargetRequest,
    ) -> Result<ComposerTargetIdentity, BindingError> {
        request!(
            self,
            "composer_target_identity",
            ReadComposerTargetIdentity { request }
        )
    }

    fn composer_target_basis(
        &self,
        request: ComposerTargetRequest,
        choices: Option<ComposerTargetChoices>,
    ) -> Result<ComposerTargetBasis, BindingError> {
        request!(
            self,
            "composer_target_basis",
            ReadComposerTargetBasis { request, choices }
        )
    }
}

#[uniffi::export]
impl VeluneApplication {
    pub fn composer_owner_id(&self) -> Result<String, BindingError> {
        request!(self, "composer_owner_id", ReadComposerOwner)
    }
    pub fn read_composer_target(
        &self,
        context: ComposerContextKey,
    ) -> Result<Option<ComposerTarget>, BindingError> {
        request!(self, "read_composer_target", ReadComposerTarget { context })
    }

    pub fn read_composer_target_basis(
        &self,
        request: ComposerTargetRequest,
        choices: ComposerTargetChoices,
    ) -> Result<ComposerTargetBasis, BindingError> {
        self.composer_target_basis(request, Some(choices))
    }
    pub fn prepare_composer_target(
        &self,
        request: ComposerTargetRequest,
        overlay_choices: Option<ComposerTargetChoices>,
    ) -> Result<PreparedComposerTarget, BindingError> {
        let identity = self.composer_target_identity(request.clone())?;
        let ComposerTargetIdentity {
            owner_id,
            context,
            default_runtime_id,
        } = identity;
        let mut target = self.read_composer_target(context.clone())?;
        if target.is_none() {
            let ensured = self.manage_composer_inputs(ComposerInputOperation::EnsureTarget {
                context: context.clone(),
                seed: ComposerTargetChoices::default(),
            })?;
            target = ensured
                .state
                .as_ref()
                .and_then(|state| {
                    state
                        .targets
                        .iter()
                        .find(|target| target.context == context)
                })
                .cloned();
        }
        let target = target.ok_or_else(|| {
            BindingError::mismatched_response(
                "bindings.prepare_composer_target",
                "输入保存端没有返回已准备的目标",
            )
        })?;
        let prepared = self.prepare_observed_composer_target(request, target, overlay_choices)?;
        if prepared.owner_id != owner_id
            || prepared.context != context
            || prepared.default_runtime_id != default_runtime_id
        {
            return Err(BindingError::composer_target_changed());
        }
        Ok(prepared)
    }

    pub fn prepare_observed_composer_target(
        &self,
        request: ComposerTargetRequest,
        target: ComposerTarget,
        overlay_choices: Option<ComposerTargetChoices>,
    ) -> Result<PreparedComposerTarget, BindingError> {
        let choices = overlay_choices.unwrap_or_else(|| target.choices.clone());
        let basis = self.composer_target_basis(request.clone(), Some(choices))?;
        if basis.context != target.context {
            return Err(BindingError::composer_target_changed());
        }
        Ok(PreparedComposerTarget {
            request,
            owner_id: basis.owner_id,
            context: basis.context,
            target,
            default_runtime_id: basis.default_runtime_id,
            basis: basis.input,
            history_input: basis.history_input,
        })
    }
    pub fn manage_composer_inputs(
        &self,
        operation: ComposerInputOperation,
    ) -> Result<ComposerInputUpdate, BindingError> {
        request!(
            self,
            "manage_composer_inputs",
            ManageComposerInputs { operation }
        )
    }
    pub fn promote_composer_input(
        &self,
        promotion: ComposerPromotion,
        since_revision: Option<u64>,
    ) -> Result<ComposerInputUpdate, BindingError> {
        let capabilities =
            self.manage_composer_inputs(ComposerInputOperation::Read { since_revision })?;
        if capabilities.atomic_creation {
            return self
                .manage_composer_inputs(ComposerInputOperation::PromoteWithTarget { promotion });
        }
        let ComposerPromotion {
            input_id,
            owner_id,
            conversation_id,
            runtime_id,
            choices,
            ..
        } = promotion;
        if let Some(seed) = choices {
            self.manage_composer_inputs(ComposerInputOperation::EnsureTarget {
                context: ComposerContextKey::Conversation {
                    owner_id: owner_id.clone(),
                    conversation_id: conversation_id.clone(),
                },
                seed,
            })?;
        }
        self.manage_composer_inputs(ComposerInputOperation::Promote {
            input_id,
            owner_id,
            conversation_id,
            runtime_id,
        })
    }
    pub fn upload_composer_attachment(
        &self,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<ComposerAttachment, BindingError> {
        request!(
            self,
            "upload_composer_attachment",
            UploadComposerAttachment { name, bytes }
        )
    }
    pub fn read_composer_attachment(
        &self,
        attachment_id: String,
    ) -> Result<ComposerAttachmentContent, BindingError> {
        request!(
            self,
            "read_composer_attachment",
            ReadComposerAttachment { attachment_id }
        )
    }
    pub fn declare_oversized_composer_attachment(
        &self,
        name: String,
        bytes: u64,
    ) -> Result<ComposerAttachment, BindingError> {
        request!(self, "declare_oversized_composer_attachment", DeclareOversizedComposerAttachment { name, bytes } => UploadComposerAttachment)
    }
    pub fn composer_choices(&self) -> Result<ComposerChoices, BindingError> {
        request!(self, "composer_choices", ReadComposerChoices)
    }
    pub fn set_next_turn_intent(&self, intent: NextTurnIntent) -> Result<(), BindingError> {
        request!(self, "set_next_turn_intent", SetNextTurnIntent { intent }; unit)
    }
    pub fn set_runtime_composer_choices(
        &self,
        choices: RuntimeComposerChoices,
    ) -> Result<(), BindingError> {
        request!(self, "set_runtime_composer_choices", SetRuntimeComposerChoices { choices }; unit)
    }
    pub fn composer_drafts(&self) -> Result<Vec<ComposerDraft>, BindingError> {
        request!(self, "composer_drafts", ReadComposerDrafts)
    }
    pub fn set_composer_draft(
        &self,
        conversation_id: String,
        text: String,
    ) -> Result<(), BindingError> {
        request!(self, "set_composer_draft", SetComposerDraft { conversation_id, text }; unit)
    }

    pub fn reasoning_efforts(
        &self,
        runtime_id: String,
        model_record_key: String,
    ) -> Result<velune_application_api::ModelEfforts, BindingError> {
        request!(
            self,
            "reasoning_efforts",
            ReadReasoningEfforts {
                runtime_id,
                model_record_key
            }
        )
    }

    pub fn composer_quota(
        &self,
        context: ComposerQuotaContext,
        refresh: bool,
    ) -> Result<Vec<ComposerQuotaEntry>, BindingError> {
        request!(
            self,
            "composer_quota",
            ReadComposerQuota { context, refresh }
        )
    }

    pub fn runtime_model_observation(
        &self,
        runtime_id: String,
        conversation_id: Option<String>,
        project: Option<String>,
        model_id: Option<String>,
        mode: velune_application_api::RuntimeModelReadMode,
    ) -> Result<velune_application_api::RuntimeModelCatalog, BindingError> {
        self.read_model_observation(runtime_id, conversation_id, project, model_id, mode)
    }
}

impl VeluneApplication {
    fn read_model_observation(
        &self,
        runtime_id: String,
        conversation_id: Option<String>,
        project: Option<String>,
        model_id: Option<String>,
        mode: velune_application_api::RuntimeModelReadMode,
    ) -> Result<velune_application_api::RuntimeModelCatalog, BindingError> {
        let target = (
            runtime_id.clone(),
            conversation_id.clone(),
            project.clone(),
            model_id.clone(),
        );
        let view = Some(self.client_view.id().0.as_str());
        let attempt = self
            .model_catalog_install
            .lock()
            .map_err(|_| BindingError::closed())?
            .begin(view, &target);
        let catalog = request!(
            self,
            "runtime_models",
            ReadRuntimeModels {
                runtime_id,
                conversation_id,
                project,
                model_id,
                mode
            }
        )?;
        self.model_catalog_install
            .lock()
            .map_err(|_| BindingError::closed())?
            .install(view, target, attempt, &catalog)?;
        Ok(catalog)
    }

    pub(super) fn composer_for(&self, command: &Command) -> Option<&VeluneApplication> {
        match command {
            Command::ManageComposerInputs { .. }
            | Command::ReadComposerTarget { .. }
            | Command::UploadComposerAttachment { .. }
            | Command::DeclareOversizedComposerAttachment { .. }
            | Command::ReadComposerAttachment { .. } => self.composer_authority.as_deref(),
            _ => None,
        }
    }

    pub(super) fn transfer_composer_attachments(
        &self,
        command: &mut Command,
    ) -> Result<(), BindingError> {
        use velune_application_api::TurnAttachment;
        let (Some(authority), Some(turn)) = (&self.composer_authority, command.composed_turn_mut())
        else {
            return Ok(());
        };
        for entry in &mut turn.attachments {
            if let TurnAttachment::Composer { id } = TurnAttachment::parse(entry) {
                let content = authority.read_composer_attachment(id.to_owned())?;
                *entry = self
                    .upload_attachment(content.attachment.name, content.bytes)?
                    .reference;
            }
        }
        Ok(())
    }
}

pub(super) type ModelCatalogTarget = (String, Option<String>, Option<String>, Option<String>);

#[derive(Default)]
pub(super) struct ModelCatalogInstall {
    host: resources::CatalogInstall,
    epoch: String,
    versions: std::collections::BTreeMap<ModelCatalogTarget, (u64, u64)>,
    sources: std::collections::BTreeMap<u64, (u64, u64)>,
    targets: std::collections::BTreeMap<String, (ModelCatalogTarget, u64)>,
}

impl ModelCatalogInstall {
    pub(super) fn begin(&mut self, view: Option<&str>, target: &ModelCatalogTarget) -> u64 {
        let attempt = self.host.begin();
        if let Some(view) = view
            && self.targets.get(view).is_none_or(|(old, _)| old != target)
        {
            self.targets
                .insert(view.to_owned(), (target.clone(), attempt));
        }
        attempt
    }

    pub(super) fn install(
        &mut self,
        view: Option<&str>,
        target: ModelCatalogTarget,
        attempt: u64,
        catalog: &velune_application_api::RuntimeModelCatalog,
    ) -> Result<(), BindingError> {
        let version = (catalog.version, attempt);
        let stale = view.is_some_and(|view| {
            self.targets
                .get(view)
                .is_none_or(|(current, since)| *current != target || attempt < *since)
        }) || (catalog.observation_epoch == self.epoch
            && [
                self.versions.get(&target),
                self.sources.get(&catalog.generation),
            ]
            .into_iter()
            .flatten()
            .any(|installed| version < *installed));
        if stale {
            return Err(Failure::new(FailureClass::Stale, "模型目录已更新，请重新读取").into());
        }
        self.host
            .install_version(attempt, &catalog.observation_epoch, 0)?;
        if self.epoch != catalog.observation_epoch {
            self.epoch.clone_from(&catalog.observation_epoch);
            self.versions.clear();
            self.sources.clear();
        }
        self.versions.insert(target, version);
        self.sources.insert(catalog.generation, version);
        Ok(())
    }
}
