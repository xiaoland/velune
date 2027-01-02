use super::*;

use crate::send_plan::ClaudeLiveChanges;
use rpc::dependencies::Setting;

impl NativeSession {
    pub(crate) fn plan_send(&self, settings: &SendSettings<'_>) -> SendPlan {
        self.plan(
            Some(settings),
            settings.effort,
            settings.permission_mode,
            false,
        )
    }

    pub(super) fn plan_current(
        &self,
        effort: Option<&str>,
        permission_mode: Option<&str>,
    ) -> SendPlan {
        self.plan(None, effort, permission_mode, false)
    }

    pub fn can_queue_claude_later(&self, settings: &SendSettings<'_>) -> bool {
        self.claude_later_eligible()
            && !settings.selection_changed()
            && !matches!(settings.selection, Some(ModelSelection::Managed { .. }))
            && matches!(self.plan(Some(settings), settings.effort, settings.permission_mode, true),
                SendPlan::Write { live_changes: LiveChanges::Claude(changes) } if changes.is_empty())
    }

    fn plan(
        &self,
        settings: Option<&SendSettings<'_>>,
        effort: Option<&str>,
        permission_mode: Option<&str>,
        later: bool,
    ) -> SendPlan {
        use SendPlan::*;
        if (!later && self.turn_running()) || self.compacting || self.claude_later_pending() {
            return Hold {
                reason: SendHold::Foreground,
            };
        }
        if self.dependencies.is_some()
            || self.codex.commands.pending()
            || self.claude.composed_prompt.is_some()
            || self.claude.composed_acceptance.is_some()
        {
            return Hold {
                reason: SendHold::PendingWrite,
            };
        }
        let claude = self.config.kind == NativeKind::ClaudeCode;
        if self.failed {
            return Hold {
                reason: SendHold::Connection,
            };
        }
        if self.config.kind == NativeKind::DeepSeek && self.has_pending_requests() {
            return Hold {
                reason: SendHold::Interaction,
            };
        }
        if claude {
            if self.claude.session_state == claude::SessionState::RequiresAction
                || self.has_pending_requests()
            {
                return Hold {
                    reason: SendHold::Interaction,
                };
            }
            if self.rpc.has_pending_writes() || self.detached_cleanup_pending() {
                return Hold {
                    reason: SendHold::PendingWrite,
                };
            }
        }
        if claude
            && self.claude.bound_session_id.is_some()
            && self.claude.bound_session_id != self.native_id
        {
            return Relaunch {
                cause: RelaunchCause::StartupSettings,
            };
        }
        let managed = self.config.gateway.is_some()
            || settings.is_some_and(|settings| {
                matches!(settings.selection, Some(ModelSelection::Managed { .. }))
            });
        let changes = settings.map_or(Ok(LiveChanges::None), |settings| {
            if settings.preparation_changed {
                return Err(());
            }
            if managed {
                return if settings.selection_changed()
                    || settings.auto_compaction(settings.selection)
                        != self.config.auto_compaction.as_ref()
                {
                    Err(())
                } else {
                    Ok(LiveChanges::None)
                };
            }
            match self.config.kind {
                NativeKind::Codex166 => {
                    self.codex_live_model(settings).map(LiveChanges::CodexModel)
                }
                NativeKind::ClaudeCode if self.side && settings.selection_changed() => Err(()),
                NativeKind::ClaudeCode => Ok(LiveChanges::None),
                NativeKind::DeepSeek => self.dsh_live_model(settings),
            }
        });
        let Ok(live_changes) = changes else {
            if self.codex_background_checking()
                && self.work_status() == crate::work::WorkStatus::Settling
            {
                return Hold {
                    reason: SendHold::PendingWrite,
                };
            }
            return Relaunch {
                cause: RelaunchCause::PreparationChanged,
            };
        };
        if self.process_ended || claude && self.claude.bound_session_id.is_none() {
            return Launch;
        }
        if self.restart_needed() {
            return Relaunch {
                cause: RelaunchCause::StartupSettings,
            };
        }
        if !claude {
            return Write { live_changes };
        }
        if self.side {
            return Relaunch {
                cause: RelaunchCause::SideQuestion,
            };
        }

        let (model, auto_compaction) = if let Some(settings) = settings.filter(|_| !managed) {
            let model = match settings.selection {
                Some(ModelSelection::Native { model_id, .. }) => Some(model_id.as_str()),
                _ => None,
            };
            (model, settings.auto_compaction(settings.selection))
        } else {
            (
                self.native_selection
                    .as_ref()
                    .map(|model| model.id.as_str()),
                self.config.auto_compaction.as_ref(),
            )
        };
        let model_changed =
            self.claude.model_unconfirmed || model != self.claude.applied_model.as_deref();
        if auto_compaction != self.config.auto_compaction.as_ref()
            || (model_changed && (model.is_none() || !self.claude.background_followup_capable))
        {
            return Relaunch {
                cause: RelaunchCause::PreparationChanged,
            };
        }
        if self.claude.permission_unconfirmed && permission_mode.is_none() {
            return Relaunch {
                cause: RelaunchCause::StartupSettings,
            };
        }
        let permission = permission_mode
            .and_then(claude::claude_permission_mode)
            .filter(|mode| {
                self.claude.permission_unconfirmed
                    || self.claude.permission_mode.as_deref() != Some(*mode)
            });
        let effort_changed = effort.is_some_and(|effort| {
            !self.claude.effort_confirmed || Some(effort) != self.claude.applied_effort.as_deref()
        });
        if !self.claude.background_followup_capable {
            if effort_changed || permission.is_some() {
                return Relaunch {
                    cause: RelaunchCause::StartupSettings,
                };
            }
            if self.claude.session_state == claude::SessionState::Running {
                return Hold {
                    reason: SendHold::Foreground,
                };
            }
        }
        Write {
            live_changes: LiveChanges::Claude(ClaudeLiveChanges {
                model: model.filter(|_| model_changed).map(str::to_owned),
                effort: effort_changed.then(|| effort.map(str::to_owned)),
                permission_mode: permission.map(str::to_owned),
            }),
        }
    }

