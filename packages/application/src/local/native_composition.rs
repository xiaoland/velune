use super::*;
use velune_agent_runtime::native::SessionAgent;
pub(super) fn fork_failure(error: velune_agent_runtime::native::Error) -> RuntimeError {
    let mut failure = crate::Failure::new(
        RuntimeError::native_class(&error),
        format!("会话分叉：{error}"),
    );
    failure.code = error.code().into();
    RuntimeError::from(failure)
}

impl CoreRuntime {
    pub(super) fn interaction_is_visible(
        &self,
        conversation_id: &str,
        interaction: &crate::conversation::RuntimeInteraction,
    ) -> bool {
        !self
            .organization
            .conversations
            .iter()
            .find(|marks| marks.conversation_id == conversation_id)
            .is_some_and(|marks| marks.resolved_async_questions.contains(&interaction.id))
    }
    pub(super) fn retry_async_question_marks(&mut self) {
        if self
            .async_question_marks_retry_at
            .is_some_and(|at| std::time::Instant::now() >= at)
        {
            self.async_question_marks_retry_at = match self
                .repository
                .store_conversation_organization(&self.organization)
            {
                Ok(()) => None,
                Err(error) => {
                    tracing::warn!(event="async_question_marks_store_failed", %error);
                    Some(std::time::Instant::now() + std::time::Duration::from_secs(5))
                }
            };
        }
    }
    pub(super) fn native_injection(
        runtime: &RuntimeInstance,
        gateway: &execution::GatewayExecution,
        key: &str,
    ) -> Result<GatewayInjection, RuntimeError> {
        let resolved = gateway
            .config()
            .resolve_dispatch(key)
            .map_err(|error| RuntimeError::invalid(error))?;
        let provider = resolved.provider();
        let model = resolved.model();
        let ingress = crate::config::runtime_ingress(runtime.type_id, &provider.protocol)
            .ok_or_else(|| RuntimeError::invalid("不支持的运行时版本类型"))?;
        let protocol = match &ingress {
            Protocol::ChatCompletions => "openai-completions",
            Protocol::Responses => "openai-responses",
            Protocol::Messages => "anthropic-messages",
            Protocol::Gemini => return Err(RuntimeError::invalid("专用适配器不使用 Gemini 入口")),
        };
        let endpoint = gateway.endpoint();
        Ok(GatewayInjection {
            endpoint: if ingress == Protocol::Messages {
                endpoint
                    .strip_suffix("/v1")
                    .expect("gateway base path")
                    .into()
            } else {
                endpoint.into()
            },
            token: gateway.runner().token().into(),
            model_alias: model.provider_model_id.clone(),
            protocol: protocol.into(),
            context_window: model.context_window,
            max_output_tokens: model.max_output_tokens,
            reasoning_levels: model.reasoning_levels.clone(),
        })
    }
    pub(super) fn native_aliases(
        &self,
        runtime: &RuntimeInstance,
        key: &str,
    ) -> Result<BTreeMap<String, String>, RuntimeError> {
        let gateway = self
            .gateways
            .iter()
            .find(|g| g.id == runtime.gateway_id)
            .ok_or_else(|| RuntimeError::not_found("网关", &runtime.gateway_id))?;
        let model = gateway
            .resolve_dispatch(key)
            .map_err(|error| RuntimeError::invalid(error))?
            .model();
        let mut aliases = BTreeMap::from([(model.provider_model_id.clone(), key.into())]);
        for template in self.enabled_subagents(runtime) {
            let Some(crate::SubagentModel::Native(id)) = template.content.subagent_model() else {
                continue;
            };
            let mut matching = gateway
                .providers
                .iter()
                .flat_map(|provider| &provider.models)
                .filter(|model| model.provider_model_id == id);
            if let (Some(model), None) = (matching.next(), matching.next()) {
                aliases
                    .entry(id.to_owned())
                    .or_insert_with(|| model.record_key.clone());
            }
        }
        Ok(aliases)
    }

