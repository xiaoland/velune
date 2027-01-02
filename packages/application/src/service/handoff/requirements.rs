use super::*;

const REQUIREMENT_RESULT_RETENTION: Duration = Duration::from_secs(180);

pub(in crate::service) struct HandoffRequirementsRequest {
    pub(in crate::service) view: ClientViewId,
    pub(in crate::service) context: Option<ExecutionContext>,
    pub(in crate::service) source_runtime_id: String,
    pub(in crate::service) conversation_id: String,
    pub(in crate::service) target_runtime_id: String,
    pub(in crate::service) request_id: Option<String>,
    pub(in crate::service) reply: CommandReply,
    pub(in crate::service) completion: mpsc::Sender<Job>,
}

pub(in crate::service) struct HandoffRequirementFacts {
    pub(in crate::service) required: bool,
    pub(in crate::service) source_provider_id: Option<String>,
    pub(in crate::service) source_model_id: Option<String>,
    pub(in crate::service) default_model_issue: Option<String>,
}

pub(in crate::service) fn read_handoff_requirement_facts(
    history: &velune_agent_runtime::history::HistoryConfig,
    _native: &velune_agent_runtime::native::NativeConfig,
    native_id: &str,
) -> Result<Retained<HandoffRequirementFacts>, (String, String)> {
    let required =
        velune_agent_runtime::history::codex_requires_portable_summary(history, native_id)
            .map_err(|error| (error.code().to_owned(), error.to_string()))?;
    if !required {
        return Ok(Retained::from_parts(
            HandoffRequirementFacts {
                required: false,
                source_provider_id: None,
                source_model_id: None,
                default_model_issue: None,
            },
            DataRetention::default(),
        ));
    }
    let source = velune_agent_runtime::history::codex_thread_model(history, native_id)
        .map_err(|error| (error.code().to_owned(), error.to_string()))?;
    Ok(source.map(
        |(source_model_id, source_provider_id)| HandoffRequirementFacts {
            required: true,
            source_provider_id: Some(source_provider_id),
            source_model_id: Some(source_model_id),
            default_model_issue: None,
        },
    ))
}

pub(in crate::service) struct HandoffRequirementEntry {
    pub(in crate::service) source_runtime_id: String,
    pub(in crate::service) conversation_id: String,
    pub(in crate::service) target_runtime_id: String,
    pub(in crate::service) status: velune_application_api::HandoffRequirements,
    pub(in crate::service) expires: Instant,
    pub(in crate::service) source: Option<crate::local::handoff_summary::HandoffRequirementSource>,
    pub(in crate::service) facts: Option<Arc<Retained<HandoffRequirementFacts>>>,
}

#[derive(Default)]
pub(super) struct RequirementReads {
    entries: BTreeMap<String, HandoffRequirementEntry>,
    pending: BTreeMap<u64, String>,
}

impl RequirementReads {
    pub(super) fn get(&self, request_id: &str) -> Option<&HandoffRequirementEntry> {
        self.entries.get(request_id)
    }

    pub(super) fn latest_summary(
        &self,
        source_runtime_id: &str,
        conversation_id: &str,
        target_runtime_id: &str,
        now: Instant,
    ) -> Option<String> {
        latest_summary_requirement_id(
            &self.entries,
            source_runtime_id,
            conversation_id,
            target_runtime_id,
            now,
        )
    }
}

pub(super) fn latest_summary_requirement_id(
    entries: &BTreeMap<String, HandoffRequirementEntry>,
    source_runtime_id: &str,
    conversation_id: &str,
    target_runtime_id: &str,
    now: Instant,
) -> Option<String> {
    entries
        .iter()
        .filter(|(_, entry)| {
            entry.expires > now
                && entry.source_runtime_id == source_runtime_id
                && entry.conversation_id == conversation_id
                && entry.target_runtime_id == target_runtime_id
                && matches!(
                    entry.status,
                    velune_application_api::HandoffRequirements::PortableSummaryRequired { .. }
                )
        })
        .max_by_key(|(_, entry)| entry.expires)
        .map(|(id, _)| id.clone())
}

