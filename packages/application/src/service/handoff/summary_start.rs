use super::*;

const MAX_ACTIVE_SUMMARIES: usize = 2;

impl Owner {
    pub(super) fn validate_handoff_addresses(
        &mut self,
        source_runtime_id: &str,
        conversation_id: &str,
        target_runtime_id: Option<&str>,
    ) -> Result<(), Failure> {
        self.application
            .runtime
            .serve(Focus::None, Login::Allows, |core| {
                core.validate_handoff_addresses(
                    source_runtime_id,
                    conversation_id,
                    target_runtime_id,
                )
            })
            .map_err(Failure::from)
    }

    pub(in crate::service) fn begin_handoff_summary(
        &mut self,
        request: BeginHandoffSummaryRequest,
    ) {
        let BeginHandoffSummaryRequest {
            source_runtime_id,
            conversation_id,
            target_runtime_id,
            summary_model,
            effort,
            remote,
            reply,
            completion,
        } = request;
        use velune_application_api::{HandoffSummaryStart, HandoffSummaryStatus};
        if remote {
            let failure = Failure::new(
                FailureClass::Unsupported,
                "当前远程控制连接尚不支持摘要接续",
            )
            .with_code("portable_summary_unsupported_remote");
            let _ = reply.send(Err(failure));
            return;
        }
        if let Err(error) = self.validate_handoff_addresses(
            &source_runtime_id,
            &conversation_id,
            Some(&target_runtime_id),
        ) {
            let _ = reply.send(Err(error));
            return;
        }
        let requirement_id = self.handoff.requirements.latest_summary(
            &source_runtime_id,
            &conversation_id,
            &target_runtime_id,
            Instant::now(),
        );
        let Some(requirement_id) = requirement_id else {
            let _ = reply.send(Err(Failure::new(
                FailureClass::Stale,
                "接续预检已过期或来源已改变，请重新检查后准备摘要",
            )));
            return;
        };
        if let Some((id, _)) = self.handoff.summary_works.iter().find(|(_, work)| {
            work.requirement_id == requirement_id
                && work.summary_model == summary_model
                && work.effort == effort
                && work.is_retained(Instant::now())
                && matches!(
                    work.status,
                    HandoffSummaryStatus::Running
                        | HandoffSummaryStatus::Cancelling
                        | HandoffSummaryStatus::Ready { .. }
                )
        }) {
            let _ = reply.send(self.response_for(
                remote,
                Response::BeginHandoffSummary(HandoffSummaryStart {
                    work_id: id.clone(),
                }),
            ));
            return;
        }
        let entry = self
            .handoff
            .requirements
            .get(&requirement_id)
            .expect("selected requirement");
        let Some(source) = entry.source.clone() else {
            let _ = reply.send(Err(Failure::new(
                FailureClass::Stale,
                "摘要来源配置已过期，请重新检查接续条件",
            )));
            return;
        };
        let Some(facts) = entry.facts.clone() else {
            let _ = reply.send(Err(Failure::new(
                FailureClass::Stale,
                "摘要来源事实已过期，请重新检查接续条件",
            )));
            return;
        };
        let (Some(source_provider_id), Some(source_model_id)) = (
            facts.source_provider_id.clone(),
            facts.source_model_id.clone(),
        ) else {
            let _ = reply.send(Err(Failure::new(
                FailureClass::Unavailable,
                "无法确认来源模型，请刷新目录后重试",
            )));
            return;
        };
        if summary_model.is_none() && facts.default_model_issue.is_some() {
            let failure = Failure::rejected_input(
                "摘要模型",
                facts.default_model_issue.clone().unwrap_or_default(),
            )
            .with_code("summary_model_required");
            let _ = reply.send(Err(failure));
            return;
        }
        let selected_native = match &summary_model {
            None => None,
            Some(velune_application_api::ModelSelection::Native {
                provider_id: Some(provider),
                model_id,
            }) if provider == &source_provider_id => facts
                .models
                .iter()
                .find(|candidate| {
                    matches!(&candidate.selection, velune_application_api::ModelSelection::Native { provider_id: Some(candidate_provider), model_id: candidate_model } if candidate_provider == provider && candidate_model == model_id)
                })
                .map(|candidate| velune_agent_runtime::native::RuntimeModel {
                    provider_id: Some(provider.clone()),
                    id: model_id.clone(),
                    name: candidate.name.clone(),
                }),
            _ => None,
        };
        if summary_model.is_some() && selected_native.is_none() {
            let failure = Failure::rejected_input(
                "摘要模型",
                "摘要模型必须来自来源会话当前 provider 的可用模型目录",
            )
            .with_code("incompatible_summary_model");
            let _ = reply.send(Err(failure));
            return;
        }
        if let Some(effort) = &effort {
            let supported = match &summary_model {
                Some(selection) => facts.models.iter().any(|candidate| {
                    candidate.selection == *selection
                        && candidate
                            .reasoning_efforts
                            .iter()
                            .any(|level| level == effort)
                }),
                None => true,
            };
            if !supported {
                let failure = Failure::rejected_input("推理强度", "所选摘要模型不支持此推理强度")
                    .with_code("unsupported_summary_effort");
                let _ = reply.send(Err(failure));
                return;
            }
        }
        let work_id = crate::new_record_key();
        let request = velune_agent_runtime::native::HandoffSummaryRequest {
            work_id: work_id.clone(),
            source_native_id: source.native_id.clone(),
            source_provider_id,
            source_model_id,
            selected_model: selected_native,
            effort: effort.clone(),
        };
        let mut summary_native = source.native.clone();
        summary_native.mcp_servers.clear();
        self.sequence = self.sequence.wrapping_add(1);
        let job_id = self.sequence;
        let source_anchor = self.application.runtime.handoff_compaction_anchor(
            &conversation_id,
            &source.physical_runtime_id,
            &source.native_id,
        );
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        let span = tracing::Span::current();
        self.handoff.summary_works.insert(
            work_id.clone(),
            HandoffSummaryWork {
                started_at: Instant::now(),
                dispatch: dispatch.clone(),
                span: span.clone(),
                queued: None,
                source_anchor,
                requirement_id,
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                status: HandoffSummaryStatus::Running,
                session: None,
                summary: None,
                prepared_token: None,
                bound_request_digest: None,
                delivery_accepted: false,
                send_pending: false,
                source,
                facts,
                summary_model,
                effort,
                cancel_requested: false,
                expires: None,
            },
        );
        let job = HistoryJob {
            completion,
            id: job_id,
            work: HistoryWork::StartHandoffSummary {
                native: Box::new(summary_native),
                request,
            },
            queued_at: Instant::now(),
            dispatch,
            span,
        };
        self.handoff
            .waiting_summary_starts
            .push_back((work_id.clone(), job));
        self.dispatch_handoff_summary_starts();
        let _ = reply.send(self.response_for(
            remote,
            Response::BeginHandoffSummary(HandoffSummaryStart { work_id }),
        ));
    }

