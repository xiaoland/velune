use super::*;

#[derive(Clone)]
struct ExplicitChoice {
    selection: Option<ModelSelection>,
    ignore_daily_limit: bool,
    effort: Option<String>,
    permission_mode: Option<String>,
}

impl ExplicitChoice {
    fn from_turn(selection: Option<&ModelSelection>, turn: &crate::ComposedTurn) -> Self {
        Self {
            selection: selection.cloned(),
            effort: turn.effort.clone(),
            ignore_daily_limit: turn.ignore_daily_limit,
            permission_mode: turn.permission_mode.clone(),
        }
    }
}

#[derive(Clone)]
pub(in crate::local) struct TurnOptions {
    runtime: RuntimeInstance,
    selection: Option<ModelSelection>,
    effort: Option<String>,
    permission_mode: Option<String>,
    cohub_agent: Option<CohubAgent>,
    cohub_space: Option<String>,
    // Keep submitted values for revalidation after asynchronous handoff work.
    intent: ExplicitChoice,
    purpose: TurnPurpose,
}

impl TurnOptions {
    pub(in crate::local) fn ignore_daily_for(&self) -> Option<&str> {
        match self.selection() {
            Some(ModelSelection::Managed { model_record_key })
                if self.intent.ignore_daily_limit =>
            {
                Some(model_record_key)
            }
            _ => None,
        }
    }
    pub(in crate::local) fn runtime(&self) -> &RuntimeInstance {
        &self.runtime
    }
    pub(in crate::local) fn selection(&self) -> Option<&ModelSelection> {
        self.selection.as_ref()
    }
    pub(in crate::local) fn explicitly_selected_model(&self) -> bool {
        self.intent.selection.is_some()
    }
    pub(in crate::local) fn effort(&self) -> Option<&str> {
        self.effort.as_deref()
    }
    pub(in crate::local) fn permission_mode(&self) -> Option<&str> {
        self.permission_mode.as_deref()
    }
    pub(in crate::local) fn cohub_agent(&self) -> Option<&CohubAgent> {
        self.cohub_agent.as_ref()
    }
    pub(in crate::local) fn cohub_space(&self) -> Option<&str> {
        self.cohub_space.as_deref()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::local) enum TurnPurpose {
    Start,
    QueuePreview,
    // The shutdown record captures the interrupted turn’s actual choices, including native defaults.
    Restart,
    Edit,
}

impl CoreRuntime {
    pub(in crate::local) fn resolve_turn_request(
        &self,
        target_runtime_id: &str,
        conversation_id: &str,
        selection: Option<&ModelSelection>,
        turn: &crate::ComposedTurn,
    ) -> Result<TurnOptions, RuntimeError> {
        self.resolve_turn_request_for(
            target_runtime_id,
            conversation_id,
            selection,
            turn,
            TurnPurpose::Start,
        )
    }

    pub(in crate::local) fn resolve_turn_request_for(
        &self,
        target_runtime_id: &str,
        conversation_id: &str,
        selection: Option<&ModelSelection>,
        turn: &crate::ComposedTurn,
        purpose: TurnPurpose,
    ) -> Result<TurnOptions, RuntimeError> {
        let (runtime, agent) = self
            .resolve_runtime_address(target_runtime_id)
            .require_available()?
            .into_execution();
        let runtime = runtime.instance().clone();
        self.resolve_sending_choice(
            &runtime,
            agent,
            conversation_id,
            ExplicitChoice::from_turn(selection, turn),
            purpose,
        )
    }

    pub(in crate::local) fn refresh_turn_options(
        &self,
        options: &TurnOptions,
        conversation_id: &str,
    ) -> Result<TurnOptions, RuntimeError> {
        let agent_id = options.cohub_agent().map(CohubAgent::id);
        let id = agent_id.as_deref().unwrap_or(&options.runtime().id);
        let (runtime, agent) = self
            .resolve_runtime_address(id)
            .require_available()?
            .into_execution();
        let runtime = runtime.instance().clone();
        self.resolve_sending_choice(
            &runtime,
            agent,
            conversation_id,
            options.intent.clone(),
            options.purpose,
        )
    }

    pub(in crate::local) fn resolve_sending_options(
        &self,
        runtime: &RuntimeInstance,
        agent: Option<CohubAgent>,
        conversation_id: &str,
        selection: Option<&ModelSelection>,
        turn: &crate::ComposedTurn,
    ) -> Result<TurnOptions, RuntimeError> {
        self.resolve_sending_choice(
            runtime,
            agent,
            conversation_id,
            ExplicitChoice::from_turn(selection, turn),
            TurnPurpose::Start,
        )
    }

