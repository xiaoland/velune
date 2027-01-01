use super::*;

impl NativeSession {
    pub(super) fn codex_handoff_summary_digest(
        &mut self,
        job: &mut Job,
        step: DigestStep,
        rollout: RolloutRead,
    ) -> Result<()> {
        match step {
            DigestStep::SourceBefore { path } => {
                job.source_path = Some(path);
                job.source_fingerprint = Some(rollout.fingerprint);
                if job.cancelled {
                    self.start_summary_cleanup_or_finish(job)?;
                } else {
                    let selected = job.request.selected_model.as_ref();
                    let mut params = json!({
                        "threadId":job.request.source_native_id,
                        "ephemeral":false,
                        "excludeTurns":true,
                        "threadSource":job.marker,
                        "approvalPolicy":"never",
                        "sandbox":"read-only",
                        "dynamicTools":[],
                        "config":{
                            "agents":{"enabled":false},
                            "compact_prompt":SUMMARY_PROMPT,
                            "cloud.skills.enabled":false,
                            "skills.include_instructions":false,
                            "tools.experimental_request_user_input.enabled":false,
                            "tools.update_plan.enabled":false,
                            "web_search":"disabled"
                        }
                    });
                    for feature in [
                        "apps",
                        "code_mode",
                        "code_mode_only",
                        "context_management",
                        "current_time_reminder",
                        "deferred_executor",
                        "enable_fanout",
                        "goals",
                        "hooks",
                        "image_generation",
                        "memories",
                        "multi_agent",
                        "multi_agent_v2",
                        "plugins",
                        "request_permissions_tool",
                        "shell_snapshot",
                        "shell_tool",
                        "standalone_web_search",
                        "token_budget",
                        "tool_suggest",
                        "unified_exec",
                        "view_image",
                    ] {
                        params["config"][format!("features.{feature}")] = json!(false);
                    }
                    let mut servers = serde_json::Map::new();
                    for name in &job.mcp_servers {
                        servers.insert(name.clone(), json!({"enabled":false}));
                    }
                    params["config"]["mcp_servers"] = Value::Object(servers);
                    if let Some(effort) = &job.request.effort {
                        params["config"]["model_reasoning_effort"] = json!(effort);
                        params["config"]["model_compact_reasoning_effort"] = json!(effort);
                    }
                    let selected_id = selected
                        .map(|model| model.id.as_str())
                        .unwrap_or(job.request.source_model_id.as_str());
                    let (model, service_tier) = selected
                        .and_then(|model| {
                            velune_conversation::model_variant::split_codex_speed(&model.id)
                        })
                        .map(|(model, tier)| (model, Some(tier)))
                        .unwrap_or_else(|| (source_model_base(selected_id), None));
                    params["model"] = json!(model);
                    params["modelProvider"] = json!(job.compact_provider);
                    params["serviceTier"] = service_tier.map_or(Value::Null, |tier| json!(tier));
                    job.fork_requested = true;
                    if let Err(error) =
                        self.start_summary_rpc(job, "thread/fork", &params, RpcStep::ForkCreate)
                    {
                        self.fail_handoff_summary(job, error.code(), error.to_string());
                        job.finish();
                    }
                }
            }
            DigestStep::ForkBefore { path } => {
                job.temporary_path = Some(path);
                job.temporary_fingerprint = Some(rollout.fingerprint);
                job.temporary_len = rollout.len;
                if job.cancelled {
                    self.start_summary_cleanup_or_finish(job)?;
                } else if let Some(thread_id) = job.temporary_thread_id.as_deref() {
                    let params = json!({"threadId":thread_id,"limit":1,"sortDirection":"desc","itemsView":"notLoaded"});
                    self.start_summary_rpc(job, "thread/turns/list", &params, RpcStep::ForkTurns)?;
                }
            }
            DigestStep::ForkCompacted => {
                job.temporary_fingerprint = Some(rollout.fingerprint);
                if job.cancelled {
                    self.start_summary_cleanup_or_finish(job)?;
                } else if let Some(summary) = rollout.summary {
                    job.summary = Some(summary);
                    let params =
                        json!({"threadId":job.request.source_native_id,"includeTurns":false});
                    self.start_summary_rpc(job, "thread/read", &params, RpcStep::VerifySourceRead)?;
                } else {
                    self.fail_handoff_summary(
                        job,
                        "summary_requires_text_only_response",
                        "原生压缩未生成新的纯文本摘要".into(),
                    );
                    self.start_summary_cleanup_or_finish(job)?;
                }
            }
            DigestStep::SourceAfter { path } => {
                job.source_path = Some(path);
                if job.source_fingerprint.as_deref() != Some(rollout.fingerprint.as_str()) {
                    self.fail_handoff_summary(
                        job,
                        "source_changed",
                        "source rollout changed while the summary was being generated".into(),
                    );
                } else {
                    job.source_verified = true;
                }
                self.start_summary_cleanup_or_finish(job)?;
            }
            DigestStep::ForkCleanup { path } => {
                job.temporary_path = Some(path);
                if job.temporary_fingerprint.as_deref() != Some(rollout.fingerprint.as_str()) {
                    job.cleanup_state = HandoffSummaryCleanupState::RetainedChanged;
                    job.finish();
                } else {
                    let params = json!({
                        "limit":100,"archived":false,"modelProviders":[],
                        "sourceKinds":SOURCE_KINDS,"sortKey":"created_at","sortDirection":"desc"
                    });
                    self.start_summary_rpc(
                        job,
                        "thread/list",
                        &params,
                        RpcStep::CleanupForkList {
                            saw_child: false,
                            archived: false,
                        },
                    )?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn summary_fork_matches(&self, job: &Job, thread: &Value) -> bool {
        let id = thread["id"].as_str();
        let marker = thread["threadSource"].as_str();
        let parent = thread["forkedFromThreadId"]
            .as_str()
            .or_else(|| thread["forkedFromId"].as_str())
            .or_else(|| thread["forkedFrom"].as_str());
        id == job.temporary_thread_id.as_deref()
            && marker == Some(job.marker.as_str())
            && parent == Some(job.request.source_native_id.as_str())
    }

    pub(super) fn handle_child_page(&mut self, job: &mut Job, result: &Value) -> Result<()> {
        let mut step = match std::mem::replace(
            &mut job.phase,
            Phase::Rpc {
                id: 0,
                next: RpcStep::SourceRead,
            },
        ) {
            Phase::Rpc {
                next:
                    RpcStep::CleanupForkList {
                        saw_child,
                        archived,
                    },
                ..
            } => (saw_child, archived),
            phase => {
                job.phase = phase;
                return Ok(());
            }
        };
        let data = result["data"]
            .as_array()
            .ok_or_else(|| Error::new("Codex thread/list response omitted data"))?;
        if let Some(parent) = job.temporary_thread_id.as_deref()
            && data.iter().any(|thread| {
                thread["forkedFromThreadId"] == parent
                    || thread["forkedFromId"] == parent
                    || thread["parentThreadId"] == parent
            })
        {
            step.0 = true;
        }
        if step.0 {
            job.cleanup_state = HandoffSummaryCleanupState::RetainedUnverified;
            job.finish();
            return Ok(());
        }
        match result["nextCursor"]
            .as_str()
            .filter(|cursor| !cursor.is_empty())
        {
            Some(cursor) => {
                let params = json!({
                    "cursor":cursor,"limit":100,"archived":step.1,"modelProviders":[],
                    "sourceKinds":SOURCE_KINDS,"sortKey":"created_at","sortDirection":"desc"
                });
                self.start_summary_rpc(
                    job,
                    "thread/list",
                    &params,
                    RpcStep::CleanupForkList {
                        saw_child: false,
                        archived: step.1,
                    },
                )?;
            }
            None => {
                if !step.1 {
                    let params = json!({
                        "limit":100,"archived":true,"modelProviders":[],
                        "sourceKinds":SOURCE_KINDS,"sortKey":"created_at","sortDirection":"desc"
                    });
                    self.start_summary_rpc(
                        job,
                        "thread/list",
                        &params,
                        RpcStep::CleanupForkList {
                            saw_child: false,
                            archived: true,
                        },
                    )?;
                } else {
                    let params = json!({"threadId":job.temporary_thread_id});
                    self.start_summary_rpc(job, "thread/archive", &params, RpcStep::ArchiveFork)?;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn read_rollout(
    readiness: crate::transport::Readiness,
    execution: crate::execution::ExecutionTarget,
    path: String,
    compaction: Option<(usize, String, String)>,
) -> Receiver<std::result::Result<RolloutRead, String>> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| {
            let bytes = execution
                .read_file(Path::new(&path))
                .map_err(|error| error.to_string())?;
            let summary = if let Some((len, before, turn_id)) = compaction {
                let prefix = bytes
                    .get(..len)
                    .filter(|prefix| format!("{:x}", Sha256::digest(prefix)) == before);
                if prefix.is_none() {
                    return Err("接续压缩副本的已有内容发生变化，无法核验新摘要".into());
                }
                extract_compaction_summary(&bytes[len..], &turn_id)?
            } else {
                None
            };
            Ok(RolloutRead {
                fingerprint: format!("{:x}", Sha256::digest(&bytes)),
                len: bytes.len(),
                summary,
            })
        })();
        let _ = send.send(result);
        readiness.notify();
    });
    receive
}

fn extract_compaction_summary(
    records: &[u8],
    turn_id: &str,
) -> std::result::Result<Option<String>, String> {
    let unverified = || "Codex 未保存可核验的压缩轮次".to_owned();
    let mut started = false;
    let mut completed = false;
    let mut plain_text = true;
    let mut answer = None;
    let mut checkpoint = None;
    for line in records
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
    {
        let record: Value = serde_json::from_slice(line).map_err(|_| unverified())?;
        let payload = &record["payload"];
        match (record["type"].as_str(), payload["type"].as_str()) {
            (Some("event_msg"), Some("task_started")) => {
                if started || payload["turn_id"].as_str() != Some(turn_id) {
                    return Err(unverified());
                }
                started = true;
            }
            (Some("event_msg"), Some("task_complete")) => {
                if !started || completed || payload["turn_id"].as_str() != Some(turn_id) {
                    return Err(unverified());
                }
                completed = true;
            }
            (Some("response_item"), kind) if record["metadata"]["compaction_output"] == true => {
                if !started
                    || completed
                    || payload["internal_chat_message_metadata_passthrough"]["turn_id"]
                        .as_str()
                        .is_some_and(|owner| owner != turn_id)
                {
                    return Err(unverified());
                }
                match kind {
                    Some("reasoning") => {}
                    Some("message") if payload["role"] == "assistant" => {
                        let text: Option<String> =
                            payload["content"].as_array().and_then(|parts| {
                                parts
                                    .iter()
                                    .map(|part| {
                                        if part["type"] == "output_text" {
                                            part["text"].as_str()
                                        } else {
                                            None
                                        }
                                    })
                                    .collect()
                            });
                        if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
                            answer = Some(text);
                        }
                    }
                    _ => plain_text = false,
                }
            }
            (Some("compacted"), _) => {
                if !started || completed || checkpoint.is_some() {
                    return Err(unverified());
                }
                checkpoint = Some(payload["message"].as_str().unwrap_or_default().to_owned());
            }
            _ => {}
        }
    }
    if !completed || checkpoint.is_none() {
        return Err(unverified());
    }
    Ok(answer.filter(|text| {
        plain_text
            && checkpoint
                .as_deref()
                .is_some_and(|checkpoint| checkpoint.ends_with(text))
    }))
}

pub(super) fn source_model_base(model_id: &str) -> String {
    velune_conversation::model_variant::split_codex_speed(model_id)
        .map(|(model, _)| model)
        .unwrap_or_else(|| model_id.to_owned())
}
