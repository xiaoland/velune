use super::*;

impl PiSession {
    pub(super) fn consume_receipt(&mut self, receipt: crate::PiReceipt) {
        let Some(running) = &mut self.running else {
            return;
        };
        running.observe_confirmation(&receipt);
        if !running.client.pi_owns_ticket(receipt.ticket) {
            running.pending.remove(&receipt.ticket);
            if let Some(wait) = running.receipt_wait_mut(receipt.ticket) {
                wait.result = Some(Err(Error::Sdk(
                    "Pi 消息编辑操作的原生会话代际已失效".into(),
                )));
            }
            return;
        }
        if matches!(
            receipt.phase,
            PiReceiptPhase::Accepted(_)
                | PiReceiptPhase::Rejected(_)
                | PiReceiptPhase::Outcome(_)
                | PiReceiptPhase::AwaitingUser(_)
        ) && let Some(error) = running.client.pi_install_failure(receipt.deadline)
        {
            running.apply_event(&json!({"type":"velune_error","error":error}));
        }
        if matches!(receipt.phase, PiReceiptPhase::AwaitingUser(_)) {
            return;
        }
        if matches!(receipt.phase, PiReceiptPhase::Written) {
            if let Some(PendingAction::HistoryMetadata(request)) =
                running.pending.get_mut(&receipt.ticket)
            {
                request.deadline = receipt.deadline;
            }
            if let Some(running) = &mut self.running
                && matches!(
                    running.pending.get(&receipt.ticket),
                    Some(PendingAction::DialogReply)
                )
            {
                running.pending.remove(&receipt.ticket);
                let timely_write = matches!(receipt.physical_write,
                    Some(crate::WriteFact::Written(completion)) if completion.met_deadline());
                if let Some(control) = &mut running.control_wait
                    && control.native == receipt.ticket
                    && matches!(control.kind, ControlKind::Reply)
                    && timely_write
                {
                    control.wait.confirmation = Confirmation::Accepted;
                }
                let failed = running.client.pi_cleanup_required();
                if let Some(wait) = running.receipt_wait_mut(receipt.ticket)
                    && wait.result.is_none()
                {
                    wait.result = Some(if failed {
                        Err(Error::Transport(
                            "Pi 回复实际写入后连接失败；原生处理未确认".into(),
                        ))
                    } else {
                        Ok(())
                    });
                }
            }
            return;
        }
        let Some(action) = self
            .running
            .as_mut()
            .and_then(|running| running.pending.remove(&receipt.ticket))
        else {
            return;
        };
        if let Some(running) = &mut self.running
            && (running.client.pi_cleanup_required() || !running.projection.can_sync_history())
        {
            if let Some(wait) = running.receipt_wait_mut(receipt.ticket)
                && wait.result.is_none()
            {
                wait.result = Some(Err(match &receipt.phase {
                    PiReceiptPhase::NotSent => Error::Sdk("Pi 操作尚未发送；连接需要清理".into()),
                    PiReceiptPhase::DependencyFailed(error) => Error::CommandFailed(error.clone()),
                    PiReceiptPhase::Rejected(response) => Error::CommandRejected(
                        response["error"]
                            .as_str()
                            .unwrap_or("Pi command rejected")
                            .into(),
                    ),
                    PiReceiptPhase::Indeterminate(detail) => Error::Transport(detail.clone()),
                    _ => Error::Transport("Pi 编辑连接需要清理".into()),
                }));
            }
            return;
        }
        let scope_action = matches!(action, PendingAction::Branch | PendingAction::Rewind(_));
        let rename_action = matches!(action, PendingAction::Rename(_));
        let background_action = matches!(
            action,
            PendingAction::Background(_) | PendingAction::DiscoverBackground
        );
        let history_deferred = matches!(
            &action,
            PendingAction::HistoryMetadata(request)
                if matches!(request.snapshot, HistorySnapshot::Deferred)
        );
        let prompt = matches!(action, PendingAction::Prompt);
        let send_setting = matches!(action, PendingAction::SendSetting);
        let mut result = match receipt.phase {
            PiReceiptPhase::Accepted(response) | PiReceiptPhase::Outcome(response) => {
                self.complete_action(action, response, receipt.deadline, receipt.ticket)
            }
            // The operation event has already projected the rejection as maintenance.
            PiReceiptPhase::Rejected(response) if response["command"] == "compact" => return,
            PiReceiptPhase::Rejected(response) => {
                if matches!(action, PendingAction::HistoryMetadata(_)) {
                    self.running.as_mut().unwrap().history_pending = false;
                }
                if matches!(
                    action,
                    PendingAction::Background(_) | PendingAction::DiscoverBackground
                ) {
                    self.background.pending_sync = true;
                }
                Err(Error::CommandRejected(
                    response["error"]
                        .as_str()
                        .unwrap_or("Pi command rejected")
                        .into(),
                ))
            }
            PiReceiptPhase::NotSent => {
                if matches!(action, PendingAction::Prompt) {
                    let projection = &mut self.running.as_mut().unwrap().projection;
                    if !projection.turn_failed() {
                        projection.finish_unstarted_prompt(TurnOutcome::Cancelled);
                    }
                }
                if rename_action {
                    Err(Error::CommandFailed("Pi 会话重命名尚未发送".into()))
                } else if background_action {
                    Err(Error::CommandFailed("Pi 后台工作请求尚未发送".into()))
                } else if self
                    .running
                    .as_mut()
                    .is_some_and(|running| running.receipt_wait_mut(receipt.ticket).is_some())
                {
                    Err(Error::Sdk("Pi 操作尚未发送".into()))
                } else if scope_action {
                    Err(Error::Transport("Pi 分支操作未发送".into()))
                } else {
                    Ok(())
                }
            }
            PiReceiptPhase::DependencyFailed(detail) => Err(Error::CommandFailed(detail)),
            PiReceiptPhase::Indeterminate(detail) => Err(Error::Transport(detail)),
            PiReceiptPhase::Written | PiReceiptPhase::AwaitingUser(_) => unreachable!(),
        };
        if history_deferred
            && self.running.as_ref().is_some_and(|running| {
                running
                    .edit_wait
                    .as_ref()
                    .is_some_and(|wait| wait.ticket == receipt.ticket)
            })
            && result.is_ok()
        {
            result = Err(Error::Sdk("Pi 在消息编辑期间延后了原生历史快照".into()));
        }
        if let Err(error) = &result
            && !send_setting
        {
            if prompt && let Error::CommandFailed(detail) | Error::CommandRejected(detail) = error {
                let running = self.running.as_mut().unwrap();
                running.projection.reject_prompt(detail);
            }
            if scope_action {
                self.running
                    .as_mut()
                    .unwrap()
                    .client
                    .release_pi_transition(receipt.ticket);
            }
            if rename_action {
                self.report_rename_failure(error);
            } else if let Some(running) = &mut self.running {
                if !background_action {
                    running.history_pending = false;
                }
                running.projection.apply_event(
                    &json!({"type":"extension_error","event":"Pi operation","error":error.to_string()}),
                );
            }
            if background_action {
                self.set_background_error(Some(error.to_string()));
            }
        }
        let clear_queue_ack = result.is_ok()
            && self.running.as_ref().is_some_and(|running| {
                running.control_wait.as_ref().is_some_and(|control| {
                    matches!(control.kind, ControlKind::Cancel { .. })
                        && control.native == receipt.ticket
                        && control.native == control.wait.ticket
                })
            });
        if clear_queue_ack {
            let target_changed = self
                .running
                .as_ref()
                .and_then(|running| running.control_wait.as_ref())
                .and_then(|control| control.observed_activity.as_deref())
                .is_some_and(|observed| self.active_cancel_activity() != Some(observed));
            let abort = if target_changed {
                Err(Error::StopTargetChanged)
            } else {
                self.enqueue_abort()
            };
            if let Some(control) = self
                .running
                .as_mut()
                .and_then(|running| running.control_wait.as_mut())
            {
                match abort {
                    Ok(ticket) => control.native = ticket,
                    Err(Error::StopTargetChanged) => {
                        control.wait.result = Some(Err(Error::StopTargetChanged))
                    }
                    Err(error) => {
                        control.wait.result = Some(Err(Error::Sdk(format!(
                            "Pi 清队列已确认；Abort 尚未发送：{error}"
                        ))))
                    }
                }
            }
            return;
        }
        if let Some(running) = &mut self.running {
            let generation = running.client.pi_session_generation();
            if let Some(wait) = running.receipt_wait_mut(receipt.ticket) {
                if scope_action && result.is_ok() {
                    wait.installed_generation = generation.unwrap_or(wait.installed_generation);
                }
                if wait.result.is_none() {
                    wait.result = Some(result);
                }
            }
        }
    }