    fn resolve_sending_choice(
        &self,
        runtime: &RuntimeInstance,
        agent: Option<CohubAgent>,
        conversation_id: &str,
        intent: ExplicitChoice,
        purpose: TurnPurpose,
    ) -> Result<TurnOptions, RuntimeError> {
        self.resolve_runtime_execution(runtime)?;
        let target_id = agent
            .as_ref()
            .map_or_else(|| runtime.id.clone(), CohubAgent::id);
        let selection = if purpose != TurnPurpose::Restart {
            let mapped = match intent.selection.as_ref() {
                Some(selected) => self.codex_same_account_selection(
                    runtime,
                    conversation_id,
                    selected,
                    purpose == TurnPurpose::QueuePreview,
                )?,
                None => None,
            };
            if mapped.is_some() {
                self.validate_model_selection(runtime, intent.selection.as_ref())?;
            }
            self.following_model_selection(
                &target_id,
                conversation_id,
                mapped.as_ref().or(intent.selection.as_ref()),
            )?
        } else {
            intent.selection.clone()
        };
        let cohub_space = match agent.as_ref() {
            Some(agent) => {
                match self.resolve_cohub_agent_space(runtime, agent, Some(conversation_id), None) {
                    Ok(space) => Some(space),
                    Err(RuntimeError::Contract(failure))
                        if failure.code == "cohub_capabilities_space_unobserved" =>
                    {
                        None
                    }
                    Err(error) => return Err(error),
                }
            }
            None => None,
        };
        let mut choice = velune_application_api::TurnChoice {
            model: selection,
            effort: intent.effort.clone(),
            permission_mode: intent.permission_mode.clone(),
        };
        let mut inherited_effort = None;
        if purpose != TurnPurpose::Restart {
            let head = self
                .conversation_head()
                .filter(|head| head.conversation.id == conversation_id);
            let mut defaults = self.next_turn_defaults(runtime, agent.as_ref(), head.as_ref())?;
            let unsubmitted = std::iter::once(&self.session)
                .chain(&self.parked)
                .filter_map(|session| session.unsubmitted_draft.as_ref())
                .any(|draft| {
                    draft.public_id == conversation_id || draft.native_id == conversation_id
                });
            if !unsubmitted
                && velune_application_api::LocalConversation::of(conversation_id).is_none()
                && (head.is_none()
                    || defaults.conversation_runtime_id.as_deref()
                        == Some(defaults.runtime_id.as_str()))
            {
                defaults.follow_conversation_settings();
            }
            let continuing = !unsubmitted
                && velune_application_api::LocalConversation::of(conversation_id).is_none()
                && head
                    .as_ref()
                    .is_some_and(|head| head.context_runtime_id == target_id);
            if continuing
                && intent.effort.is_none()
                && !runtime.type_id.uses_acp_client()
                && !(runtime.type_id == RuntimeKind::Cohub && choice.model.is_none())
            {
                inherited_effort = defaults
                    .turn_settings
                    .iter()
                    .rev()
                    .find(|turn| turn.runtime_id.as_deref() == Some(target_id.as_str()))
                    .filter(|turn| {
                        intent.selection.is_none() || turn.model_selection == choice.model
                    })
                    .and_then(|turn| turn.effort.clone())
                    .filter(|effort| accepts_effort(runtime.type_id, effort));
            }
            defaults.kept = Some(choice);
            choice = defaults.configured_choice();
            if runtime.type_id == RuntimeKind::Cohub
                && agent.is_none()
                && intent.permission_mode.is_none()
            {
                choice.permission_mode = None;
            }
        }
        let selection = choice.model.as_ref();
        if intent.ignore_daily_limit && !matches!(selection, Some(ModelSelection::Managed { .. })) {
            return Err(RuntimeError::invalid("仅托管模型和模型路由可忽略每日上限"));
        }
        let explicit_mode = choice.permission_mode.as_deref();
        self.validate_permission_in_space(
            runtime,
            agent.as_ref(),
            cohub_space.as_deref(),
            explicit_mode,
        )?;
        self.validate_model_selection(runtime, selection)?;
        if let (Some(agent), Some(selected)) = (&agent, selection) {
            let current = self
                .conversation_head()
                .filter(|head| head.conversation.id == conversation_id)
                .and_then(|head| {
                    head.settings
                        .latest(&agent.id())
                        .and_then(|settings| settings.model_selection.clone())
                });
            if current.as_ref() != Some(selected)
                && self
                    .observed_model_catalog(runtime, cohub_space.clone(), Some(agent.clone()), None)
                    .is_some_and(|observed| {
                        observed.fresh_models().is_some_and(|models| {
                            !models.iter().any(|model| &model.selection == selected)
                        })
                    })
            {
                return Err(RuntimeError::invalid_message(format!(
                    "Cohub Space「{}」未提供所选代理的模型，请刷新目录并重新选择模型",
                    cohub_space.as_deref().unwrap_or_default().escape_debug(),
                )));
            }
        }
        let permission_mode = choice.permission_mode.clone();
        let effort = if inherited_effort.is_some() {
            inherited_effort
        } else {
            self.resolve_target_effort(
                runtime,
                agent.as_ref(),
                conversation_id,
                selection,
                choice.effort.as_deref(),
            )?
        };
        Ok(TurnOptions {
            runtime: runtime.clone(),
            selection: selection.cloned(),
            effort,
            permission_mode,
            cohub_agent: agent,
            cohub_space,
            intent,
            purpose,
        })
    }

    pub(in crate::local) fn resolve_resume_options(
        &self,
        runtime: &RuntimeInstance,
        conversation_id: &str,
        selection: Option<&ModelSelection>,
        effort: Option<String>,
        permission_mode: Option<String>,
        purpose: TurnPurpose,
    ) -> Result<TurnOptions, RuntimeError> {
        self.resolve_sending_choice(
            runtime,
            None,
            conversation_id,
            ExplicitChoice {
                selection: selection.cloned(),
                effort,
                ignore_daily_limit: false,
                permission_mode,
            },
            purpose,
        )
    }

    pub(in crate::local) fn resolve_edit_prompt_options(
        &self,
        runtime: &RuntimeInstance,
        selection: Option<&ModelSelection>,
        effort: Option<&str>,
        permission_mode: Option<&str>,
        ignore_daily_limit: bool,
    ) -> Result<TurnOptions, RuntimeError> {
        self.resolve_sending_choice(
            runtime,
            None,
            self.session.conversation_id().unwrap_or_default(),
            ExplicitChoice {
                selection: selection.cloned(),
                ignore_daily_limit,
                effort: effort.map(str::to_owned),
                permission_mode: permission_mode.map(str::to_owned),
            },
            TurnPurpose::Edit,
        )
    }
}