    pub(super) fn apply_send_plan(
        &mut self,
        plan: SendPlan,
        effort: Option<&str>,
        permission_mode: Option<&str>,
        allow_detached: bool,
    ) -> Result<()> {
        match plan {
            SendPlan::Write { .. } => Ok(()),
            SendPlan::Relaunch { .. } if self.work_status().is_pending() => Err(Error::with_code(
                "子 Agent 仍在运行；此轮需要重新启动运行时，请等待其结束或先停止子 Agent",
                "outstanding_work",
            )),
            SendPlan::Launch | SendPlan::Relaunch { .. } => {
                self.prepare_turn_with_owner(effort, permission_mode, allow_detached)
            }
            SendPlan::Hold { reason } => Err(Error::with_code(
                match reason {
                    SendHold::Foreground => "运行时仍在执行",
                    SendHold::Interaction => "请先处理当前运行时请求",
                    SendHold::PendingWrite => "上一次输入尚未确认",
                    SendHold::Connection => "运行时连接已关闭，请重新连接",
                },
                "send_held",
            )),
        }
    }

    pub(super) fn claude_write_settings(
        chain: &mut Dependencies<Self>,
        changes: ClaudeLiveChanges,
    ) {
        if let Some(model) = changes.model {
            chain.then(move |_| {
                Ok(Some(Setting::claude(
                    json!({"subtype":"set_model","model":model}),
                    move |session: &mut Self, result| {
                        confirm_claude_setting(
                            result,
                            &mut session.claude.model_unconfirmed,
                            |response| {
                                let applied = response["model"].as_str().unwrap_or_default();
                                let alias = matches!(model.as_str(), "sonnet" | "opus" | "haiku")
                                    && applied.starts_with(&format!("claude-{model}-"));
                                if applied == model || alias {
                                    Ok(())
                                } else {
                                    Err(unconfirmed("模型"))
                                }
                            },
                        )?;
                        session.claude.applied_model = Some(model.clone());
                        session.native_selection = Some(RuntimeModel {
                            provider_id: None,
                            name: model.clone(),
                            id: model,
                        });
                        Ok(())
                    },
                )))
            });
        }
        if let Some(effort) = changes.effort {
            chain.then({
                let effort = effort.clone();
                move |session: &mut Self| {
                    session.claude.effort_confirmed = false;
                    Ok(Some(Setting::claude(
                        json!({"subtype":"apply_flag_settings","settings":{"effortLevel":effort}}),
                        |_, result| {
                            result.and_then(|reply| claude_setting_response(&reply).map(|_| ()))
                        },
                    )))
                }
            });
            chain.then(move |_| {
                Ok(Some(Setting::claude(
                    json!({"subtype":"get_settings"}),
                    move |session: &mut Self, result| {
                        let response = result?;
                        if !claude_effort_matches(
                            claude_setting_response(&response)?,
                            effort.as_deref(),
                        ) {
                            return Err(unconfirmed("推理强度"));
                        }
                        session.claude.applied_effort = effort;
                        session.claude.effort_confirmed = true;
                        Ok(())
                    },
                )))
            });
        }
        if let Some(mode) = changes.permission_mode {
            chain.then(move |_| {
                let wire_mode = if mode == "manual" { "default" } else { &mode };
                Ok(Some(Setting::claude(
                    json!({"subtype":"set_permission_mode","mode":wire_mode}),
                    move |session: &mut Self, result| {
                        confirm_claude_setting(
                            result,
                            &mut session.claude.permission_unconfirmed,
                            |response| {
                                if response["mode"]
                                    .as_str()
                                    .and_then(claude::claude_permission_mode)
                                    == Some(mode.as_str())
                                {
                                    Ok(())
                                } else {
                                    Err(unconfirmed("权限模式"))
                                }
                            },
                        )?;
                        session.claude.permission_mode = Some(mode);
                        Ok(())
                    },
                )))
            });
        }
    }

