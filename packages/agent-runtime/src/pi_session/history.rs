use super::*;

impl PiSession {
    pub fn sync_history(
        &mut self,
        runtime_id: &str,
        model_record_key: Option<String>,
    ) -> Result<bool> {
        let Some(running) = &mut self.running else {
            return Ok(false);
        };
        if std::mem::take(&mut running.history_completed) {
            return Ok(true);
        }
        if running.busy()
            || running.history_pending
            || running.projection.history_synchronized()
            || !running.projection.can_sync_history()
        {
            return Ok(false);
        }
        self.enqueue(
            PiOperation::ProjectionSync,
            PendingAction::HistoryMetadata(HistoryRequest {
                runtime_id: runtime_id.into(),
                model_record_key,
                snapshot: HistorySnapshot::Awaiting,
                preserve_title: false,
                deadline: None,
            }),
        )?;
        self.running.as_mut().unwrap().history_pending = true;
        Ok(false)
    }

    pub fn begin_edit_history(
        &mut self,
        runtime_id: &str,
        model_record_key: Option<String>,
    ) -> Result<PiTicket> {
        let running = self.running()?;
        if running.busy() || running.edit_wait.is_some() {
            return Err(Error::Sdk("Pi 消息编辑依赖正在执行".into()));
        }
        let pending = running.pending.iter().find_map(|(ticket, action)| {
            matches!(action, PendingAction::HistoryMetadata(_)).then_some(*ticket)
        });
        let ticket = match pending {
            Some(ticket) => ticket,
            None => self.enqueue(
                PiOperation::ProjectionSync,
                PendingAction::HistoryMetadata(HistoryRequest {
                    runtime_id: runtime_id.into(),
                    model_record_key,
                    snapshot: HistorySnapshot::Awaiting,
                    preserve_title: false,
                    deadline: None,
                }),
            )?,
        };
        let running = self.running()?;
        running.history_pending = true;
        running.edit_wait = Some(EditWait::new(ticket));
        Ok(ticket)
    }

    pub fn sync_history_for_edit(
        &mut self,
        runtime_id: &str,
        model_record_key: Option<String>,
    ) -> Result<()> {
        let (synchronized, busy, pending_ticket, completed) = {
            let running = self.running()?;
            (
                running.projection.history_synchronized(),
                running.busy(),
                running.pending.iter().find_map(|(ticket, action)| {
                    matches!(action, PendingAction::HistoryMetadata(_)).then_some(*ticket)
                }),
                running.history_completed,
            )
        };
        if synchronized {
            return Ok(());
        }
        if busy {
            return Err(Error::Sdk("Pi 正在执行，无法为消息编辑确认原生历史".into()));
        }

        let ticket = match pending_ticket {
            Some(ticket) => ticket,
            None => {
                if self.sync_history(runtime_id, model_record_key.clone())? {
                    return Ok(());
                }
                let running = self.running()?;
                if running.projection.history_synchronized() {
                    return Ok(());
                }
                running
                    .pending
                    .iter()
                    .find_map(|(ticket, action)| {
                        matches!(action, PendingAction::HistoryMetadata(_)).then_some(*ticket)
                    })
                    .ok_or_else(|| Error::Sdk("Pi 未能为消息编辑启动原生历史同步".into()))?
            }
        };

        self.wait_for_mutation_ticket(ticket)?;
        if self.sync_history(runtime_id, model_record_key)? {
            Ok(())
        } else {
            Err(Error::Sdk(if completed {
                "Pi 原生历史同步未完成消息编辑屏障".into()
            } else {
                "Pi 原生历史快照未安装，不能继续消息编辑".into()
            }))
        }
    }

    pub(super) fn install_history(
        &mut self,
        request: HistoryRequest,
        messages: Value,
        deadline: Option<std::time::Instant>,
    ) -> Result<()> {
        self.ensure_pi_install_deadline(deadline)?;
        self.observe_persisted_background_notifications(&messages);
        let running = self.running.as_mut().ok_or(Error::NotStarted)?;
        let runtime_id = request.runtime_id;
        let model_record_key = request.model_record_key;
        let busy = running.busy();
        let projection = &mut running.projection;
        if let Some(path) = messages["nativeSession"]["sessionFile"].as_str() {
            let previous = projection
                .snapshot
                .as_ref()
                .map(|s| s.conversation.id.as_str());
            let id = projection.session_reference(
                &runtime_id,
                previous,
                &messages["nativeSession"],
                path,
            );
            projection.set_session_file(Path::new(path));
            let previous = projection.snapshot.as_ref().map(|s| &s.conversation);
            projection.set_conversation(ConversationSummary {
                initiator: previous
                    .filter(|conversation| conversation.id == id)
                    .and_then(|conversation| conversation.initiator),
                native_read_state: None,
                native_activity: None,
                content_version: None,
                can_rename: false,
                can_delete: false,
                id: id.clone(),
                title: previous
                    .filter(|conversation| request.preserve_title && conversation.id == id)
                    .map(|conversation| conversation.title.clone())
                    .unwrap_or_else(|| {
                        crate::conversation::conversation_title(
                            messages["nativeSession"]["name"].as_str(),
                            None,
                        )
                    }),
                created_at_unix_ms: messages["nativeSession"]["createdUnixMs"].as_i64(),
                updated_at_unix_ms: previous.and_then(|c| c.updated_at_unix_ms),
                runtime_id,
                cwd: messages["nativeSession"]["cwd"].as_str().map(str::to_owned),
                parent_conversation_id: None,
                fork_parent_id: previous
                    .filter(|conversation| conversation.id == id)
                    .and_then(|conversation| conversation.fork_parent_id.clone()),
            });
        }
        projection.replace_history_at(&self.config.execution, &messages);
        if let Some(snapshot) = projection.snapshot.as_mut() {
            if snapshot.conversation.initiator.is_none() {
                snapshot.conversation.initiator =
                    velune_conversation::ConversationInitiator::from_history_start(
                        &snapshot.messages,
                    );
            }
            snapshot.pending_interactions = running.dialogs.interactions();
            snapshot.model_record_key = model_record_key;
            snapshot.actions.can_send &= !busy;
            snapshot.actions.can_cancel &= busy;
        }
        self.project_background_error();
        Ok(())
    }
}