    fn enabled_subagents(&self, runtime: &RuntimeInstance) -> Vec<&crate::ResourceTemplate> {
        self.resource_bindings
            .iter()
            .filter(|binding| binding.runtime_id == runtime.id)
            .filter_map(|binding| {
                self.resource_templates
                    .iter()
                    .find(|template| template.id == binding.template_id)
            })
            .filter(|template| template.content.subagent_model().is_some())
            .collect()
    }

    pub(super) fn turn_subagents(&self, runtime: &RuntimeInstance) -> Vec<SessionAgent> {
        let Some(gateway) = self.gateways.iter().find(|g| g.id == runtime.gateway_id) else {
            return Vec::new();
        };
        self.enabled_subagents(runtime)
            .into_iter()
            .filter_map(|template| {
                let crate::ResourceTemplateContent::Subagent {
                    description,
                    instructions,
                    velune_model: Some(key),
                    tools,
                    effort,
                    skills,
                    ..
                } = &template.content
                else {
                    return None;
                };
                gateway
                    .providers
                    .iter()
                    .flat_map(|provider| &provider.models)
                    .any(|model| &model.record_key == key)
                    .then(|| SessionAgent {
                        name: template.name.clone(),
                        description: description.clone(),
                        instructions: instructions.clone(),
                        model: Some(format!("velune/model/{key}")),
                        effort: effort.clone(),
                        tools: tools.clone(),
                        skills: skills.clone(),
                    })
            })
            .collect()
    }
    pub(super) fn active_instance(&self) -> Result<&RuntimeInstance, RuntimeError> {
        self.session_instance(&self.session)
    }
    pub(super) fn session_instance<'a>(
        &'a self,
        session: &'a session::Session,
    ) -> Result<&'a RuntimeInstance, RuntimeError> {
        if let Some(configuration) = session.execution() {
            return Ok(&configuration.runtime);
        }
        match &session.active_state {
            ActiveState::History(snapshot) => self
                .resolve_runtime_address(&snapshot.conversation.runtime_id)
                .configured_instance(),
            _ => Err(RuntimeError::invalid("当前会话没有可用的执行运行时")),
        }
    }
    pub(super) fn history_config(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<HistoryConfig, RuntimeError> {
        let (context, preparation) = self.execution_preparation(runtime)?;
        let config = self.history_configuration_at(runtime, context)?;
        self.prepare_captured_execution(preparation)?;
        Ok(config)
    }

    pub(super) fn history_configuration(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<HistoryConfig, RuntimeError> {
        self.history_configuration_at(runtime, self.reader_execution_context(runtime)?)
    }

    pub(super) fn history_configuration_at(
        &self,
        runtime: &RuntimeInstance,
        context: runtime_execution::ExecutionContext,
    ) -> Result<HistoryConfig, RuntimeError> {
        let resolved = if runtime.type_id == RuntimeKind::ClaudeCode {
            std::borrow::Cow::Borrowed(runtime)
        } else {
            self.checked_runtime(runtime)?
        };
        let sessions = match runtime.type_id {
            RuntimeKind::ClaudeCode => "projects",
            RuntimeKind::Codex166 | RuntimeKind::DeepSeek => "sessions",
            RuntimeKind::Pi | RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::Cohub => {
                return Err(RuntimeError::invalid(
                    "此类运行时不提供可读取的原生会话历史",
                ));
            }
        };
        let home = context.agent_dir;
        let root = context.target.join_path(&home, Path::new(sessions));
        Ok(HistoryConfig {
            kind: runtime.type_id,
            binary: if runtime.type_id == RuntimeKind::ClaudeCode {
                setting_path_optional(runtime, "binary").unwrap_or_default()
            } else {
                setting_path(&resolved, "binary")?
            },
            node_binary: setting_path_optional(&resolved, "nodeBinary").unwrap_or_default(),
            resources_directory: context.resources,
            execution: context.target,
            environment_settings: context.environment_settings,
            os_home: context.os_home,
            root,
            home,
        })
    }
    pub(super) fn native_create(
        &mut self,
        cwd: Option<&Path>,
        key: &str,
        project: Option<
            &velune_agent_runtime::creation::Retained<
                velune_agent_runtime::projects::NativeProject,
            >,
        >,
    ) -> Result<(), RuntimeError> {
        let runtime = self.active_instance()?.clone();
        let side_context = self.session.side.as_ref().map(|side| side.context.clone());
        let reference_context = self.session.reference_context.take();
        if let ActiveState::Native(session) = &mut self.session.active_state {
            if let Some(context) = side_context {
                session
                    .create_side_context(cwd, &runtime.id, &context)
                    .map_err(|error| RuntimeError::context("侧聊上下文创建", error))?;
            } else {
                if let Some(context) = reference_context {
                    session
                        .reference_context(context)
                        .map_err(|error| RuntimeError::context("编辑引用上下文", error))?;
                }
                match project {
                    Some(project) => session.create_in_project(cwd, &runtime.id, project),
                    None => session.create(cwd, &runtime.id),
                }
                .map_err(|error| RuntimeError::context("会话创建失败", error))?;
            }
        }
        if runtime.type_id == RuntimeKind::DeepSeek {
            let id = self
                .current_snapshot()
                .expect("created native session")
                .conversation
                .id;
            let conversation = self
                .conversation_summary(&runtime, &id)?
                .ok_or_else(|| RuntimeError::invalid("新建会话的原生元数据不可用"))?;
            if let ActiveState::Native(session) = &mut self.session.active_state {
                session.set_conversation(conversation.into_retained()?);
            }
        }
        self.session.model_record_key = Some(key.into());
        Ok(())
    }
    pub(super) fn native_resume(
        &mut self,
        snapshot: &velune_agent_runtime::creation::Retained<
            crate::conversation::ConversationSnapshot,
        >,
        key: &str,
    ) -> Result<(), RuntimeError> {
        let runtime = self.active_instance()?.clone();
        let native_id = snapshot
            .conversation
            .id
            .strip_prefix(&format!("{}:", runtime.id))
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                RuntimeError::invalid_conversation_id(&snapshot.conversation.id, &runtime.id)
            })?;
        let cwd = snapshot.conversation.cwd.as_deref().map(PathBuf::from);
        let side = self.session.side.is_some();
        if let ActiveState::Native(session) = &mut self.session.active_state {
            if side {
                session
                    .open_side(native_id, cwd.as_deref(), &runtime.id)
                    .map_err(|error| RuntimeError::context("侧聊打开失败", error))?;
            } else {
                let continuity =
                    velune_agent_runtime::native::NativeResumeContext::from_snapshot(snapshot);
                telemetry::observe(self.telemetry.as_ref(), "harness.resume", || {
                    session.open(native_id, cwd.as_deref(), &runtime.id, continuity)
                })
                .map_err(|error| {
                    if error.code() == "control_held_elsewhere" {
                        let mut failure = crate::Failure::new(
                            crate::FailureClass::Busy,
                            "另一个客户端正在控制此会话；草稿已保留，未自动重发",
                        );
                        failure.code = error.code().into();
                        RuntimeError::from(failure)
                    } else {
                        RuntimeError::context("会话恢复失败", error)
                    }
                })?;
            }
        }
        self.session.model_record_key = Some(key.into());
        Ok(())
    }
    pub(crate) fn reply_runtime_interaction(
        &mut self,
        runtime_id: &str,
        id: &str,
        reply: velune_conversation::RuntimeInteractionReply,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        self.ensure_active(runtime_id)?;
        if let Some(snapshot) = self.submission_context()
            && let Some(interaction) = snapshot
                .pending_interactions
                .iter()
                .find(|interaction| interaction.id == id)
            && let velune_conversation::InteractionKind::AsyncUserInput {
                questions,
                delivery: velune_conversation::AsyncQuestionDelivery::ConversationInput,
            } = &interaction.kind
        {
            if self.async_question_answer_pending(id) {
                return Err(RuntimeError::busy());
            }
            let text = async_answer_text(id, questions, &reply)?;
            let admission = Self::submission_admission(&self.session, &snapshot);
            let mut accepted_error = None;
            if let Some(text) = text {
                let running = self.turn_running();
                let dispatched = if running && admission.can_steer && !self.session.compacting {
                    self.steer_turn(
                        &crate::ComposedTurn {
                            text,
                            effort: None,
                            permission_mode: None,
                            attachments: Vec::new(),
                            ignore_daily_limit: false,
                        },
                        None,
                        None,
                    )
                } else {
                    let queued = running || self.session.compacting;
                    if queued && !admission.offer_queue {
                        return Err(RuntimeError::invalid("当前会话暂时不能接收回答"));
                    }
                    let request = async_turn_request(&snapshot, text);
                    if queued {
                        self.send_queue(
                            &request.conversation_id,
                            crate::SendQueueOperation::Add {
                                source_runtime_id: request.source_runtime_id,
                                target_runtime_id: request.runtime_id,
                                selection: request.selection,
                                turn: request.turn,
                            },
                        )
                    } else {
                        self.send_question_turn(request)
                    }
                };
                if self.defer_async_question_mark(&snapshot.conversation.id, id) {
                    return dispatched;
                }
                if let Err(error) = dispatched {
                    if !error.delivery_accepted() {
                        return Err(error);
                    }
                    accepted_error = Some(error);
                }
            }
            self.mark_async_question_resolved(&snapshot.conversation.id, id)
                .map_err(|error| {
                    RuntimeError::operation_completed(RuntimeError::context(
                        "回答已处理，但无法保存问题卡片状态，请勿重复发送",
                        error,
                    ))
                })?;
            if let Some(error) = accepted_error {
                return Err(error);
            }
            return self.snapshot_result();
        }
        if self.try_start_pi_control(Some((id, reply.clone())), false)? {
            return self.snapshot_result();
        }
        if self.start_native_control(velune_agent_runtime::native::CodexCommand::Reply {
            interaction_id: id.to_owned(),
            reply: reply.clone(),
        })? {
            return self.snapshot_result();
        }
        let id = id.to_owned();
        self.start_live_operation(LiveOperation::Reply, move |state| {
            state
                .live_mut()
                .ok_or_else(|| RuntimeError::invalid("此运行时没有待回复的请求"))?
                .reply(&id, reply)
                .map_err(|error| {
                    RuntimeError::runtime_operation(
                        "运行时请求回复失败；请求可能已取消或所属会话已改变",
                        error,
                    )
                })
        })?;
        if !matches!(self.session.active_state, ActiveState::Pending(_)) {
            self.drain_runtime()?;
        }
        self.snapshot_result()
    }

    pub(super) fn mark_async_question_resolved(
        &mut self,
        conversation_id: &str,
        id: &str,
    ) -> Result<(), RuntimeError> {
        let mut next = self.organization.clone();
        let index = next
            .conversations
            .iter()
            .position(|marks| marks.conversation_id == conversation_id)
            .unwrap_or_else(|| {
                next.conversations.push(crate::config::ConversationMarks {
                    conversation_id: conversation_id.to_owned(),
                    ..Default::default()
                });
                next.conversations.len() - 1
            });
        if !next.conversations[index]
            .resolved_async_questions
            .iter()
            .any(|known| known == id)
        {
            next.conversations[index]
                .resolved_async_questions
                .push(id.to_owned());
        }
        let stored = self.repository.store_conversation_organization(&next);
        self.replace_organization(next);
        self.async_question_marks_retry_at = stored
            .as_ref()
            .err()
            .map(|_| std::time::Instant::now() + std::time::Duration::from_secs(5));
        stored
    }
}

