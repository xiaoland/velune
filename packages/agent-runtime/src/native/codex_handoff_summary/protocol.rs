use super::*;

impl NativeSession {
    pub(in crate::native) fn codex_handoff_summary_record(
        &mut self,
        record: &Value,
    ) -> Result<bool> {
        let Some(mut job) = self.codex.handoff_summary.take() else {
            return Ok(false);
        };

        let handled = self.handle_summary_record(&mut job, record);
        if let Err(error) = &handled {
            job.settle_error(error);
        }
        self.codex.handoff_summary = Some(job);
        handled
    }

    fn handle_summary_record(&mut self, job: &mut Job, record: &Value) -> Result<bool> {
        if self.hide_summary_record(job, record)? {
            return Ok(true);
        }
        let Some(id) = record["id"].as_u64() else {
            return Ok(false);
        };
        let (expected, next) = match &job.phase {
            Phase::Rpc { id, next } => (*id, next.clone()),
            Phase::Digest { .. } | Phase::Compacting => {
                return Ok(false);
            }
        };
        if id != expected || record.get("method").is_some() {
            job.phase = Phase::Rpc { id: expected, next };
            return Ok(false);
        }
        if let Some(error) = record.get("error") {
            if matches!(
                next,
                RpcStep::CleanupForkRead | RpcStep::CleanupForkList { .. } | RpcStep::ArchiveFork
            ) {
                job.cleanup_state = HandoffSummaryCleanupState::RetainedUnverified;
                job.finish();
                return Ok(true);
            }
            let (code, detail) = next.failure(error);
            self.fail_handoff_summary(job, code, detail);
            self.start_summary_cleanup_or_finish(job)?;
            return Ok(true);
        }

        self.apply_summary_reply(job, next, &record["result"])?;
        Ok(true)
    }

