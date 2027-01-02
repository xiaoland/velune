use super::*;
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) enum TurnStart<'a> {
    Send {
        codex_mode: Option<CodexCollaborationMode>,
    },
    Resume,
    ResumeCodex {
        expected_digest: &'a str,
        deadline: Instant,
    },
    ClaudeComposed {
        message_id: &'a str,
        resume_deadline: Option<Instant>,
    },
}

impl TurnStart<'_> {
    fn resuming(self) -> bool {
        match self {
            Self::Send { .. } => false,
            Self::Resume | Self::ResumeCodex { .. } => true,
            Self::ClaudeComposed {
                resume_deadline, ..
            } => resume_deadline.is_some(),
        }
    }

    fn check_restart(self, session: &mut NativeSession) -> Result<()> {
        let deadline = match self {
            Self::ResumeCodex {
                expected_digest,
                deadline,
            } => {
                session.codex_check_restart_history(expected_digest)?;
                deadline
            }
            Self::ClaudeComposed {
                resume_deadline: Some(deadline),
                ..
            } => deadline,
            _ => return Ok(()),
        };
        if Instant::now() >= deadline {
            return Err(Error::with_code("重启续跑已过有效期", "restart_expired"));
        }
        Ok(())
    }
}

impl NativeSession {
    pub fn send(&mut self, input: &crate::TurnInput) -> Result<()> {
        let plan = self.plan_input(input);
        self.send_planned(input, plan, None)
    }

    pub fn send_planned(
        &mut self,
        input: &crate::TurnInput,
        plan: SendPlan,
        mode: Option<CodexCollaborationMode>,
    ) -> Result<()> {
        if mode.is_some() && self.config.kind != NativeKind::Codex166 {
            return Err(Error::new("只有 Codex 支持此协作模式"));
        }
        self.start_turn(input, plan, TurnStart::Send { codex_mode: mode })
    }

    pub(crate) fn plan_input(&self, input: &crate::TurnInput) -> SendPlan {
        self.plan_current(input.effort.as_deref(), input.permission_mode.as_deref())
    }

    pub fn can_compact(&self) -> bool {
        crate::version::variant(self.config.kind.runtime_kind()).can_compact
    }
    pub fn compact(&mut self) -> Result<()> {
        self.ensure_idle()?;
        if !self.can_compact() || self.side {
            return Err(Error::new("此运行时不支持主动压缩上下文"));
        }
        if self.work_status().is_pending() {
            return Err(Error::new("请先等待子 Agent 结束"));
        }
        let plan = self.plan_current(self.claude.applied_effort.as_deref(), None);
        let effort = self.claude.applied_effort.clone();
        if let SendPlan::Write {
            live_changes: LiveChanges::Claude(changes),
        } = plan
        {
            if changes.is_empty() {
                return self.start_compaction();
            }
            let mut chain = Dependencies::new(|session: &mut Self, settings| {
                if let Err(error) = settings.and_then(|()| session.start_compaction()) {
                    session.compacting = false;
                    session.notice(&error.to_string());
                }
                Ok(())
            });
            Self::claude_write_settings(&mut chain, changes);
            return chain.start(self);
        }
        self.compacting = true;
        if let Err(error) = self.apply_send_plan(plan, effort.as_deref(), None, false) {
            self.compacting = false;
            return Err(error);
        }
        self.start_compaction()
    }

    fn start_compaction(&mut self) -> Result<()> {
        self.compacting = true;
        self.compaction_message_id = None;
        if let Some(snapshot) = &mut self.snapshot {
            snapshot
                .executions
                .begin(ExecutionKind::ContextMaintenance, false);
        }
        let result = match self.config.kind {
            NativeKind::Codex166 => self.codex_compact(),
            NativeKind::ClaudeCode => self.claude_compact(),
            NativeKind::DeepSeek => unreachable!(),
        };
        if result.is_err() {
            self.compacting = false;
        }
        result
    }
    pub fn resume(
        &mut self,
        effort: Option<String>,
        permission_mode: Option<String>,
    ) -> Result<()> {
        let input = crate::TurnInput {
            text: String::new(),
            effort,
            permission_mode,
            images: Vec::new(),
        };
        let plan = self.plan_input(&input);
        self.resume_planned(&input, plan)
    }

    pub fn resume_planned(&mut self, input: &crate::TurnInput, plan: SendPlan) -> Result<()> {
        if self.config.kind == NativeKind::DeepSeek || self.side {
            return Err(Error::new("此运行时不支持无新消息恢复"));
        }
        self.start_turn(input, plan, TurnStart::Resume)
    }

    pub fn resume_codex_after_restart(
        &mut self,
        input: &crate::TurnInput,
        plan: SendPlan,
        expected_digest: &str,
        deadline: std::time::Instant,
    ) -> Result<()> {
        if self.config.kind != NativeKind::Codex166 || self.side {
            return Err(Error::new("只有 Codex 主会话支持持有写锁时复核历史"));
        }
        self.start_turn(
            input,
            plan,
            TurnStart::ResumeCodex {
                expected_digest,
                deadline,
            },
        )
    }