pub(super) fn async_turn_request(snapshot: &ConversationHead, text: String) -> TurnRequest {
    let settings = snapshot.settings.latest(&snapshot.context_runtime_id);
    TurnRequest {
        submission_id: None,
        cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
        source_runtime_id: snapshot.conversation.runtime_id.clone(),
        conversation_id: snapshot.conversation.id.clone(),
        runtime_id: snapshot.context_runtime_id.clone(),
        selection: None,
        turn: crate::ComposedTurn {
            ignore_daily_limit: false,
            text,
            effort: None,
            permission_mode: settings.and_then(|settings| settings.permission_mode.clone()),
            attachments: Vec::new(),
        },
    }
}

fn async_answer_text(
    interaction_id: &str,
    questions: &[velune_conversation::InteractionQuestion],
    reply: &velune_conversation::RuntimeInteractionReply,
) -> Result<Option<String>, RuntimeError> {
    use velune_conversation::RuntimeInteractionReply;
    match reply {
        RuntimeInteractionReply::Cancel => Ok(None),
        RuntimeInteractionReply::Answers { answers } => {
            if answers.len() != questions.len() {
                return Err(RuntimeError::invalid("请回答所有问题"));
            }
            let mut matched = Vec::new();
            for question in questions {
                let matching = answers
                    .iter()
                    .filter(|answer| answer.question_id == question.id)
                    .collect::<Vec<_>>();
                if matching.len() != 1 {
                    return Err(RuntimeError::invalid("答案与当前问题不匹配或为空"));
                }
                if matching[0].values.is_empty()
                    || matching[0]
                        .values
                        .iter()
                        .any(|value| value.trim().is_empty())
                {
                    return Err(RuntimeError::rejected_input(
                        "答案",
                        "答案与当前问题不匹配或为空",
                    ));
                }
                matched.push((
                    question.id.as_str(),
                    question.text.as_str(),
                    matching[0].values.join("、"),
                ));
            }
            velune_agent_runtime::native::codex_question_reply(interaction_id, &matched)
                .map(Some)
                .ok_or_else(|| RuntimeError::invalid("此问题不能以会话消息回答"))
        }
        _ => Err(RuntimeError::invalid("此请求需要用户输入答案")),
    }
}