    fn apply_summary_reply(&mut self, job: &mut Job, next: RpcStep, result: &Value) -> Result<()> {
        self.data.retain(DataOwner::Handoff);
        match next {
            RpcStep::SourceRead | RpcStep::VerifySourceRead => {
                let thread = &result["thread"];
                if thread["id"].as_str() != Some(job.request.source_native_id.as_str())
                    || thread["model"].as_str()
                        != Some(source_model_base(&job.request.source_model_id).as_str())
                    || thread["modelProvider"].as_str()
                        != Some(job.request.source_provider_id.as_str())
                {
                    self.fail_handoff_summary(
                        job,
                        "source_changed",
                        "source identity or current model/provider changed".into(),
                    );
                    self.start_summary_cleanup_or_finish(job)?;
                } else if job.cancelled {
                    self.start_summary_cleanup_or_finish(job)?;
                } else if let Some(path) = result["thread"]["path"].as_str() {
                    let path = path.to_owned();
                    job.source_path = Some(path);
                    let step = if matches!(next, RpcStep::SourceRead) {
                        RpcStep::SourceTurns
                    } else {
                        RpcStep::VerifySourceTurns
                    };
                    let params = json!({"threadId":job.request.source_native_id,"limit":1,"sortDirection":"desc","itemsView":"notLoaded"});
                    self.start_summary_rpc(job, "thread/turns/list", &params, step)?;
                } else {
                    self.fail_handoff_summary(
                        job,
                        "source_changed",
                        "source rollout path is unavailable".into(),
                    );
                    self.start_summary_cleanup_or_finish(job)?;
                }
            }
            RpcStep::SourceTurns | RpcStep::VerifySourceTurns => {
                let turn = result["data"].as_array().and_then(|data| data.first());
                let Some(turn) = turn else {
                    self.fail_handoff_summary(
                        job,
                        "source_busy",
                        "source has no completed turn to summarize".into(),
                    );
                    self.start_summary_cleanup_or_finish(job)?;
                    return Ok(());
                };
                let turn_id = turn["id"].as_str().or_else(|| turn["turnId"].as_str());
                let status = turn["status"].as_str();
                if status == Some("inProgress") || turn_id.is_none() {
                    self.fail_handoff_summary(
                        job,
                        "source_busy",
                        "source turn must be idle".into(),
                    );
                    self.start_summary_cleanup_or_finish(job)?;
                } else if matches!(next, RpcStep::SourceTurns) {
                    job.source_turn_id = turn_id.map(str::to_owned);
                    if job.cancelled {
                        self.start_summary_cleanup_or_finish(job)?;
                    } else if let Some(path) = job.source_path.clone() {
                        job.phase = Phase::Digest {
                            receiver: read_rollout(
                                self.rpc.readiness.clone(),
                                self.config.execution.clone(),
                                path.clone(),
                                None,
                            ),
                            next: DigestStep::SourceBefore { path },
                        };
                    }
                } else if turn_id != job.source_turn_id.as_deref() {
                    self.fail_handoff_summary(
                        job,
                        "source_changed",
                        "latest source turn changed during summary".into(),
                    );
                    self.start_summary_cleanup_or_finish(job)?;
                } else if let Some(path) = job.source_path.clone() {
                    job.phase = Phase::Digest {
                        receiver: read_rollout(
                            self.rpc.readiness.clone(),
                            self.config.execution.clone(),
                            path.clone(),
                            None,
                        ),
                        next: DigestStep::SourceAfter { path },
                    };
                }
            }
            RpcStep::ForkCreate => {
                let fork = &result["thread"];
                let Some(thread_id) = fork["id"].as_str() else {
                    self.fail_handoff_summary(
                        job,
                        "native_contract",
                        "Codex did not return a temporary thread id".into(),
                    );
                    return Ok(());
                };
                let thread_id = thread_id.to_owned();
                job.temporary_thread_id = Some(thread_id.clone());
                self.data.retain(DataOwner::HandoffHidden);
                self.codex.handoff_summary_hidden.insert(thread_id.clone());
                if job.cancelled {
                    self.start_summary_cleanup_or_finish(job)?;
                } else if result["model"].as_str()
                    != Some(
                        job.request
                            .selected_model
                            .as_ref()
                            .map(|model| source_model_base(&model.id))
                            .unwrap_or_else(|| source_model_base(&job.request.source_model_id))
                            .as_str(),
                    )
                    || result["modelProvider"].as_str() != Some(job.compact_provider.as_str())
                    || {
                        let expected_tier = job.request.selected_model.as_ref().and_then(|model| {
                            velune_conversation::model_variant::split_codex_speed(&model.id)
                                .map(|(_, tier)| tier)
                        });
                        response_service_tier(&result["serviceTier"]) != expected_tier
                    }
                {
                    self.fail_handoff_summary(
                        job,
                        "incompatible_model",
                        "Codex fork did not retain the selected source provider/model".into(),
                    );
                    self.start_summary_cleanup_or_finish(job)?;
                } else {
                    let fork_model = result["model"].as_str().unwrap_or_default();
                    job.summary_model_id =
                        Some(match response_service_tier(&result["serviceTier"]) {
                            Some(tier) => velune_conversation::model_variant::codex_speed_model(
                                fork_model, &tier,
                            ),
                            None => fork_model.to_owned(),
                        });
                    let params = json!({"threadId":thread_id,"includeTurns":false});
                    self.start_summary_rpc(job, "thread/read", &params, RpcStep::ForkRead)?;
                }
            }
            RpcStep::ForkRead | RpcStep::CleanupForkRead => {
                if !self.summary_fork_matches(job, &result["thread"]) {
                    if matches!(next, RpcStep::CleanupForkRead) {
                        job.cleanup_state = HandoffSummaryCleanupState::RetainedChanged;
                        job.finish();
                    } else {
                        job.status = HandoffSummaryStatus::Failed {
                            code: "cleanup_unverified".into(),
                            detail: "temporary summary copy identity changed; retained safely"
                                .into(),
                        };
                    }
                    return Ok(());
                }
                let path = result["thread"]["path"].as_str().map(str::to_owned);
                let Some(path) = path else {
                    if matches!(next, RpcStep::CleanupForkRead) {
                        job.cleanup_state = HandoffSummaryCleanupState::RetainedUnverified;
                        job.finish();
                    } else {
                        self.fail_handoff_summary(
                            job,
                            "cleanup_unverified",
                            "temporary rollout path is unavailable".into(),
                        );
                    }
                    return Ok(());
                };
                if matches!(next, RpcStep::CleanupForkRead)
                    && job.temporary_path.as_deref() != Some(path.as_str())
                {
                    job.cleanup_state = HandoffSummaryCleanupState::RetainedChanged;
                    job.finish();
                    return Ok(());
                }
                job.temporary_path = Some(path.clone());
                if matches!(next, RpcStep::CleanupForkRead) {
                    job.phase = Phase::Digest {
                        receiver: read_rollout(
                            self.rpc.readiness.clone(),
                            self.config.execution.clone(),
                            path.clone(),
                            None,
                        ),
                        next: DigestStep::ForkCleanup { path },
                    };
                } else {
                    job.phase = Phase::Digest {
                        receiver: read_rollout(
                            self.rpc.readiness.clone(),
                            self.config.execution.clone(),
                            path.clone(),
                            None,
                        ),
                        next: DigestStep::ForkBefore { path },
                    };
                }
            }
            RpcStep::ForkTurns => {
                let turn = result["data"].as_array().and_then(|data| data.first());
                let Some(turn) = turn else {
                    self.fail_handoff_summary(
                        job,
                        "source_busy",
                        "temporary fork has no completed turn".into(),
                    );
                    self.start_summary_cleanup_or_finish(job)?;
                    return Ok(());
                };
                let turn_id = turn["id"].as_str().or_else(|| turn["turnId"].as_str());
                let status = turn["status"].as_str();
                if status == Some("inProgress") || turn_id.is_none() {
                    self.fail_handoff_summary(
                        job,
                        "source_changed",
                        "temporary fork has no latest completed turn".into(),
                    );
                    self.start_summary_cleanup_or_finish(job)?;
                } else if job.cancelled {
                    self.start_summary_cleanup_or_finish(job)?;
                } else {
                    let params = json!({"threadId":job.temporary_thread_id});
                    self.start_summary_rpc(
                        job,
                        "thread/compact/start",
                        &params,
                        RpcStep::CompactStart,
                    )?;
                }
            }
            RpcStep::CompactStart => job.phase = Phase::Compacting,
            RpcStep::CleanupForkList { .. } => {
                self.handle_child_page(job, result)?;
            }
            RpcStep::ArchiveFork => {
                job.cleanup_state = HandoffSummaryCleanupState::Archived;
                job.finish();
                return Ok(());
            }
        }
        job.update_status();
        self.data.replace(DataOwner::Handoff);
        Ok(())
    }

