use super::*;
use velune_application_api::{
    CohubAgent, ComposerContextKey, ComposerTargetBasis, ComposerTargetChoices,
    ComposerTargetIdentity, ComposerTargetRequest, DeliveredSnapshot, HistoryComposerInput,
    LocalConversation, ManagedComposerEffort, ModelEfforts, ModelSelection, NextTurnInput,
    PermissionOptions, normalize_composer_target_choices,
};

impl CoreRuntime {
    fn composer_target_head(
        &mut self,
        request: &ComposerTargetRequest,
    ) -> Result<Option<ConversationHead>, RuntimeError> {
        match &request.conversation_id {
            Some(id) => match LocalConversation::of(id) {
                Some(LocalConversation::Draft) => Ok(None),
                Some(LocalConversation::SideChat) => {
                    Err(RuntimeError::invalid("侧聊使用自己的临时执行选择"))
                }
                None => {
                    let context_runtime_id = self
                        .conversation_source_address(&request.runtime_id, id)?
                        .context_runtime_id;
                    if let Some(head) = self.history_page_head(&request.runtime_id, id)? {
                        return Ok(Some(head));
                    }
                    Ok(Some(
                        self.submission_context()
                            .filter(|head| {
                                head.context_runtime_id == context_runtime_id
                                    && head.conversation.id == *id
                            })
                            .ok_or_else(|| RuntimeError::not_found("目标会话", id))?,
                    ))
                }
            },
            None => Ok(None),
        }
    }

    fn history_page_head(
        &self,
        runtime_id: &str,
        id: &str,
    ) -> Result<Option<ConversationHead>, RuntimeError> {
        if self.history_needs_full_view(runtime_id, id)?
            || self.conversation_links.iter().any(|link| link.id == id)
            || self.detached_turn_connection_pending(id)?
        {
            return Ok(None);
        }
        let address = self.conversation_read_address(runtime_id, id)?;
        let runtime_id = address.source_runtime_id.as_str();
        if self.session.presents(id)
            && self.session.history_window.as_ref().is_some_and(|window| {
                window.source.runtime_id() == runtime_id && window.source.is_current(self)
            })
        {
            return Ok(self.conversation_head());
        }
        Ok(self
            .delivery
            .latest_history_page(runtime_id, id)
            .filter(|page| page.source.is_current(self))
            .and_then(|page| page.seed.as_ref().map(|(_, head, _)| head.clone())))
    }

    pub(crate) fn history_page_composer_identity(
        &self,
        request: &ComposerTargetRequest,
        owner_id: String,
    ) -> Result<Option<ComposerTargetIdentity>, RuntimeError> {
        let Some(id) = &request.conversation_id else {
            return Ok(None);
        };
        self.history_page_head(&request.runtime_id, id)?
            .map(|head| self.target_identity(request, owner_id, Some(&head)))
            .transpose()
    }

    pub(crate) fn composer_target_identity(
        &mut self,
        request: ComposerTargetRequest,
        owner_id: String,
    ) -> Result<ComposerTargetIdentity, RuntimeError> {
        let snapshot = self.composer_target_head(&request)?;
        self.target_identity(&request, owner_id, snapshot.as_ref())
    }

    pub(crate) fn composer_target_basis(
        &mut self,
        request: ComposerTargetRequest,
        owner_id: String,
        choices: Option<ComposerTargetChoices>,
    ) -> Result<ComposerTargetBasis, RuntimeError> {
        let snapshot = self.composer_target_head(&request)?;
        let identity = self.target_identity(&request, owner_id, snapshot.as_ref())?;
        self.target_basis(request, identity, choices, |runtime, agent, kept| {
            self.conversation_next_turn_input(runtime, agent, snapshot.as_ref(), kept)
        })
    }

    pub(crate) fn delivered_composer_target_basis(
        &mut self,
        snapshot: &DeliveredSnapshot,
        owner_id: String,
        choices: Option<ComposerTargetChoices>,
    ) -> Result<ComposerTargetBasis, RuntimeError> {
        let request = ComposerTargetRequest {
            runtime_id: snapshot.conversation.runtime_id.clone(),
            conversation_id: Some(snapshot.conversation.id.clone()),
        };
        let previous = self.session.key;
        self.focus_existing(&snapshot.conversation.id);
        let head = self.conversation_head().filter(|head| {
            head.conversation.id == snapshot.conversation.id
                && head.context_runtime_id == snapshot.context_runtime_id
        });
        self.focus_key(previous);
        let head =
            head.ok_or_else(|| RuntimeError::not_found("目标会话", &snapshot.conversation.id))?;
        let identity = self.target_identity(&request, owner_id, Some(&head))?;
        self.target_basis(request, identity, choices, |runtime, agent, kept| {
            self.conversation_next_turn_input(runtime, agent, Some(&head), kept)
        })
    }