    pub(super) fn claude_send_ready(
        &mut self,
        input: &crate::TurnInput,
        composed_id: Option<&str>,
        resuming: bool,
    ) -> Result<()> {
        if self.claude.session_state == claude::SessionState::RequiresAction
            || self.has_pending_requests()
        {
            return Err(Error::with_code("请先处理当前运行时请求", "send_held"));
        }
        if composed_id.is_none()
            && let Some(snapshot) = &mut self.snapshot
        {
            snapshot.executions.begin(ExecutionKind::UserTurn, resuming);
        }
        self.claude_send_input(input, composed_id, resuming)
    }
}

fn claude_setting_response(reply: &Value) -> Result<&Value> {
    if reply["subtype"] == "success" {
        Ok(&reply["response"])
    } else {
        Err(Error::with_code("Claude 拒绝控制请求", "setting_rejected"))
    }
}

fn confirm_claude_setting(
    reply: Result<Retained<Value>>,
    unconfirmed: &mut bool,
    check: impl FnOnce(&Value) -> Result<()>,
) -> Result<()> {
    let result = match reply {
        Ok(reply) => check(claude_setting_response(&reply)?),
        Err(error) => Err(error),
    };
    *unconfirmed = result.is_err();
    result
}

fn unconfirmed(setting: &str) -> Error {
    Error::with_code(
        format!("Claude Code 未确认应用{setting}，输入未发送"),
        "claude_settings_not_applied",
    )
}

pub(super) fn claude_effort_matches(settings: &Value, effort: Option<&str>) -> bool {
    match effort {
        Some(level) => settings["applied"]["effort"].as_str() == Some(level),
        None => settings["effective"].is_object() && settings["effective"]["effortLevel"].is_null(),
    }
}