    pub(super) fn ensure_pi_install_deadline(
        &mut self,
        deadline: Option<std::time::Instant>,
    ) -> Result<()> {
        let running = self.running()?;
        if let Some(error) = running.client.pi_install_failure(deadline) {
            running.apply_event(&json!({"type":"velune_error","error":error}));
            return Err(Error::Transport(error));
        }
        Ok(())
    }

    fn complete_action(
        &mut self,
        action: PendingAction,
        response: Value,
        deadline: Option<std::time::Instant>,
        ticket: PiTicket,
    ) -> Result<()> {
        self.ensure_pi_install_deadline(deadline)?;
        match action {
            PendingAction::Control | PendingAction::SendSetting
                if response["command"] == "set_model" =>
            {
                let model = &response["data"];
                self.running()?.client.observe_model(model);
                self.running()?.confirmed_model = model["provider"]
                    .as_str()
                    .zip(model["id"].as_str())
                    .map(|(provider, id)| (provider.into(), id.into()));
            }
            PendingAction::SendSetting => {}
            PendingAction::ClearQueue => self.observe_cleared_background_notifications(&response),
            PendingAction::Abort(activity) => self
                .running()?
                .projection
                .acknowledge_abort(activity.as_deref()),
            PendingAction::DiscoverBackground => self.complete_background_discovery(&response),
            PendingAction::Background(revision) => {
                self.complete_background_request(revision, &response)?
            }
            PendingAction::HistoryMetadata(request) => {
                self.running()?.history_pending = false;
                if response["data"]["disposition"] != "handled" {
                    return Err(Error::Sdk("原生会话元数据查询未被扩展处理".into()));
                }
                match request.snapshot {
                    HistorySnapshot::Installed => self.running()?.history_completed = true,
                    HistorySnapshot::Deferred => {}
                    HistorySnapshot::Invalid(error) => return Err(Error::Sdk(error)),
                    HistorySnapshot::Awaiting => {
                        return Err(Error::Sdk("原生会话投影缺少同源快照".into()));
                    }
                }
            }
            PendingAction::Branch => {
                if response["data"]["cancelled"] == true {
                    return Err(Error::Sdk("Pi 取消了分支操作".into()));
                }
                self.running()?.native_scope_changed()?;
                self.reset_background_session();
                self.invalidate_history();
                self.refresh_background();
            }
            PendingAction::Rewind(id) => {
                let event = self
                    .running()?
                    .rewind
                    .take()
                    .ok_or_else(|| Error::Sdk("消息回退没有结果".into()))?;
                let outcome: Value =
                    serde_json::from_str(event["statusText"].as_str().unwrap_or(""))?;
                if response["data"]["disposition"] == "handled"
                    && outcome["entryId"] == id
                    && outcome["unmodified"] == true
                    && outcome["fallback"].is_string()
                    && matches!(
                        outcome["reason"].as_str(),
                        Some("user_leaf" | "prefix_context_edit")
                    )
                {
                    self.running()?.edit_fallback = Some(ticket);
                    return Err(Error::Sdk(
                        "Pi 编辑边界需要保真原生副本；原会话未修改".into(),
                    ));
                }
                if let Some(error) = outcome["error"].as_str().filter(|error| !error.is_empty()) {
                    return Err(Error::CommandFailed(error.into()));
                }
                if response["data"]["disposition"] != "handled"
                    || outcome["entryId"] != id
                    || outcome["fallback"].is_string()
                {
                    return Err(Error::Sdk("Pi 未能回到这条消息之前".into()));
                }
                self.ensure_pi_install_deadline(deadline)?;
                self.running()?.native_scope_changed()?;
                self.invalidate_history();
            }
            PendingAction::Rename(name) => {
                let running = self.running()?;
                if let Some(snapshot) = running.projection.snapshot.as_mut() {
                    snapshot.conversation.title =
                        crate::conversation::conversation_title(Some(&name), None);
                    snapshot.revision = snapshot.revision.saturating_add(1);
                }
                // The already outstanding snapshot may have captured a title
                // before this proven rename, even if its receipt arrives later.
                for action in running.pending.values_mut() {
                    if let PendingAction::HistoryMetadata(request) = action {
                        request.preserve_title = true;
                    }
                }
                self.invalidate_history();
            }
            PendingAction::Prompt => {
                let running = self.running()?;
                running.projection.acknowledge_prompt(&response["data"]);
            }
            PendingAction::Control | PendingAction::Steer | PendingAction::DialogReply => {}
        }
        Ok(())
    }
}