    pub(crate) fn first_window_composer_basis(
        &mut self,
        snapshot: &DeliveredSnapshot,
        owner_id: String,
        choices: Option<ComposerTargetChoices>,
    ) -> Result<Option<ComposerTargetBasis>, RuntimeError> {
        let conversation = &snapshot.conversation;
        if self.history_needs_full_view(&conversation.runtime_id, &conversation.id)? {
            return self
                .delivered_composer_target_basis(snapshot, owner_id, choices)
                .map(Some);
        }
        self.history_page_composer_basis(
            ComposerTargetRequest {
                runtime_id: conversation.runtime_id.clone(),
                conversation_id: Some(conversation.id.clone()),
            },
            owner_id,
            choices,
        )
    }

    pub(crate) fn history_page_composer_basis(
        &mut self,
        request: ComposerTargetRequest,
        owner_id: String,
        choices: Option<ComposerTargetChoices>,
    ) -> Result<Option<ComposerTargetBasis>, RuntimeError> {
        let Some(id) = &request.conversation_id else {
            return Ok(None);
        };
        let Some(mut head) = self.history_page_head(&request.runtime_id, id)? else {
            return Ok(None);
        };
        let address = self.conversation_read_address(&request.runtime_id, id)?;
        let runtime = self
            .resolve_runtime_address(&address.source_runtime_id)
            .require_configured()?
            .instance();
        let runtime_enabled = self.runtime_execution_enabled(runtime);
        let identity = self.target_identity(&request, owner_id, Some(&head))?;
        let mut basis = self.target_basis(request, identity, choices, |runtime, agent, kept| {
            self.conversation_next_turn_input(runtime, agent, Some(&head), kept)
        })?;
        let target = self
            .read_address_control_target(&head.context_runtime_id, &head.native_conversation_id);
        let external_target = target.as_ref().ok().and_then(|target| {
            target.clone().map(|target| {
                self.control_observation_target(
                    &head.context_runtime_id,
                    &head.conversation.id,
                    target,
                )
            })
        });
        let access =
            self.observe_control_target(&head.context_runtime_id, &head.conversation.id, target);
        head.native_can_send = runtime_enabled;
        head.native_can_switch =
            runtime_enabled && head.conversation.parent_conversation_id.is_none();
        self.apply_head_control(&mut head, access, true);
        let admission = submission::SubmissionAdmission::resolve(&head, Default::default());
        basis.history_input = Some(HistoryComposerInput {
            actions: crate::conversation::ConversationActions {
                input_access: head.input_access,
                can_send: admission.send.is_ok() && self.check_head_handoff(&head).is_ok(),
                can_cancel: false,
                can_switch: head.native_can_switch
                    && head.input_access != crate::conversation::InputAccess::ExternalQueue,
            },
            control_handoff: head.control_handoff,
            external_controller: external_target
                .as_ref()
                .and_then(|target| self.control_observations.external_controller(target)),
        });
        Ok(Some(basis))
    }