impl Owner {
    pub(in crate::service) fn read_handoff_requirements(
        &mut self,
        request: HandoffRequirementsRequest,
    ) {
        let HandoffRequirementsRequest {
            view,
            context,
            source_runtime_id,
            conversation_id,
            target_runtime_id,
            request_id,
            reply,
            completion,
        } = request;
        use velune_application_api::HandoffRequirements as Requirements;
        let remote = context.is_some();
        let now = Instant::now();
        self.handoff.requirements.entries.retain(|_, entry| {
            matches!(entry.status, Requirements::Checking { .. }) || entry.expires > now
        });
        if let Some(request_id) = request_id {
            let status = self
                .handoff
                .requirements
                .entries
                .get(&request_id)
                .filter(|entry| {
                    entry.source_runtime_id == source_runtime_id
                        && entry.conversation_id == conversation_id
                        && entry.target_runtime_id == target_runtime_id
                })
                .map(|entry| {
                    let mut status = entry.status.clone();
                    if let Requirements::PortableSummaryRequired {
                        model_observation, ..
                    } = &mut status
                        && let Some(provider) = entry
                            .facts
                            .as_ref()
                            .and_then(|facts| facts.source_provider_id.as_deref())
                    {
                        if let Ok(observation) = self.application.runtime.serve(
                            Focus::Conversation(conversation_id.clone()),
                            Login::Allows,
                            |core| {
                                core.handoff_summary_observation(
                                    entry
                                        .source
                                        .as_ref()
                                        .map_or(source_runtime_id.as_str(), |source| {
                                            source.physical_runtime_id.as_str()
                                        }),
                                    &conversation_id,
                                    provider,
                                )
                            },
                        ) {
                            *model_observation = observation;
                        }
                    }
                    status
                })
                .unwrap_or_else(|| Requirements::Failed {
                    code: "request_expired".into(),
                    detail: "预检已过期，请重新检查接续条件".into(),
                });
            let result = self.response_for(remote, Response::ReadHandoffRequirements(status));
            let _ = reply.send(result);
            return;
        }

        if let Some((_, entry)) = self.handoff.requirements.entries.iter().find(|(_, entry)| {
            entry.source_runtime_id == source_runtime_id
                && entry.conversation_id == conversation_id
                && entry.target_runtime_id == target_runtime_id
                && matches!(entry.status, Requirements::Checking { .. })
        }) {
            let result = self.response_for(
                remote,
                Response::ReadHandoffRequirements(entry.status.clone()),
            );
            let _ = reply.send(result);
            return;
        }

        let source = self.with_view(&view, remote, |application| {
            application.runtime.serve(
                Focus::Conversation(conversation_id.clone()),
                Login::Allows,
                |core| {
                    core.handoff_requirement_source(
                        &source_runtime_id,
                        &conversation_id,
                        &target_runtime_id,
                    )
                },
            )
        });
        let source = match source {
            Ok(source) => source,
            Err(error) => {
                let status = Requirements::Failed {
                    code: "requirements_unavailable".into(),
                    detail: error.to_string(),
                };
                let result = self.response_for(remote, Response::ReadHandoffRequirements(status));
                let _ = reply.send(result);
                return;
            }
        };
        let Some(source) = source else {
            let result = self.response_for(
                remote,
                Response::ReadHandoffRequirements(Requirements::Ready),
            );
            let _ = reply.send(result);
            return;
        };
        if remote {
            let status = Requirements::Failed {
                code: "portable_summary_unsupported_remote".into(),
                detail: "当前远程控制连接尚不支持跨代理 摘要接续".into(),
            };
            let result = self.response_for(remote, Response::ReadHandoffRequirements(status));
            let _ = reply.send(result);
            return;
        }
        self.sequence = self.sequence.wrapping_add(1);
        let id = self.sequence;
        let request_id = crate::new_record_key();
        let status = Requirements::Checking {
            request_id: request_id.clone(),
        };
        self.handoff.requirements.entries.insert(
            request_id.clone(),
            HandoffRequirementEntry {
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                status,
                expires: now + REQUIREMENT_RESULT_RETENTION,
                source: Some(source.clone()),
                facts: None,
            },
        );
        self.handoff
            .requirements
            .pending
            .insert(id, request_id.clone());
        let job = HistoryJob {
            completion,
            id,
            work: HistoryWork::HandoffRequirements {
                history: source.history,
                native: Box::new(source.native),
                native_id: source.native_id,
            },
            queued_at: now,
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
        };
        if self.history.foreground.send(job).is_err() {
            self.handoff.requirements.pending.remove(&id);
            if let Some(entry) = self.handoff.requirements.entries.get_mut(&request_id) {
                entry.status = Requirements::Failed {
                    code: "history_worker_stopped".into(),
                    detail: "历史读取服务已停止，请重新连接后检查接续条件".into(),
                };
            }
        }
        let status = self
            .handoff
            .requirements
            .entries
            .get(&request_id)
            .map(|entry| entry.status.clone())
            .unwrap_or_else(|| Requirements::Failed {
                code: "requirements_unavailable".into(),
                detail: "接续预检无法启动，请重试".into(),
            });
        let result = self.response_for(remote, Response::ReadHandoffRequirements(status));
        let _ = reply.send(result);
    }

