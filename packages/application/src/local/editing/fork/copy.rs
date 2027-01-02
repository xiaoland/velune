use super::*;

impl ForkCopyWork {
    #[allow(
        clippy::result_large_err,
        reason = "The fork result is already boxed for transport and carries both the original error and copy progress"
    )]
    pub(in crate::local::editing) fn load(self) -> Result<LoadedForkCopy, NativeForkFailure> {
        let copy = match self.copy {
            ForkCopy::Pi {
                config,
                read,
                native_id,
                point,
                selection,
            } => {
                let location =
                    pi_location::PiLocation::resolve(&config, self.source.runtime_id(), &native_id)
                        .map_err(NativeForkFailure::from)?;
                let target = point
                    .copy_pi(&config, location.path(), None)
                    .map_err(NativeForkFailure::from_native)?;
                let history = read
                    .with_native_id(target.to_string_lossy().into_owned())
                    .load()
                    .map_err(|error| {
                        NativeForkFailure::after_copy(created_fork_error(
                            &target.display().to_string(),
                            error,
                        ))
                    })?;
                ForkCopyTarget::Pi(Box::new(history), selection)
            }
            ForkCopy::Codex {
                mut session,
                native_id,
                cwd,
                point,
            } => {
                let ActiveState::Native(native) = &mut session.active_state else {
                    unreachable!("prepared Codex connection");
                };
                point
                    .copy_codex(native, &native_id, cwd.as_deref(), self.source.runtime_id())
                    .map_err(NativeForkFailure::from_native)?;
                if point.operation() == HistoryOperation::Edit(EditPlacement::Fork) {
                    native.prepare_fork_turn().map_err(|error| {
                        let id = native
                            .snapshot()
                            .map_or("", |snapshot| &snapshot.conversation.id);
                        NativeForkFailure::after_copy(created_fork_error(id, error))
                    })?;
                }
                ForkCopyTarget::Adapter(session)
            }
            ForkCopy::Claude { mut session, point } => {
                let ActiveState::Native(native) = &mut session.active_state else {
                    unreachable!("prepared Claude connection");
                };
                let retained = session.resumed_history.take().ok_or_else(|| {
                    NativeForkFailure::from(RuntimeError::invalid("分叉缺少已确认的原生区间"))
                })?;
                native
                    .install_mutation_history(retained.snapshot.into_retained())
                    .map_err(|error| {
                        NativeForkFailure::from(RuntimeError::context("原生分叉版本", error))
                    })?;
                point
                    .copy_claude(native)
                    .map_err(NativeForkFailure::from_native)?;
                ForkCopyTarget::Adapter(session)
            }
        };
        Ok(LoadedForkCopy {
            source: self.source,
            conversation: self.conversation,
            copy,
        })
    }
}

fn created_fork_error(id: &str, error: impl std::fmt::Display + 'static) -> RuntimeError {
    let mut failure = crate::Failure::from(RuntimeError::copy_created_in("fork_prepare", error));
    failure.diagnostics = failure.diagnostics.clone().context(
        &format!("分叉 {id} 已创建，但执行准备失败"),
        &failure.message,
    );
    RuntimeError::from(failure)
}

impl CoreRuntime {
    pub(in crate::local::editing) fn prepare_edit_fork_copy(
        &mut self,
        fresh: &browsing::HistorySnapshot,
        point: NativeHistoryPoint,
        selection: Option<crate::ModelSelection>,
    ) -> Result<ForkCopyWork, RuntimeError> {
        self.prepare_fork_copy(fresh, point, selection)
    }

    pub(in crate::local::editing) fn prepare_fork_copy(
        &mut self,
        fresh: &browsing::HistorySnapshot,
        point: NativeHistoryPoint,
        selection: Option<crate::ModelSelection>,
    ) -> Result<ForkCopyWork, RuntimeError> {
        if !point.copy_source_matches(fresh) {
            return Err(fork_source_changed());
        }
        let conversation = self
            .session
            .conversation_id()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?
            .to_owned();
        let runtime = self
            .resolve_runtime_address(&fresh.context_runtime_id)
            .configured_instance()?
            .clone();
        let source = self.runtime_source_key(&runtime)?;
        let native_id = fresh
            .conversation
            .id
            .strip_prefix(&format!("{}:", runtime.id))
            .ok_or_else(|| {
                RuntimeError::invalid_conversation_id(&fresh.conversation.id, &runtime.id)
            })?;
        let copy = match Branching::of(runtime.type_id)
            .ok_or_else(|| RuntimeError::invalid("此运行时不提供原生分叉"))?
        {
            Branching::Pi => ForkCopy::Pi {
                config: Box::new(self.pi_history_config(&runtime)?),
                read: self.prepare_history_read(&runtime.id, &fresh.conversation.id)?,
                native_id: native_id.to_owned(),
                point,
                selection,
            },
            Branching::Codex => {
                let session = self.prepare_separate_fork_session(|core| {
                    core.prepare_codex_fork_connection(fresh.try_clone()?, selection.as_ref())
                })?;
                ForkCopy::Codex {
                    session,
                    native_id: native_id.to_owned(),
                    cwd: fresh.conversation.cwd.as_deref().map(PathBuf::from),
                    point,
                }
            }
            Branching::Claude => {
                let session = self.prepare_separate_fork_session(|core| {
                    core.prepare_with_selection(fresh.try_clone()?, selection.as_ref(), false)
                })?;
                ForkCopy::Claude { session, point }
            }
        };
        Ok(ForkCopyWork {
            source,
            conversation,
            copy,
        })
    }

    fn prepare_separate_fork_session(
        &mut self,
        prepare: impl FnOnce(&mut Self) -> Result<(), RuntimeError>,
    ) -> Result<Box<Session>, RuntimeError> {
        let source = self.session.key;
        self.focus_new();
        let result = prepare(self);
        if result.is_err() {
            let _ = self.shutdown_active();
        }
        let detached = std::mem::take(&mut self.session);
        self.focus_key(source);
        result.map(|()| Box::new(detached))
    }

    pub(in crate::local::editing) fn install_fork_copy(
        &mut self,
        loaded: LoadedForkCopy,
    ) -> Result<(), RuntimeError> {
        self.open_fork_copy(loaded)?;
        self.session.refresh_pending_native_fork()
    }

    pub(super) fn open_fork_copy(&mut self, loaded: LoadedForkCopy) -> Result<(), RuntimeError> {
        if !loaded.source.is_current(self)
            || self.session.conversation_id() != Some(loaded.conversation.as_str())
        {
            return Err(RuntimeError::operation_indeterminate(
                "原生分叉已创建，来源已改变，请从会话列表打开分叉",
            ));
        }
        let origin = self.session.key;
        match loaded.copy {
            ForkCopyTarget::Adapter(session) => {
                self.focus_new();
                self.session = *session;
                self.adopt_native_mutation_transcript();
            }
            ForkCopyTarget::Pi(history, selection) => {
                let history = self.finish_history_read(*history)?;
                let runtime = self
                    .resolve_runtime_address(loaded.source.runtime_id())
                    .configured_instance()?
                    .clone();
                self.forget_index(&runtime);
                let path = history.conversation.id.clone();
                self.focus_new();
                if let Err(error) = self.prepare_with_selection(history, selection.as_ref(), false)
                {
                    let _ = self.shutdown_active();
                    self.session.unsubmitted_draft = None;
                    self.focus_key(origin);
                    return Err(created_fork_error(&path, error));
                }
            }
        }
        Ok(())
    }
}