    fn target_basis(
        &self,
        request: ComposerTargetRequest,
        identity: ComposerTargetIdentity,
        choices: Option<ComposerTargetChoices>,
        input: impl FnOnce(
            &RuntimeInstance,
            Option<&CohubAgent>,
            Option<crate::config::TurnChoice>,
        ) -> Result<NextTurnInput, RuntimeError>,
    ) -> Result<ComposerTargetBasis, RuntimeError> {
        let ComposerTargetIdentity {
            owner_id,
            context,
            default_runtime_id,
        } = identity;
        let choices = normalize_composer_target_choices(choices.unwrap_or_default());
        if choices
            .runtime_owner_id
            .as_ref()
            .is_some_and(|owner| owner != &owner_id)
        {
            return Err(RuntimeError::invalid("所选代理位于另一设备，输入已保留"));
        }
        let runtime_id = choices.runtime_id.as_ref().unwrap_or(&default_runtime_id);
        let target = self
            .resolve_runtime_address(runtime_id)
            .require_available()?;
        let runtime = self.project_runtime_target(&target);
        let runtime = &*runtime;
        let (configured, agent) = target.into_execution();
        let agent = agent.as_ref();
        let mut input = input(
            runtime,
            agent,
            choices
                .choices
                .iter()
                .find(|choice| choice.owner_id == owner_id && choice.runtime_id == runtime.id)
                .map(|choice| choice.choice.clone()),
        )?;
        if input.conversation_runtime_id.as_deref() == Some(input.runtime_id.as_str())
            && request
                .conversation_id
                .as_deref()
                .is_some_and(|id| LocalConversation::of(id).is_none())
        {
            input.follow_conversation_settings();
        }
        if let Some(agent) = agent {
            let space = self.cohub_catalog_space(
                configured.instance(),
                request.conversation_id.as_deref(),
                None,
            )?;
            input.permission_options = Some(match space {
                Some(space) => {
                    self.check_cohub_space_registration(configured.instance(), agent, &space)?;
                    self.cohub_agent_permission_options(agent, Some(&space))
                }
                None => {
                    match self.resolve_cohub_agent_space(configured.instance(), agent, None, None) {
                        Ok(space) => self.cohub_agent_permission_options(agent, Some(&space)),
                        Err(error) => PermissionOptions::Unknown {
                            cause: error.into(),
                        },
                    }
                }
            });
        }
        let validated_managed_effort = self.validated_managed_composer_effort(runtime, &input);
        let model = velune_application_api::resolve_next_turn(input.clone()).model;
        let knows_scope = runtime.type_id != RuntimeKind::Cohub
            || request
                .conversation_id
                .as_deref()
                .is_some_and(|id| LocalConversation::of(id).is_none());
        if knows_scope {
            input.known_efforts = self
                .known_effort_levels(
                    configured.instance(),
                    agent,
                    request.conversation_id.as_deref(),
                    model.as_ref(),
                )
                .map(|levels| ModelEfforts { model, levels });
        }
        Ok(ComposerTargetBasis {
            request,
            owner_id,
            context,
            default_runtime_id,
            input,
            validated_managed_effort,
            history_input: None,
        })
    }

    fn validated_managed_composer_effort(
        &self,
        runtime: &RuntimeInstance,
        input: &NextTurnInput,
    ) -> Option<ManagedComposerEffort> {
        let choice = input.configured_choice();
        let effort = choice.effort?;
        let selection = choice.model?;
        let ModelSelection::Managed { model_record_key } = &selection else {
            return None;
        };
        self.validate_effort(runtime, Some(&selection), &effort)
            .ok()?;
        self.validate_model_selection(runtime, Some(&selection))
            .ok()?;
        Some(ManagedComposerEffort {
            model_record_key: model_record_key.clone(),
            effort,
        })
    }

    pub(super) fn conversation_next_turn_input(
        &self,
        runtime: &RuntimeInstance,
        agent: Option<&CohubAgent>,
        head: Option<&ConversationHead>,
        kept: Option<crate::config::TurnChoice>,
    ) -> Result<NextTurnInput, RuntimeError> {
        let gateway = self
            .public_gateways()
            .into_iter()
            .find(|gateway| gateway.id == runtime.gateway_id)
            .ok_or_else(|| RuntimeError::not_found("网关", &runtime.gateway_id))?;
        let mut input = self.next_turn_defaults(runtime, agent, head)?;
        input.providers = gateway.providers;
        input.same_account_model_keys = self.same_account_model_keys(runtime);
        input.routes = gateway.routes;
        input.kept = kept;
        Ok(input)
    }

    pub(super) fn next_turn_defaults(
        &self,
        runtime: &RuntimeInstance,
        agent: Option<&CohubAgent>,
        head: Option<&ConversationHead>,
    ) -> Result<NextTurnInput, RuntimeError> {
        let runtime_id = agent.map_or_else(|| runtime.id.clone(), CohubAgent::id);
        let runtime_type = runtime_types()
            .into_iter()
            .find(|kind| kind.id == runtime.type_id);
        Ok(NextTurnInput {
            runtime_id: runtime_id.clone(),
            runtime_type,
            providers: Vec::new(),
            catalog: None,
            known_efforts: None,
            permission_options: None,
            turn_settings: head.map_or_else(Vec::new, |head| {
                head.settings.composer_settings(&runtime_id)
            }),
            conversation_runtime_id: head
                .filter(|head| {
                    velune_application_api::LocalConversation::of(&head.conversation.id).is_none()
                        && self.session.unsubmitted_draft.is_none()
                })
                .map(|head| head.context_runtime_id.clone()),
            same_account_model_keys: Vec::new(),
            model_record_key: head.and_then(|head| head.model_record_key.clone()),
            kept: None,
            runtime_choices: self
                .composer_choices
                .runtimes
                .iter()
                .find(|choice| choice.runtime_id == runtime_id)
                .cloned(),
            agent_permission: if agent.is_some() {
                None
            } else {
                Some(runtime.default_permission()?)
            },
            new_conversation: if agent.is_some() {
                Default::default()
            } else {
                runtime.new_conversation_choice()?
            },
            routes: Vec::new(),
        })
    }
    fn target_identity(
        &self,
        request: &ComposerTargetRequest,
        owner_id: String,
        head: Option<&ConversationHead>,
    ) -> Result<ComposerTargetIdentity, RuntimeError> {
        let context = target_context(request, &owner_id)?;
        let default_runtime_id = match head {
            None => request.runtime_id.clone(),
            Some(head) => {
                let agent = head
                    .settings
                    .latest_runtime_id
                    .as_deref()
                    .and_then(CohubAgent::parse)
                    .filter(|agent| agent.instance_id == head.context_runtime_id);
                match agent {
                    Some(agent) => {
                        self.cohub_inherited_agent(agent, request.conversation_id.as_deref())
                    }
                    None => head.context_runtime_id.clone(),
                }
            }
        };
        Ok(ComposerTargetIdentity {
            owner_id,
            context,
            default_runtime_id,
        })
    }
}