#[cfg(test)]
mod async_question_tests {
    use super::*;
    use velune_conversation::{InteractionAnswer, InteractionQuestion, RuntimeInteractionReply};
    #[test]
    fn answers_preserve_freeform_text_and_reject_partial_or_duplicate_questions() {
        let questions = vec![
            InteractionQuestion {
                id: "0".into(),
                text: "Choose".into(),
                options: vec![],
                secret: false,
                default_text: None,
                multiline: false,
                allow_other: true,
                multiple: false,
            },
            InteractionQuestion {
                id: "1".into(),
                text: "Details".into(),
                options: vec![],
                secret: false,
                default_text: None,
                multiline: false,
                allow_other: true,
                multiple: false,
            },
        ];
        let answer = |id: &str, value: &str| InteractionAnswer {
            question_id: id.into(),
            values: vec![value.into()],
        };
        let reply = RuntimeInteractionReply::Answers {
            answers: vec![answer("0", "A"), answer("1", "my own answer")],
        };
        let text = async_answer_text("codex-async:ask", &questions, &reply)
            .unwrap()
            .unwrap();
        assert!(
            text.contains(r#"[\"request_user_input_async\",\"ask\",1]"#),
            "{text}"
        );
        assert_eq!(
            velune_agent_runtime::native::codex_question_reply_text(&text).unwrap(),
            "Choose\n回答：A\n\nDetails\n回答：my own answer"
        );
        assert!(
            async_answer_text(
                "codex-async:ask",
                &questions,
                &RuntimeInteractionReply::Answers {
                    answers: vec![answer("0", "A")]
                }
            )
            .is_err()
        );
        assert!(
            async_answer_text(
                "codex-async:ask",
                &questions,
                &RuntimeInteractionReply::Answers {
                    answers: vec![answer("0", "A"), answer("0", "B")]
                }
            )
            .is_err()
        );
        assert_eq!(
            async_answer_text(
                "codex-async:ask",
                &questions,
                &RuntimeInteractionReply::Cancel
            )
            .unwrap(),
            None
        );
    }
}

#[cfg(all(test, unix))]
#[path = "native_composition/question_tests.rs"]
mod question_delivery_tests;