    pub(in crate::service) fn finish_handoff_requirements(
        &mut self,
        id: u64,
        result: Result<Retained<HandoffRequirementFacts>, (String, String)>,
    ) {
        use velune_application_api::HandoffRequirements as Requirements;
        let Some(request_id) = self.handoff.requirements.pending.remove(&id) else {
            return;
        };
        let Some(entry) = self.handoff.requirements.entries.get(&request_id) else {
            return;
        };
        let source_runtime_id = entry.source.as_ref().map_or_else(
            || entry.source_runtime_id.clone(),
            |source| source.physical_runtime_id.clone(),
        );
        let conversation_id = entry.conversation_id.clone();
        let result = result.map(Arc::new);
        let status = match &result {
            Ok(facts) if !facts.required => Requirements::Ready,
            Ok(facts) => match (&facts.source_provider_id, &facts.source_model_id) {
                (Some(provider), Some(model)) => {
                    use crate::local::model_selection::SharedRuntimeCatalog;
                    let read = self
                        .application
                        .runtime
                        .serve(Focus::None, Login::Allows, |core| {
                            core.prepare_shared_runtime_catalog(
                                &source_runtime_id,
                                Some(&conversation_id),
                                None,
                                None,
                                velune_application_api::RuntimeModelReadMode::Automatic,
                            )
                        });
                    if let Ok(
                        SharedRuntimeCatalog::Load(read) | SharedRuntimeCatalog::Refresh(_, read),
                    ) = read
                    {
                        self.queue_runtime_catalog(read, self.owner_sender.clone());
                    }
                    match self.application.runtime.serve(
                        Focus::Conversation(conversation_id.clone()),
                        Login::Allows,
                        |core| {
                            let basis =
                                core.handoff_summary_basis(&source_runtime_id, model, provider);
                            let observation = core
                                .handoff_summary_observation(
                                    &source_runtime_id,
                                    &conversation_id,
                                    provider,
                                )
                                .unwrap_or_default();
                            Ok((basis, observation))
                        },
                    ) {
                        Ok((summary_basis, model_observation)) => {
                            Requirements::PortableSummaryRequired {
                                summary_basis: Box::new(summary_basis),
                                model_observation,
                                default_model_issue: facts.default_model_issue.clone(),
                            }
                        }
                        Err(error) => Requirements::Failed {
                            code: "requirements_unavailable".into(),
                            detail: error.to_string(),
                        },
                    }
                }
                _ => Requirements::Failed {
                    code: "source_model_unavailable".into(),
                    detail: "无法确认来源会话当前模型，请刷新后重试".into(),
                },
            },
            Err((code, detail)) => Requirements::Failed {
                code: code.clone(),
                detail: detail.clone(),
            },
        };
        if let Some(entry) = self.handoff.requirements.entries.get_mut(&request_id) {
            entry.status = status;
            entry.expires = Instant::now() + REQUIREMENT_RESULT_RETENTION;
            entry.facts = result.ok();
        }
    }
}