    pub(super) fn dispatch_handoff_summary_starts(&mut self) {
        let sessions = self
            .handoff
            .summary_works
            .values()
            .filter(|work| work.session.is_some())
            .count();
        while sessions + self.handoff.pending_summary_starts.len() < MAX_ACTIVE_SUMMARIES
            && let Some((work_id, job)) = self.handoff.waiting_summary_starts.pop_front()
        {
            let work = self
                .handoff
                .summary_works
                .get_mut(&work_id)
                .expect("retained summary");
            if let Err(error) = self.application.runtime.handoff_forks.begin(
                &work_id,
                &work.source.physical_runtime_id,
                &work.source.native_id,
                &work.source.native.agent_dir,
            ) {
                work.fail(
                    &work_id,
                    "register_fork",
                    "summary_registry_unavailable".into(),
                    error.to_string(),
                );
                continue;
            }
            let job_id = job.id;
            if self.history.foreground.send(job).is_err() {
                let _ = self.application.runtime.handoff_forks.finish(&work_id);
                work.fail(
                    &work_id,
                    "worker_queue",
                    "history_worker_stopped".into(),
                    "历史读取服务已停止，请重新连接后准备摘要".into(),
                );
                continue;
            }
            self.handoff.pending_summary_starts.insert(job_id, work_id);
        }
    }

    pub(in crate::service) fn finish_handoff_summary_start(
        &mut self,
        job_id: u64,
        work_id: String,
        result: Result<velune_agent_runtime::native::NativeSession, (String, String)>,
    ) {
        use velune_application_api::HandoffSummaryStatus as Status;
        self.handoff.pending_summary_starts.remove(&job_id);
        let Some(work) = self.handoff.summary_works.get_mut(&work_id) else {
            if let Ok(mut session) = result {
                let _ = session.shutdown();
            }
            return;
        };
        match result {
            Ok(mut session) => {
                if work.cancel_requested {
                    let _ = settle_terminal_handoff_artifact(
                        &mut self.application.runtime.handoff_forks,
                        &session,
                        &work_id,
                        &work.source.native_id,
                    );
                    work.status = match session.shutdown() {
                        Ok(()) => Status::Cancelled,
                        Err(error) => Status::Failed {
                            code: error.code().to_owned(),
                            detail: error.to_string(),
                        },
                    };
                    work.session = None;
                } else {
                    work.session = Some(session);
                }
            }
            Err((code, detail)) => {
                if !work.cancel_requested {
                    work.fail(&work_id, "start_native_session", code, detail);
                }
                let _ = self.application.runtime.handoff_forks.finish(&work_id);
            }
        }
    }

    pub(in crate::service) fn has_queued_handoffs(&self) -> bool {
        self.handoff
            .summary_works
            .values()
            .any(|work| work.queued.is_some())
    }
}