    pub(super) fn start_turn(
        &mut self,
        input: &crate::TurnInput,
        plan: SendPlan,
        start: TurnStart<'_>,
    ) -> Result<()> {
        let resuming = start.resuming();
        let composed_id = match start {
            TurnStart::ClaudeComposed { message_id, .. } => Some(message_id),
            _ => None,
        };
        if self.claude_independent_turn() && matches!(plan, SendPlan::Write { .. }) {
            self.ensure_no_pending_commands()?;
            if self.dependencies.is_some() || self.claude_later_pending() {
                return Err(Error::with_code("运行时正在确认设置", "operation_pending"));
            }
        } else {
            self.ensure_idle()?;
        }
        if !resuming && input.text.trim().is_empty() && input.images.is_empty() {
            return Err(Error::new("消息内容为空"));
        }
        if self.native_id.is_none() {
            return Err(Error::new("没有活动会话"));
        }
        if self.config.kind == NativeKind::DeepSeek && input.effort.is_some() {
            return Err(Error::new("DeepSeek 运行时不提供推理强度设置"));
        }
        if self.config.kind == NativeKind::DeepSeek && input.permission_mode.is_some() {
            return Err(Error::new("DeepSeek 运行时不提供权限模式设置"));
        }
        if self.config.kind == NativeKind::DeepSeek && !input.images.is_empty() {
            return Err(Error::new("DeepSeek 运行时不接受图片"));
        }
        if self.config.kind == NativeKind::ClaudeCode {
            self.claude_check_owner(true)?;
            if input
                .effort
                .as_deref()
                .is_some_and(|effort| !CLAUDE_EFFORT_LEVELS.contains(&effort))
            {
                return Err(Error::new("Claude Code 不接受此推理强度"));
            }
            if input
                .permission_mode
                .as_deref()
                .is_some_and(|mode| claude::claude_permission_mode(mode).is_none())
            {
                return Err(Error::new("Claude Code 不接受此权限模式"));
            }
        }
        if let SendPlan::Write {
            live_changes:
                LiveChanges::DeepSeekModel {
                    provider_id,
                    model_id,
                },
        } = plan
        {
            return self.dsh_send_after_model(input.text.clone(), provider_id, model_id);
        }
        if let SendPlan::Write {
            live_changes: LiveChanges::Claude(changes),
        } = plan
        {
            if changes.is_empty() {
                return self.claude_send_ready(input, composed_id, resuming);
            }
            let input = input.clone();
            let composed_id = composed_id.map(str::to_owned);
            let mut chain = Dependencies::new(move |session: &mut Self, settings| {
                let result = settings.and_then(|()| {
                    session.claude_send_ready(&input, composed_id.as_deref(), resuming)
                });
                match result {
                    Ok(()) => Ok(()),
                    Err(error) if let Some(message_id) = composed_id => {
                        session.claude.composed_acceptance =
                            Some(ClaudeComposedAcceptance::Rejected {
                                message_id,
                                detail: error.to_string(),
                            });
                        Ok(())
                    }
                    Err(error) => {
                        session.notice(&error.to_string());
                        Ok(())
                    }
                }
            });
            Self::claude_write_settings(&mut chain, changes);
            return chain.start(self);
        }
        let model = match &plan {
            SendPlan::Write {
                live_changes: LiveChanges::CodexModel(model),
            } => codex::CodexModelRequest::from_choice(model.clone()),
            _ => codex::CodexModelRequest::Session,
        };
        let starting_fork = matches!(self.claude.start, claude::ClaudeStart::Fork { .. });
        let replacing = matches!(plan, SendPlan::Launch | SendPlan::Relaunch { .. });
        if let Err(error) = self.apply_send_plan(
            plan,
            input.effort.as_deref(),
            input.permission_mode.as_deref(),
            true,
        ) {
            if matches!(
                error.code(),
                "outstanding_work" | "send_held" | "claude_settings_not_applied"
            ) {
                return Err(error);
            }
            if replacing {
                self.fail_connection(&error);
            }
            return Err(if starting_fork {
                Error::with_code(error.to_string(), "claude_fork_input_not_sent")
            } else {
                error
            });
        }
        start.check_restart(self)?;
        self.codex.retry = codex_retry::Retry {
            model,
            effort: input.effort.clone(),
            permission_mode: input.permission_mode.clone(),
            ..Default::default()
        };
        let result = {
            if self.config.kind == NativeKind::ClaudeCode
                && composed_id.is_none()
                && let Some(snapshot) = &mut self.snapshot
            {
                snapshot.executions.begin(ExecutionKind::UserTurn, resuming);
            }
            match self.config.kind {
                NativeKind::Codex166 => {
                    let mode = match start {
                        TurnStart::Send { codex_mode } => codex_mode,
                        _ => None,
                    };
                    self.codex_send(input, mode, resuming)
                }
                NativeKind::DeepSeek => self.dsh_send(&input.text),
                NativeKind::ClaudeCode => self.claude_send_input(input, composed_id, resuming),
            }
        };
        if let Err(error) = &result
            && !matches!(error.code(), "submission_rejected" | "settings_not_applied")
            && composed_id.is_none()
        {
            self.fail_connection(error);
        } else if result.is_ok()
            && self.config.kind == NativeKind::ClaudeCode
            && let Some(model) = &self.claude.applied_model
            && self
                .native_selection
                .as_ref()
                .is_none_or(|selection| &selection.id != model)
        {
            self.native_selection = Some(RuntimeModel {
                provider_id: None,
                name: model.clone(),
                id: model.clone(),
            });
        }
        result
    }
    pub fn can_steer(&self) -> bool {
        self.config.kind != NativeKind::DeepSeek
            && self.codex.retry.can_steer()
            && !(self.side && self.config.kind == NativeKind::ClaudeCode)
            && self
                .snapshot
                .as_ref()
                .is_some_and(|s| s.run_state == RunState::Running)
    }
    pub(crate) fn accepts_steer_permission(&self, mode: &str) -> bool {
        self.config.kind != NativeKind::Codex166
            || self.codex.retry.permission_mode.as_deref() == Some(mode)
    }
    pub fn steer(&mut self, input: &crate::TurnInput) -> Result<()> {
        self.ensure_no_pending_commands()?;
        if !self.can_steer() {
            return Err(Error::new("此运行时当前不能插入消息"));
        }
        if input.text.trim().is_empty() && input.images.is_empty() {
            return Err(Error::new("消息内容为空"));
        }
        match self.config.kind {
            NativeKind::Codex166 => self.codex_steer(input),
            NativeKind::ClaudeCode => self.claude_steer(input),
            NativeKind::DeepSeek => Err(Error::new("DeepSeek 运行时不提供插入消息")),
        }
    }