    fn hide_summary_record(&mut self, job: &mut Job, record: &Value) -> Result<bool> {
        let method = record["method"].as_str();
        let params = &record["params"];
        if method == Some("thread/started") {
            let thread = &params["thread"];
            let source = thread["threadSource"].as_str().unwrap_or_default();
            if source == job.marker
                && let Some(id) = thread["id"].as_str()
            {
                self.data.retain(DataOwner::HandoffHidden);
                self.codex.handoff_summary_hidden.insert(id.to_owned());
                if source == job.marker {
                    job.temporary_thread_id = Some(id.to_owned());
                }
            }
        }
        let thread_id = params["threadId"]
            .as_str()
            .or_else(|| params["thread"]["id"].as_str());
        if let Some(thread_id) = thread_id
            && self.codex.handoff_summary_hidden.contains(thread_id)
        {
            if job.temporary_thread_id.as_deref() == Some(thread_id)
                && matches!(
                    job.phase,
                    Phase::Compacting
                        | Phase::Rpc {
                            next: RpcStep::CompactStart,
                            ..
                        }
                )
            {
                let turn = &params["turn"];
                match method {
                    Some("turn/started") if job.compaction.turn_id.is_none() => {
                        job.compaction.turn_id = turn["id"].as_str().map(str::to_owned);
                    }
                    Some("item/completed")
                        if params["item"]["type"] == "contextCompaction"
                            && params["turnId"].as_str() == job.compaction.turn_id.as_deref() =>
                    {
                        job.compaction.item_completed = true;
                    }
                    Some("turn/completed")
                        if turn["id"].as_str().is_some()
                            && turn["id"].as_str() == job.compaction.turn_id.as_deref() =>
                    {
                        job.compaction.result = Some(
                            if turn["status"] == "completed" && turn["error"].is_null() {
                                Ok(())
                            } else {
                                Err("Codex 报告原生压缩轮次未完成")
                            },
                        );
                    }
                    _ => {}
                }
            }
            if let Some(request_id) = record.get("id") {
                let _ = self.rpc.enqueue_rejection(
                    request_id,
                    "portable summary does not accept tool or approval requests",
                );
            }
            return Ok(true);
        }
        Ok(false)
    }
}
