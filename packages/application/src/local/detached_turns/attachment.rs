use super::*;

impl CoreRuntime {
    pub(super) fn start_detached_attachment(
        &self,
        id: String,
        record: Record,
    ) -> Result<Pending, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&record.runtime_id)
            .configured_instance()
            .map_err(|_| RuntimeError::invalid("原代理已删除"))?
            .clone();
        if !self.runtime_execution_enabled(&runtime) || runtime.type_id != RuntimeKind::ClaudeCode {
            return Err(RuntimeError::invalid("原代理已停用或变更"));
        }
        if id.strip_prefix(&format!("{}:", runtime.id)) != Some(record.handle.session_id.as_str()) {
            return Err(RuntimeError::invalid("远端轮次的原生会话身份不匹配"));
        }
        let capture = self.capture_session_execution(&runtime)?;
        let context = self.execution_context_from(&runtime, &capture.execution)?;

        if !record.handle.matches_target(&context.target)
            || SourceIdentity::from_context(&context) != record.source
        {
            return Err(RuntimeError::invalid(
                "远端轮次的原始执行位置或账户配置已改变",
            ));
        }
        let mut config =
            Self::native_config_at(self.checked_runtime(&runtime)?.as_ref(), context, None)?;
        let selection = if let Some(
            selection @ crate::ModelSelection::Native {
                provider_id,
                model_id,
            },
        ) = record.selection.as_ref()
        {
            config.auto_compaction = runtime.model_auto_compaction(selection)?;
            Some(Retained::from_parts(
                (provider_id.clone(), model_id.clone()),
                DataRetention::default(),
            ))
        } else {
            None
        };
        let read = self.prepare_history_read(&runtime.id, &id)?;
        let logical_read = record.public_id.as_ref().and_then(|public_id| {
            let link = self
                .conversation_links
                .iter()
                .find(|link| &link.id == public_id)?;
            let tail = link.segments.last()?;
            if tail.native_conversation_id != id || tail.runtime_instance_id != runtime.id {
                return None;
            }
            let origin = link.segments.first()?;
            match self
                .prepare_cold_conversation_read(&origin.runtime_instance_id, public_id)
                .ok()?
            {
                conversation_history::ConversationRead::Load(request) => Some(request),
                _ => None,
            }
        });
        let conversation_id = id.clone();
        let handle = record.handle.clone();
        let restart_runtime = runtime.clone();
        let launch_health = self.launch_health();
        let worker = Background::spawn(
            "velune-detached-attach",
            self.owner_waker(OwnerEvent::Detached),
            move || {
                let status =
                    config
                        .execution
                        .inspect_detached(&record.handle)
                        .map_err(|error| {
                            runtime_execution::environment_operation_error(
                                "远端轮次状态检查",
                                error.code(),
                                &error,
                            )
                        })?;
                match status.status {
                    DetachedSessionState::Missing
                    | DetachedSessionState::Finished
                    | DetachedSessionState::Terminated => {
                        return Ok(Attachment::Finished(read.load()));
                    }
                    DetachedSessionState::Running => {}
                    _ => {
                        return Err(RuntimeError::invalid(
                            "客机中保存的轮次身份或事件记录与原轮次不匹配",
                        ));
                    }
                }
                let seed = read
                    .clone()
                    .load()
                    .ok()
                    .map(|loaded| loaded.snapshot.into_retained())
                    .unwrap_or_else(|| {
                        Retained::from_parts(
                            PiProjection::new(ConversationSummary {
                                id: conversation_id,
                                runtime_id: record.runtime_id,
                                cwd: record.cwd,
                                title: velune_conversation::ConversationTitle::Untitled,
                                updated_at_unix_ms: None,
                                created_at_unix_ms: None,
                                native_activity: None,
                                content_version: None,
                                can_rename: false,
                                can_delete: false,
                                parent_conversation_id: None,
                                fork_parent_id: None,
                                initiator: None,
                                native_read_state: None,
                            })
                            .snapshot
                            .expect("new projection"),
                            DataRetention::default(),
                        )
                    });
                let native = NativeSession::attach_detached(
                    config,
                    &record.handle,
                    seed,
                    selection,
                    record.effort.clone(),
                )
                .map_err(|error| {
                    runtime_execution::environment_operation_error(
                        "远端轮次重新连接",
                        error.code(),
                        &error,
                    )
                })?;
                Ok(match native {
                    Some(mut native) => {
                        executable_health::configure_native_restart(
                            launch_health,
                            &restart_runtime,
                            &mut native,
                        );
                        Attachment::Running(
                            Box::new(native),
                            logical_read.map(|request| Box::new(request.load())),
                        )
                    }
                    None => Attachment::Finished(read.load()),
                })
            },
        )?;
        Ok(Pending {
            id,
            handle,
            runtime,
            capture,
            worker,
        })
    }

    pub(super) fn finish_detached_attachment(
        &mut self,
        pending: Pending,
        result: Result<Attachment, RuntimeError>,
    ) -> Result<(), RuntimeError> {
        let Some(record) = self.detached_turns.records.get(&pending.id) else {
            return Ok(());
        };
        if record.handle != pending.handle {
            return Ok(());
        }
        let current = self
            .resolve_runtime_address(&pending.runtime.id)
            .configured_instance()?;
        if *current != pending.runtime
            || self.resolve_runtime_execution(current)? != pending.capture.execution
        {
            drop(result);
            self.detached_turns.queue(&pending.id);
            return Ok(());
        }
        let selection = record.selection.clone();
        let public_id = record.public_id.clone();
        let addressed_id = public_id.as_deref().unwrap_or(&pending.id);
        let (native, logical) = match result? {
            Attachment::Running(native, logical) => (native, logical),
            Attachment::Finished(history) => {
                let history = self.finish_history_read(history?)?;
                let current_link = public_id
                    .as_ref()
                    .and_then(|id| self.conversation_links.iter().find(|link| &link.id == id));
                let target = std::iter::once(&self.session)
                    .chain(&self.parked)
                    .find(|session| {
                        session.presents(addressed_id)
                            && !session.executing()
                            && matches!(&session.active_state, ActiveState::History(snapshot)
                            if snapshot.conversation.id == pending.id)
                            && session
                                .logical_projection
                                .as_ref()
                                .map(|projection| &projection.link)
                                == current_link
                    })
                    .map(|session| session.key);
                self.detached_turns.store(&pending.id, None)?;
                if let Some(key) = target {
                    let session = std::iter::once(&mut self.session)
                        .chain(&mut self.parked)
                        .find(|session| session.key == key)
                        .expect("history target remains on the owner");
                    session.set_history(history);
                    session.source = None;
                }
                return Ok(());
            }
        };
        let logical = logical
            .map(|history| {
                self.finish_loaded_history(*history)
                    .map(|(_, projection, _)| projection)
            })
            .transpose()?
            .flatten();
        if public_id.is_some() && logical.is_none() {
            return Err(RuntimeError::invalid("远端轮次的关联会话暂不可读取"));
        }
        let previous = self.session.key;
        self.focus_conversation(addressed_id);
        if self.session.executing() {
            self.focus_key(previous);
            return Err(RuntimeError::busy());
        }
        self.session.source = None;
        self.session.logical_projection = logical;
        self.session.model_selection = Some(selection);
        self.session.saved_detached_turn = Some(pending.id.clone());
        self.install_execution(
            ActiveState::Native(native),
            execution::SessionExecution::native(pending.runtime).with_capture(pending.capture),
        );
        self.detached_turns.errors.remove(&pending.id);
        self.focus_key(previous);
        Ok(())
    }
}