    pub fn cancel(&mut self) -> Result<()> {
        if self.config.kind == NativeKind::Codex166 && self.compacting {
            return self.codex_cancel();
        }
        self.ensure_no_pending_commands()?;
        // A detached Claude gets the same interrupt first; terminating is the timeout fallback.
        let interruptible = self.config.kind == NativeKind::ClaudeCode
            && (self.turn_running() || self.claude_later_pending())
            && !self.process_ended;
        if self.detached_handle().is_some() && !interruptible {
            return self.cancel_detached_process();
        }
        if !self.turn_running() && !self.claude_later_pending() {
            return Ok(());
        }
        if matches!(self.config.kind, NativeKind::Codex166) && !self.compacting {
            return self.codex_cancel_recovery();
        }
        match self.config.kind {
            NativeKind::Codex166 => self.codex_cancel(),
            NativeKind::DeepSeek => self.dsh_cancel(),
            NativeKind::ClaudeCode => self.claude_cancel(),
        }
    }

    pub fn cancel_for_restart(&mut self, deadline: std::time::Instant) -> Result<()> {
        self.ensure_no_pending_commands()?;
        match self.config.kind {
            NativeKind::Codex166 => self.codex_cancel_recovery(),
            NativeKind::ClaudeCode => {
                if self.claude_later_pending() {
                    self.claude_start_interrupt_async(deadline)?;
                } else {
                    self.rpc.enqueue_claude_interrupt(deadline)?;
                }
                if (!self.claude_later_pending() || self.turn_running())
                    && let Some(snapshot) = &mut self.snapshot
                {
                    snapshot.run_state = RunState::Stopping;
                    snapshot.revision += 1;
                }
                Ok(())
            }
            NativeKind::DeepSeek => Err(Error::new("此运行时不支持重启续跑")),
        }
    }

    pub fn live_interaction_sequence(&self) -> u64 {
        self.live_interaction_sequence
    }

    pub fn current_codex_turn_id(&self) -> Option<&str> {
        if self.config.kind == NativeKind::Codex166 {
            self.turn_id.as_deref()
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_continuations_resume_an_existing_execution() {
        let deadline = Instant::now();
        assert!(
            !TurnStart::Send {
                codex_mode: Some(CodexCollaborationMode::Plan)
            }
            .resuming()
        );
        assert!(TurnStart::Resume.resuming());
        assert!(
            TurnStart::ResumeCodex {
                expected_digest: "history",
                deadline
            }
            .resuming()
        );
        let composed = |resume_deadline| TurnStart::ClaudeComposed {
            message_id: "m",
            resume_deadline,
        };
        assert!(!composed(None).resuming());
        assert!(composed(Some(deadline)).resuming());
    }
}
