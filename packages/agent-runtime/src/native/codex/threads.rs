use super::*;

impl NativeSession {
    pub(in crate::native) fn codex_create(
        &mut self,
        cwd: Option<&Path>,
        runtime_id: &str,
        project: Option<&super::super::codex_projects::NativeProject>,
    ) -> Result<()> {
        self.codex_capture_provider(cwd)?;
        let mut options = self.codex_options(cwd);
        if let Some(project) = project {
            options["projectId"] = json!(project.id);
            options["runtimeWorkspaceRoots"] = json!(
                project
                    .roots
                    .iter()
                    .map(|root| &root.path)
                    .collect::<Vec<_>>()
            );
        }
        if self.side {
            options["ephemeral"] = json!(true);
        }
        let result = self.rpc.request("thread/start", &options)?;
        self.receive_native_record(result, |session, result| {
            session.codex_install_created(&result, cwd, runtime_id)
        })
    }

    fn codex_install_created(
        &mut self,
        result: &Value,
        cwd: Option<&Path>,
        runtime_id: &str,
    ) -> Result<()> {
        if self.native_selection.is_none()
            && self.config.gateway.is_none()
            && let Some(model) = result["model"].as_str()
        {
            let provider_retention = self
                .data
                .try_clone(|owner| matches!(owner, DataOwner::Provider))?;
            self.data
                .merge_owner(DataOwner::Selection, provider_retention);
            self.data.retain(DataOwner::Selection);
            self.native_selection = Some(RuntimeModel {
                provider_id: self.native_provider.clone(),
                id: model.into(),
                name: model.into(),
            });
        }
        let id = result["thread"]["id"]
            .as_str()
            .ok_or_else(|| Error::new("Codex 未返回会话身份"))?;
        let resolved_cwd = result["thread"]["cwd"]
            .as_str()
            .map(PathBuf::from)
            .or_else(|| cwd.map(Path::to_path_buf));
        self.replace_snapshot(id, resolved_cwd.as_deref(), runtime_id, Vec::new());
        self.codex.rollout_path = result["thread"]["path"].as_str().map(str::to_owned);
        self.data.replace(DataOwner::Identity);
        self.codex.title.eligible = !self.side
            && result["thread"]["name"]
                .as_str()
                .is_none_or(|name| name.trim().is_empty());
        if let Some(snapshot) = self.snapshot.as_mut() {
            snapshot.conversation.created_at_unix_ms = result["thread"]["createdAt"]
                .as_i64()
                .and_then(|seconds| seconds.checked_mul(1000))
                .or_else(|| Some(crate::creation::unix_ms_now()));
            snapshot.conversation.updated_at_unix_ms = result["thread"]["updatedAt"]
                .as_i64()
                .and_then(|seconds| seconds.checked_mul(1000));
        }
        Ok(())
    }

    pub(in crate::native) fn codex_resume_thread(
        &mut self,
        id: &str,
        cwd: Option<&Path>,
    ) -> Result<()> {
        let follows_thread =
            self.codex.model_origin != ModelOrigin::Selected && self.config.gateway.is_none();
        self.codex_capture_provider(cwd)?;
        let mut options = self.codex_options(cwd);
        if follows_thread {
            // Codex restores the saved provider and model when no override is supplied.
            options
                .as_object_mut()
                .expect("options")
                .remove("modelProvider");
            options.as_object_mut().expect("options").remove("model");
            if let Some(config) = options["config"].as_object_mut() {
                config.remove("model_provider");
            }
            self.native_selection = None;
            self.codex.profile_model = None;
            self.codex.model_origin = ModelOrigin::Restored;
        }
        options["threadId"] = json!(id);
        options["excludeTurns"] = json!(true);
        let result = self
            .rpc
            .request_classified("thread/resume", &options, |error| {
                resume_failure_code(error, id)
            })?;
        if result["thread"]["id"].as_str() != Some(id) {
            return Err(Error::new("Codex 恢复了不同的会话"));
        }
        let (result, retention) = result.into_parts();
        self.codex.rollout_path = result["thread"]["path"].as_str().map(str::to_owned);
        if follows_thread
            && let Some(provider) = result["modelProvider"]
                .as_str()
                .or_else(|| result["thread"]["modelProvider"].as_str())
        {
            self.native_provider = Some(provider.to_owned());
        }
        if self.native_selection.is_none() && self.config.gateway.is_none() {
            self.data.insert(DataOwner::Selection, retention);
        }
        if self.native_selection.is_none()
            && self.config.gateway.is_none()
            && let Some(model) = result["model"].as_str()
        {
            let provider_retention = self
                .data
                .try_clone(|owner| matches!(owner, DataOwner::Provider))?;
            self.data
                .merge_owner(DataOwner::Selection, provider_retention);
            self.data.retain(DataOwner::Selection);
            if follows_thread {
                self.codex.profile_model = Some(model.to_owned());
            }
            self.native_selection = Some(RuntimeModel {
                provider_id: self.native_provider.clone(),
                id: model.into(),
                name: model.into(),
            });
        }
        Ok(())
    }