fn target_context(
    request: &ComposerTargetRequest,
    owner_id: &str,
) -> Result<ComposerContextKey, RuntimeError> {
    match &request.conversation_id {
        Some(id) => ComposerContextKey::of_conversation(Some(owner_id.to_owned()), id.clone())
            .ok_or_else(|| RuntimeError::invalid("侧聊使用自己的临时执行选择")),
        None => Ok(ComposerContextKey::NewConversation),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_application_api::TurnChoice;
    use velune_test_support::TempRoot;

    #[test]
    fn a_new_composer_validates_managed_effort_without_starting_the_native_catalog() {
        let root = TempRoot::new("managed-composer-effort");
        let mut app = crate::Application::open(crate::Options {
            home_directory: root.to_path_buf(),
            resources_directory: root.to_path_buf(),
        })
        .unwrap();
        let core = &mut app.runtime;
        let runtime = RuntimeInstance {
            enabled: true,
            id: "synthetic".into(),
            name: "Synthetic".into(),
            type_id: RuntimeKind::Codex166,
            gateway_id: "synthetic".into(),
            settings: Default::default(),
        };
        core.runtime_instances = vec![runtime.clone()];
        core.gateways = vec![GatewayConfig {
            id: "synthetic".into(),
            name: "Synthetic".into(),
            routes: Vec::new(),
            providers: vec![crate::config::ProviderDefinition {
                enabled: true,
                id: "provider".into(),
                name: "Synthetic".into(),
                protocol: Protocol::Responses,
                endpoint: "http://127.0.0.1:1/v1".into(),
                execution_backend: crate::config::ExecutionBackend::Http,
                request_profile: crate::config::RequestProfile::Native,
                codex_client_version: None,
                quota_source: crate::config::ProviderQuotaSource::None,
                authentication: Default::default(),
                quota_authentication: Default::default(),
                billing: Default::default(),
                budget: None,
                quota_limits: Vec::new(),
                models: vec![ProviderModel {
                    record_key: "managed".into(),
                    provider_model_id: "synthetic".into(),
                    nickname: String::new(),
                    icon: None,
                    context_window: None,
                    max_output_tokens: None,
                    reasoning_levels: Some(vec!["high".into()]),
                    request_parameters: None,
                    pi_projection: None,
                }],
            }],
        }];
        let request = ComposerTargetRequest {
            runtime_id: runtime.id.clone(),
            conversation_id: None,
        };
        for effort in ["high", "low"] {
            let mut choices = ComposerTargetChoices {
                choice_edited: true,
                ..Default::default()
            };
            let choice = TurnChoice {
                model: Some(ModelSelection::Managed {
                    model_record_key: "managed".into(),
                }),
                effort: Some(effort.into()),
                permission_mode: None,
            };
            choices
                .choices
                .push(velune_application_api::ComposerRuntimeChoice {
                    owner_id: "owner".into(),
                    runtime_id: runtime.id.clone(),
                    choice,
                });
            let basis = core
                .composer_target_basis(request.clone(), "owner".into(), Some(choices.clone()))
                .unwrap();
            assert!(basis.input.catalog.is_none());
            let next = velune_application_api::resolve_composer_target_basis(basis, choices, None)
                .unwrap();
            assert_eq!(next.effective_effort.as_deref(), Some(effort));
            assert_eq!(next.can_start, effort == "high");
            assert_eq!(next.chosen_effort_unavailable, effort == "low");
        }
    }
}
