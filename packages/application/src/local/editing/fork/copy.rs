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
                entry,
                through,
                selection,
            } => {
                use velune_agent_runtime::history::PiForkBoundary;
                let boundary = match &through {
                    Some(through) => PiForkBoundary::ThroughTurn {
                        user: &entry,
                        through,
                    },
                    None => PiForkBoundary::BeforeEntry(&entry),
                };
                let location =
                    pi_location::PiLocation::resolve(&config, self.source.runtime_id(), &native_id)
                        .map_err(fork_copy_failed)?;
                let target = velune_agent_runtime::history::fork_pi_session(
                    &config,
                    location.path(),
                    boundary,
                )
                .map_err(super::super::super::native_composition::fork_failure)
                .map_err(fork_copy_failed)?;
                let history = read
                    .with_native_id(target.to_string_lossy().into_owned())
                    .load()
                    .map_err(|error| created_fork_error(&target.display().to_string(), error))
                    .map_err(fork_copy_failed)?;
                ForkCopyTarget::Pi(Box::new(history), selection)
            }
            ForkCopy::Codex {
                mut session,
                native_id,
                cwd,
                through,
                edit,
            } => {
                let ActiveState::Native(native) = &mut session.active_state else {
                    unreachable!("prepared Codex connection");
                };
                native
                    .fork_codex_from(
                        &native_id,
                        cwd.as_deref(),
                        self.source.runtime_id(),
                        &through,
                    )
                    .map_err(super::super::super::native_composition::fork_failure)
                    .map_err(fork_copy_failed)?;
                if edit {
                    native.prepare_fork_turn().map_err(|error| {
                        let id = native
                            .snapshot()
                            .map_or("", |snapshot| &snapshot.conversation.id);
                        fork_copy_failed(created_fork_error(id, error))
                    })?;
                }
                ForkCopyTarget::Adapter(session)
            }
            ForkCopy::Claude {
                mut session,
                message_id,
                edit,
            } => {
                let ActiveState::Native(native) = &mut session.active_state else {
                    unreachable!("prepared Claude connection");
                };
                let retained = session.resumed_history.take().ok_or_else(|| {
                    fork_copy_failed(RuntimeError::invalid("分叉缺少已确认的原生区间"))
                })?;
                native
                    .install_mutation_history(retained.snapshot.into_retained())
                    .map_err(|error| {
                        fork_copy_failed(RuntimeError::context("原生分叉版本", error))
                    })?;
                if edit {
                    native.branch(&message_id, EditPlacement::Fork)
                } else {
                    native.fork_through(&message_id)
                }
                .map_err(super::super::super::native_composition::fork_failure)
                .map_err(fork_copy_failed)?;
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

fn fork_copy_failed(error: RuntimeError) -> NativeForkFailure {
    NativeForkFailure {
        copied: native_fork_may_exist(&error),
        error,
    }
}

fn created_fork_error(id: &str, error: impl std::fmt::Display) -> RuntimeError {
    let failure = crate::Failure::new(
        crate::FailureClass::Defect,
        format!("分叉 {id} 已创建，但执行准备失败：{error}"),
    )
    .with_code("fork_created");
    RuntimeError::from(failure)
}

impl CoreRuntime {
    pub(in crate::local::editing) fn prepare_fork_copy(
        &mut self,
        fresh: &browsing::HistorySnapshot,
        message_id: &str,
        selection: Option<crate::ModelSelection>,
        pi_through: Option<String>,
        edit: bool,
    ) -> Result<ForkCopyWork, RuntimeError> {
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
                entry: pi_entry(message_id)
                    .ok_or_else(fork_source_changed)?
                    .to_owned(),
                through: pi_through,
                selection,
            },
            Branching::Codex => {
                let boundary = if edit {
                    ForkBoundary::BeforeTurn
                } else {
                    ForkBoundary::ThroughTurn
                };
                let through = codex_fork_point(fresh, message_id, boundary)?;
                let session = self.prepare_separate_fork_session(|core| {
                    core.prepare_codex_fork_connection(fresh.try_clone()?, selection.as_ref())
                })?;
                ForkCopy::Codex {
                    session,
                    native_id: native_id.to_owned(),
                    cwd: fresh.conversation.cwd.as_deref().map(PathBuf::from),
                    through,
                    edit,
                }
            }
            Branching::Claude => {
                let session = self.prepare_separate_fork_session(|core| {
                    core.prepare_with_selection(fresh.try_clone()?, selection.as_ref(), false)
                })?;
                ForkCopy::Claude {
                    session,
                    message_id: message_id.to_owned(),
                    edit,
                }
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
        self.session.refresh_pending_native_fork()
    }
}