    pub(in crate::native) fn codex_read_fork_history(
        &mut self,
        id: &str,
        cwd: Option<&Path>,
        runtime_id: &str,
    ) -> Result<()> {
        self.codex_resume_thread(id, cwd)?;
        let metadata = super::super::codex_history::read_metadata(&mut self.rpc, id)?;
        let fork_parent_id = super::super::codex_history::fork_parent_id(
            &metadata["thread"],
            id,
            runtime_id,
            &self.config.execution,
        );
        let history = super::super::codex_history::read_history(
            &mut self.rpc,
            runtime_id,
            id,
            &self.config.execution,
            &metadata,
        )?;
        let metadata_path = metadata["thread"]["path"].as_str().map(str::to_owned);
        let (history, retention) = metadata
            .zip(history)
            .map(|(_, history)| history)
            .into_parts();
        let resolved_cwd = history.cwd.as_deref().map(Path::new).or(cwd);
        self.replace_snapshot(id, resolved_cwd, runtime_id, history.messages);
        self.codex.rollout_path = metadata_path;
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.conversation.title = history.title;
            snapshot.conversation.native_read_state = history.native_read_state;
            snapshot.conversation.fork_parent_id = fork_parent_id;
            snapshot.executions = history.executions;
            snapshot.pending_interactions = history.pending_interactions;
            snapshot.follow_up.can_resume = history.can_resume;
        }
        self.install_history_data(retention);
        self.codex_start_terminal_list();
        Ok(())
    }

    pub(in crate::native) fn codex_check_restart_history(&mut self, expected: &str) -> Result<()> {
        let id = self
            .native_id
            .as_deref()
            .ok_or_else(|| Error::new("Codex 没有活动会话"))?;
        let runtime_id = &self
            .snapshot
            .as_ref()
            .expect("loaded Codex thread")
            .context_runtime_id;
        let metadata = super::super::codex_history::read_metadata(&mut self.rpc, id)?;
        let history = super::super::codex_history::read_history(
            &mut self.rpc,
            runtime_id,
            id,
            &self.config.execution,
            &metadata,
        )?;
        if !history.can_resume
            || history
                .pending_interactions
                .iter()
                .any(RuntimeInteraction::requires_live_reply)
            || crate::history::restart_resume_digest(
                history.cwd.as_deref(),
                &history.messages,
                &history.executions,
                &history.native_turns,
            )
            .map_err(|error| Error::new(error.to_string()))?
                != expected
        {
            return Err(Error::with_code(
                "Codex 取得写锁后发现原生历史已改变",
                "restart_history_changed",
            ));
        }
        Ok(())
    }

    pub(in crate::native) fn codex_branch(
        &mut self,
        index: usize,
        placement: EditPlacement,
    ) -> Result<()> {
        let snapshot = self.snapshot.as_ref().expect("branched snapshot");
        let thread = self
            .native_id
            .clone()
            .ok_or_else(|| Error::new("Codex 没有活动会话"))?;
        let turn = snapshot.messages[index]
            .branch_point
            .clone()
            .ok_or_else(|| Error::new("这条消息没有对应的 Codex 轮次"))?;
        match placement {
            EditPlacement::InPlace => {
                if !crate::native::CodexForkPoints::new(snapshot)
                    .can_rewind(&snapshot.messages[index].id)
                {
                    return Err(Error::new("无法确认这条消息之前的 Codex 轮次"));
                }
                let result = self.rpc.request_classified(
                    "thread/revert",
                    &json!({"threadId": thread, "beforeTurnId": turn}),
                    rewind_failure_code,
                )?;
                self.codex.rollout_path = result["thread"]["path"].as_str().map(str::to_owned);
                self.truncate_snapshot(index);
            }
            EditPlacement::Fork => {
                let previous = crate::native::CodexForkPoints::new(snapshot)
                    .before(&snapshot.messages[index].id)
                    .ok_or_else(|| Error::new("无法确认这条消息之前的 Codex 轮次"))?
                    .to_owned();
                let cwd = snapshot.conversation.cwd.as_deref().map(PathBuf::from);
                let runtime_id = snapshot.conversation.runtime_id.clone();
                self.codex_copy(&thread, &previous, cwd.as_deref(), &runtime_id)?;
                self.prepare_turn(None, None).map_err(|error| {
                    Error::with_code(
                        format!(
                            "分叉 {} 已创建，但执行准备失败：{error}",
                            self.native_id.as_deref().unwrap_or_default()
                        ),
                        "fork_created",
                    )
                })?;
            }
        }
        Ok(())
    }

    pub(in crate::native) fn codex_fork(&mut self, index: usize) -> Result<()> {
        let snapshot = self.snapshot.as_ref().expect("forked snapshot");
        let thread = self
            .native_id
            .clone()
            .ok_or_else(|| Error::new("Codex 没有活动会话"))?;
        let turn = crate::native::CodexForkPoints::new(snapshot)
            .through(&snapshot.messages[index].id)
            .ok_or_else(|| Error::new("这条消息没有可独立分叉的 Codex 轮次"))?
            .to_owned();
        let cwd = snapshot.conversation.cwd.as_deref().map(PathBuf::from);
        let runtime_id = snapshot.conversation.runtime_id.clone();
        self.codex_copy(&thread, &turn, cwd.as_deref(), &runtime_id)
    }

    pub(in crate::native) fn codex_copy(
        &mut self,
        source: &str,
        through_turn: &str,
        cwd: Option<&Path>,
        runtime_id: &str,
    ) -> Result<()> {
        let mut options = self.codex_options(cwd);
        options["threadId"] = json!(source);
        options["lastTurnId"] = json!(through_turn);
        options["excludeTurns"] = json!(true);
        let result = self
            .rpc
            .request_classified("thread/fork", &options, |error| {
                rewind_failure_code(error).map(|_| "fork_rejected")
            })
            .map_err(|error| {
                if error.code() == "fork_rejected" {
                    error
                } else {
                    Error::with_code(error.to_string(), "fork_outcome_unknown")
                }
            })?;
        let fork = result["thread"]["id"]
            .as_str()
            .ok_or_else(|| Error::with_code("Codex 未返回 fork 会话身份", "fork_outcome_unknown"))?
            .to_owned();
        self.codex_adopt_fork(&fork, cwd, runtime_id)
            .map_err(|error| {
                Error::with_code(
                    format!("分叉 {fork} 已创建，但打开失败：{error}"),
                    "fork_created",
                )
            })?;
        if let Some(snapshot) = &mut self.snapshot
            && source != fork
        {
            snapshot.conversation.fork_parent_id = Some(format!("{runtime_id}:{source}"));
        }
        Ok(())
    }

    fn codex_adopt_fork(&mut self, fork: &str, cwd: Option<&Path>, runtime_id: &str) -> Result<()> {
        self.native_id = None;
        self.codex_read_fork_history(fork, cwd, runtime_id)?;
        self.shutdown()?;
        self.restart_required = true;
        Ok(())
    }
}

/// 把 thread/resume 的拒绝按原因分类，让上层区分「该新建」「已归档」「该修配置」「别处持有」。
pub(super) fn resume_failure_code(error: &Value, id: &str) -> Option<&'static str> {
    let message = error["message"].as_str()?;
    if error["code"].as_i64() == Some(-32600) {
        if message == format!("thread {id} already has an active writer") {
            return Some("control_held_elsewhere");
        }
        if message.starts_with("no rollout found for thread id") {
            return Some("session_not_found");
        }
        if message.starts_with(&format!("session {id} is archived"))
            || message == format!("thread {id} is archived")
        {
            return Some("session_archived");
        }
    }
    message
        .starts_with("failed to load configuration")
        .then_some("config_invalid")
}

/// 请求在校验阶段被拒绝时，原会话没有改动。内部错误可能发生在写入之后，保持未分类。
fn rewind_failure_code(error: &Value) -> Option<&'static str> {
    matches!(error["code"].as_i64(), Some(-32602..=-32600)).then_some("rewind_rejected")
}

#[cfg(test)]
mod resume_failure_tests {
    use super::*;

    #[test]
    fn only_rejected_rewinds_establish_an_unchanged_conversation() {
        for code in [-32600, -32601, -32602] {
            let error = Error::with_code(
                "refused",
                rewind_failure_code(&json!({"code": code})).unwrap(),
            );
            assert!(error.rewind_safe_to_rebuild(), "{code}");
        }
        assert_eq!(rewind_failure_code(&json!({"code": -32603})), None);
        assert_eq!(rewind_failure_code(&json!({})), None);
    }

    #[test]
    fn resume_rejections_are_told_apart_by_cause() {
        let e = |code, message: &str| json!({"code":code,"message":message});
        let id = "t1";
        for (error, expected) in [
            (
                e(-32600, "thread t1 already has an active writer"),
                Some("control_held_elsewhere"),
            ),
            (
                e(-32600, "no rollout found for thread id t1"),
                Some("session_not_found"),
            ),
            (
                e(-32600, "session t1 is archived"),
                Some("session_archived"),
            ),
            (
                e(
                    -32603,
                    "failed to load configuration: /h/config.toml:3:1: bad",
                ),
                Some("config_invalid"),
            ),
            // 反例：其他错误保持未分类，不被误判为「应新建」。
            (e(-32603, "boom"), None),
            (e(-32600, "thread t2 already has an active writer"), None),
        ] {
            assert_eq!(resume_failure_code(&error, id), expected, "{error}");
        }
    }
}
