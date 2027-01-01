use super::*;
use crate::local::session::Session;

mod copy;

pub(crate) struct ForkRead(ForkInput);

enum ForkInput {
    Cohub(Box<CohubForkRead>),
    Translation(Box<super::translation::TranslationWork>),
    Copy(Box<ForkCopyWork>, String),
    Native {
        read: browsing::HistoryRead,
        runtime_id: String,
        conversation_id: String,
        message_id: String,
    },
}

pub(crate) struct LoadedFork(ForkOutput);

enum ForkOutput {
    Cohub(LoadedCohubFork),
    Translation(super::translation::LoadedTranslation),
    Copy(Box<Result<LoadedForkCopy, NativeForkFailure>>, String),
    Native {
        history: browsing::LoadedHistory,
        runtime_id: String,
        conversation_id: String,
        message_id: String,
    },
}

impl ForkRead {
    pub(crate) fn load(self) -> Result<LoadedFork, RuntimeError> {
        let output = match self.0 {
            ForkInput::Cohub(work) => ForkOutput::Cohub(work.load()?),
            ForkInput::Translation(work) => ForkOutput::Translation(work.load()?),
            ForkInput::Copy(work, message_id) => {
                ForkOutput::Copy(Box::new(work.load()), message_id)
            }
            ForkInput::Native {
                read,
                runtime_id,
                conversation_id,
                message_id,
            } => {
                let history = read.load_with_context(&conversation_id, None)?;
                ForkOutput::Native {
                    history,
                    runtime_id,
                    conversation_id,
                    message_id,
                }
            }
        };
        Ok(LoadedFork(output))
    }
}

pub(crate) enum ForkStep {
    Completed(Box<crate::SnapshotResult>),
    Read(ForkRead),
}

impl ForkStep {
    fn completed(result: crate::SnapshotResult) -> Self {
        Self::Completed(Box::new(result))
    }
}

impl LoadedFork {
    pub(crate) fn created_in_worker(&self) -> bool {
        match &self.0 {
            ForkOutput::Cohub(_) => true,
            ForkOutput::Copy(copy, _) => copy.as_ref().is_ok(),
            _ => false,
        }
    }
}

struct CohubForkRead {
    source: super::super::runtime_source::RuntimeSourceKey,
    config: velune_agent_runtime::cohub::CohubConfig,
    preparation: super::super::runtime_execution::ExecutionPreparation,
    native_id: String,
    turn_id: String,
    older_source: Option<browsing::HistoryRead>,
    title: String,
    human_initiated: bool,
}

struct LoadedCohubFork {
    source: super::super::runtime_source::RuntimeSourceKey,
    space_id: String,
    history: super::super::browsing::HistorySnapshot,
    human_initiated: bool,
}

impl CohubForkRead {
    fn load(mut self) -> Result<LoadedCohubFork, RuntimeError> {
        if let Some(key) = self.preparation.prepare()? {
            self.config.resources_directory = key.directory().to_owned();
        }
        if let Some(read) = self.older_source {
            let loaded = read.load()?;
            if !loaded.snapshot.messages.iter().any(|message| {
                message.completed && cohub_fork_turn_id(message) == Some(self.turn_id.as_str())
            }) {
                return Err(fork_source_changed());
            }
        }
        let (space_id, read) = velune_agent_runtime::cohub::fork_conversation(
            &self.config,
            self.source.runtime_id(),
            &self.native_id,
            &self.turn_id,
            &self.title,
        )
        .map_err(|error| {
            if error.code() == "fork_created" {
                RuntimeError::operation_indeterminate(error.to_string())
            } else {
                RuntimeError::context("Cohub 会话分叉", error)
            }
        })?;
        Ok(LoadedCohubFork {
            source: self.source,
            space_id,
            history: browsing::HistorySnapshot::from_cohub_fork(read),
            human_initiated: self.human_initiated,
        })
    }
}

pub(super) struct NativeForkFailure {
    pub(super) error: RuntimeError,
    copied: bool,
}
impl From<RuntimeError> for NativeForkFailure {
    fn from(error: RuntimeError) -> Self {
        Self {
            error,
            copied: false,
        }
    }
}

pub(super) struct ForkCopyWork {
    source: runtime_source::RuntimeSourceKey,
    conversation: String,
    copy: ForkCopy,
}

enum ForkCopy {
    Pi {
        config: Box<pi::Config>,
        read: browsing::HistoryRead,
        native_id: String,
        entry: String,
        through: Option<String>,
        selection: Option<crate::ModelSelection>,
    },
    Codex {
        session: Box<Session>,
        native_id: String,
        cwd: Option<PathBuf>,
        through: String,
        edit: bool,
    },
    Claude {
        session: Box<Session>,
        message_id: String,
        edit: bool,
    },
}

pub(in crate::local) struct LoadedForkCopy {
    source: runtime_source::RuntimeSourceKey,
    conversation: String,
    copy: ForkCopyTarget,
}

enum ForkCopyTarget {
    Pi(Box<browsing::LoadedHistory>, Option<crate::ModelSelection>),
    Adapter(Box<Session>),
}

#[derive(Clone, Copy)]
pub(super) enum ForkBoundary {
    ThroughTurn,
    BeforeTurn,
}

fn cohub_fork_turn_id(message: &Message) -> Option<&str> {
    let turn_id = message.id.strip_prefix("cohub-user:")?;
    (message.role == MessageRole::User && message.branch_point.as_deref() == Some(turn_id))
        .then_some(turn_id)
}

pub(super) fn codex_fork_point(
    snapshot: &ConversationSnapshot,
    message_id: &str,
    boundary: ForkBoundary,
) -> Result<String, RuntimeError> {
    let points = CodexForkPoints::new(snapshot);
    match boundary {
        ForkBoundary::ThroughTurn => points.through(message_id).ok_or_else(fork_source_changed),
        ForkBoundary::BeforeTurn => points
            .before(message_id)
            .ok_or_else(|| RuntimeError::invalid("没有可独立复制的上文")),
    }
    .map(str::to_owned)
}

fn native_fork_may_exist(error: &RuntimeError) -> bool {
    matches!(error, RuntimeError::Contract(failure)
        if matches!(failure.code.as_str(), "fork_created" | "fork_outcome_unknown" | "timeout" | "transport"))
}

pub(super) fn fork_source_changed() -> RuntimeError {
    let mut failure = crate::Failure::new(
        crate::FailureClass::Stale,
        "无法在原生历史中确认所选消息，请刷新会话后再分叉。",
    )
    .with_code("fork_source_changed");
    failure.phase = "fork_source_read".into();
    RuntimeError::from(failure)
}

pub(super) fn fork_title(source: &str, existing: &[String]) -> String {
    let (base, first) = source
        .rsplit_once(" (")
        .and_then(|(base, suffix)| {
            suffix
                .strip_suffix(')')
                .and_then(|n| n.parse::<u32>().ok())
                .map(|n| (base, u64::from(n) + 1))
        })
        .unwrap_or((source, 1));
    (first..)
        .map(|n| format!("{base} ({n})"))
        .find(|title| title != source && !existing.contains(title))
        .expect("available fork suffix")
}

impl CoreRuntime {
    pub(in crate::local) fn forkable_turn_users(
        &self,
        snapshot: &ConversationSnapshot,
    ) -> std::collections::BTreeSet<String> {
        if snapshot.conversation.parent_conversation_id.is_some() {
            return Default::default();
        }
        let runtime = self
            .resolve_runtime_address(&snapshot.conversation.runtime_id)
            .configured_instance()
            .ok();
        if let Some(runtime) = runtime.filter(|runtime| runtime.type_id == RuntimeKind::Cohub) {
            return if snapshot.context_runtime_id == snapshot.conversation.runtime_id
                && self.link_of(&snapshot.conversation.id).is_none()
                && self.runtime_execution_enabled(runtime)
            {
                snapshot
                    .messages
                    .iter()
                    .filter(|message| cohub_fork_turn_id(message).is_some())
                    .map(|message| message.id.clone())
                    .collect()
            } else {
                Default::default()
            };
        }
        let link = self.link_of(&snapshot.conversation.id);
        let simple = self.simple_source(&snapshot.conversation.id);
        let branching = runtime.and_then(|runtime| Branching::of(runtime.type_id));
        if (simple && branching.is_none()) || (!simple && !self.translatable(snapshot)) {
            return Default::default();
        }
        let mut points = None;
        let mut execution_ends = None;
        snapshot
            .transcript_turns
            .iter()
            .filter(|turn| !turn.is_running)
            .filter(|turn| {
                let id = &turn.user_message_id;
                let source = if let Some(link) = link.filter(|_| !simple) {
                    let Some((index, _)) = segment_message_id(id, link.segments.len()) else {
                        return false;
                    };
                    Branching::of(link.segments[index].runtime_type_id)
                } else {
                    branching
                };
                match source {
                    Some(Branching::Claude | Branching::Pi) => execution_ends
                        .get_or_insert_with(|| snapshot.execution_ends())
                        .get(id.as_str())
                        .is_some_and(|end| {
                            source == Some(Branching::Claude) || end.record.replay_through.is_some()
                        }),
                    Some(Branching::Codex) => points
                        .get_or_insert_with(|| CodexForkPoints::new(snapshot))
                        .through(id)
                        .is_some(),
                    _ => true,
                }
            })
            .map(|turn| turn.user_message_id.clone())
            .collect()
    }

    pub(in crate::local) fn stamp_forkable_turns(&self, snapshot: &mut ConversationSnapshot) {
        let forkable = self.forkable_turn_users(snapshot);
        for turn in &mut snapshot.transcript_turns {
            turn.can_fork = forkable.contains(&turn.user_message_id);
        }
    }

    pub(in crate::local) fn forkable(&self, snapshot: &ConversationSnapshot) -> bool {
        snapshot.transcript_turns.iter().any(|turn| turn.can_fork)
    }

    pub(crate) fn fork_message(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        let mut read = self.prepare_fork(runtime_id, conversation_id, message_id, true)?;
        loop {
            match self.finish_fork(read.load()?)? {
                ForkStep::Completed(result) => return Ok(*result),
                ForkStep::Read(next) => read = next,
            }
        }
    }

    fn forkable_snapshot(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
    ) -> Result<ConversationSnapshot, RuntimeError> {
        let current = self
            .current_snapshot()
            .filter(|snapshot| {
                snapshot.conversation.id == conversation_id
                    && snapshot.conversation.runtime_id == runtime_id
            })
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        self.check_handoff_input(&current)?;
        let cohub_older = self.session.history_window.as_ref().is_some_and(|window| {
            window.older.is_some()
                && window.source.kind() == RuntimeKind::Cohub
                && !current
                    .messages
                    .iter()
                    .any(|message| message.id == message_id)
                && message_id
                    .strip_prefix("cohub-user:")
                    .is_some_and(|id| !id.is_empty())
        });
        if !cohub_older && !self.forkable_turn_users(&current).contains(message_id) {
            return Err(RuntimeError::invalid("会话当前不能分叉"));
        }
        Ok(current)
    }

    fn native_fork_message_id<'a>(
        &self,
        current: &ConversationSnapshot,
        message_id: &'a str,
    ) -> Option<&'a str> {
        let conversation_id = &current.conversation.id;
        if self.simple_source(conversation_id) {
            Some(if self.link_of(conversation_id).is_some() {
                message_id.strip_prefix("segment-0:").unwrap_or(message_id)
            } else {
                message_id
            })
        } else {
            self.link_of(conversation_id).and_then(|link| {
                let (index, id) = segment_message_id(message_id, link.segments.len())?;
                let segment = &link.segments[index];
                (index + 1 == link.segments.len()
                    && segment.cutoff.is_none()
                    && !segment.deleted
                    && segment.runtime_instance_id == current.context_runtime_id)
                    .then_some(id)
            })
        }
    }

    fn fork_message_with_history(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
        fresh: browsing::HistorySnapshot,
    ) -> Result<ForkStep, RuntimeError> {
        let current = self.forkable_snapshot(runtime_id, conversation_id, message_id)?;
        if self
            .resolve_runtime_address(runtime_id)
            .configured_instance()?
            .type_id
            == RuntimeKind::Cohub
        {
            return Err(RuntimeError::invalid("Cohub 分叉须由历史线程执行"));
        }
        let native_id = self.native_fork_message_id(&current, message_id);
        if let Some(id) = native_id
            && let Some(source) = self.owned_native_snapshot()?
        {
            if let Some(projection) = &self.session.logical_projection
                && let Some((index, segment)) = projection.active_segment(&fresh.conversation.id)
            {
                projection
                    .verify_tail(index, &source.messages)
                    .map_err(continuation::SegmentGap::into_error)?;
                continuation::verify_segment(segment, &fresh.messages)
                    .map_err(continuation::SegmentGap::into_error)?;
            }
            match self.native_fork_message(&source, id, fresh) {
                Ok(work) => {
                    return Ok(ForkStep::Read(ForkRead(ForkInput::Copy(
                        Box::new(work),
                        message_id.to_owned(),
                    ))));
                }
                Err(NativeForkFailure {
                    error,
                    copied: true,
                }) => return Err(error),
                Err(NativeForkFailure { error, .. }) => {
                    if matches!(
                        error,
                        RuntimeError::Busy(_) | RuntimeError::OutstandingWork(_)
                    ) || matches!(&error, RuntimeError::Contract(failure) if failure.code == "fork_source_changed")
                    {
                        return Err(error);
                    }
                    tracing::warn!(target:"velune_application", event="conversation_fork_fallback", detail=%error);
                }
            }
        }
        self.translation_fork_read(current, message_id)
            .map(ForkStep::Read)
    }

    fn translation_fork_read(
        &self,
        current: ConversationSnapshot,
        message_id: &str,
    ) -> Result<ForkRead, RuntimeError> {
        let selection = self.session.model_selection.clone().flatten().or_else(|| {
            current
                .model_record_key
                .clone()
                .map(|model_record_key| crate::ModelSelection::Managed { model_record_key })
        });
        let target = current.context_runtime_id.clone();
        let work = self.prepare_translation(
            current,
            message_id,
            &target,
            super::translation::TranslationAction::Fork { selection },
        )?;
        Ok(ForkRead(ForkInput::Translation(Box::new(work))))
    }

    #[allow(
        clippy::result_large_err,
        reason = "The fork result is already boxed for transport and carries both the original error and copy progress"
    )]
    fn native_fork_message(
        &mut self,
        current: &ConversationSnapshot,
        message_id: &str,
        fresh: browsing::HistorySnapshot,
    ) -> Result<ForkCopyWork, NativeForkFailure> {
        let runtime_id = current.context_runtime_id.as_str();
        let branching = Branching::of(
            self.resolve_runtime_address(runtime_id)
                .configured_instance()?
                .type_id,
        )
        .ok_or_else(|| RuntimeError::invalid("此运行时不提供原生会话分叉"))?;
        let native_id = &current.conversation.id;
        if fresh.conversation.id != *native_id || fresh.conversation.runtime_id != runtime_id {
            return Err(fork_source_changed().into());
        }
        let users: Vec<&Message> = fresh
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::User)
            .collect();
        let (ordinal, expected) = current
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::User)
            .enumerate()
            .find(|(_, message)| message.id == message_id)
            .ok_or_else(|| RuntimeError::invalid("会话中没有这条用户消息"))?;
        let ordinal = match branching {
            Branching::Claude => claude_fork_user_index(current, &users, ordinal, expected)
                .ok_or_else(fork_source_changed)?,
            Branching::Pi => users
                .iter()
                .position(|message| message.id == expected.id)
                .ok_or_else(fork_source_changed)?,
            Branching::Codex => users
                .iter()
                .position(|message| {
                    message.id == expected.id
                        && message.branch_point == expected.branch_point
                        && message.same_input_content(expected)
                })
                .ok_or_else(fork_source_changed)?,
        };
        verify_execution_fork(
            current,
            message_id,
            &fresh,
            &users[ordinal].id,
            &users,
            branching,
        )?;
        let message_id = users[ordinal].id.clone();
        let selection = self.session.model_selection.clone().unwrap_or_else(|| {
            fresh
                .model_record_key
                .clone()
                .map(|model_record_key| crate::ModelSelection::Managed { model_record_key })
        });
        let through = if branching == Branching::Pi {
            Some(
                fresh
                    .executions
                    .record(&message_id)
                    .and_then(|record| record.replay_through.clone())
                    .ok_or_else(fork_source_changed)?,
            )
        } else {
            None
        };
        self.prepare_fork_copy(&fresh, &message_id, selection, through, false)
            .map_err(Into::into)
    }

    fn next_fork_title(&self, source: &ConversationSnapshot) -> String {
        let mut titles: Vec<String> = self
            .cached_sources()
            .into_iter()
            .map(|item| item.summary.title.display_text().to_owned())
            .collect();
        titles.extend(
            std::iter::once(&self.session)
                .chain(&self.parked)
                .filter_map(|session| session.projected())
                .map(|snapshot| snapshot.conversation.title.display_text().to_owned()),
        );
        fork_title(source.conversation.title.display_text(), &titles)
    }

    pub(crate) fn prepare_fork(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
        human_initiated: bool,
    ) -> Result<ForkRead, RuntimeError> {
        self.ensure_writer_reaped(runtime_id, conversation_id)?;
        let source = self.conversation_source_address(runtime_id, conversation_id)?;
        let runtime_id = source.source_runtime_id.as_str();
        let current = self.forkable_snapshot(runtime_id, conversation_id, message_id)?;
        if self
            .resolve_runtime_address(runtime_id)
            .configured_instance()?
            .type_id
            == RuntimeKind::Cohub
        {
            return self
                .prepare_cohub_fork(&current, message_id, human_initiated)
                .map(|work| ForkRead(ForkInput::Cohub(Box::new(work))));
        }
        let Some(source) = self
            .session
            .projected()
            .filter(|_| self.native_fork_message_id(&current, message_id).is_some())
        else {
            return self.translation_fork_read(current, message_id);
        };
        if Branching::of(
            self.resolve_runtime_address(&source.context_runtime_id)
                .configured_instance()?
                .type_id,
        )
        .is_none()
        {
            return self.translation_fork_read(current, message_id);
        }
        let read =
            self.prepare_history_read(&source.context_runtime_id, &source.conversation.id)?;
        Ok(ForkRead(ForkInput::Native {
            read,
            runtime_id: runtime_id.into(),
            conversation_id: conversation_id.into(),
            message_id: message_id.into(),
        }))
    }

    fn prepare_cohub_fork(
        &mut self,
        current: &ConversationSnapshot,
        message_id: &str,
        human_initiated: bool,
    ) -> Result<CohubForkRead, RuntimeError> {
        let runtime_id = &current.conversation.runtime_id;
        let conversation_id = &current.conversation.id;
        let selected = current
            .messages
            .iter()
            .find(|message| message.id == message_id);
        let (turn_id, older_source) = if let Some(message) = selected {
            (
                cohub_fork_turn_id(message).ok_or_else(fork_source_changed)?,
                None,
            )
        } else {
            let id = message_id
                .strip_prefix("cohub-user:")
                .ok_or_else(fork_source_changed)?;
            (
                id,
                Some(self.prepare_history_read(runtime_id, conversation_id)?),
            )
        };
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .configured_instance()?;
        let native_id = conversation_id
            .strip_prefix(&format!("{runtime_id}:"))
            .ok_or_else(|| RuntimeError::invalid_conversation_id(conversation_id, runtime_id))?;
        let source = self.runtime_source_key(runtime)?;
        let (config, preparation) = self.prepare_cohub_execution(runtime)?;
        Ok(CohubForkRead {
            source,
            config,
            preparation,
            native_id: native_id.into(),
            turn_id: turn_id.into(),
            older_source,
            title: self.next_fork_title(current),
            human_initiated,
        })
    }

    pub(crate) fn finish_fork(&mut self, fork: LoadedFork) -> Result<ForkStep, RuntimeError> {
        match fork.0 {
            ForkOutput::Cohub(fork) => self.finish_cohub_fork(fork).map(ForkStep::completed),
            ForkOutput::Translation(fork) => self.finish_translation(fork).map(ForkStep::completed),
            ForkOutput::Copy(copy, message_id) => {
                let current = self
                    .current_snapshot()
                    .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
                match *copy {
                    Ok(copy) => {
                        self.install_fork_copy(copy)?;
                        self.name_fork(&current)?;
                        self.snapshot_result().map(ForkStep::completed)
                    }
                    Err(NativeForkFailure {
                        error,
                        copied: true,
                    }) => Err(error),
                    Err(NativeForkFailure { error, .. }) => {
                        tracing::warn!(target: "velune_application", event = "conversation_fork_fallback", detail = %error);
                        self.translation_fork_read(current, &message_id)
                            .map(ForkStep::Read)
                    }
                }
            }
            ForkOutput::Native {
                history,
                runtime_id,
                conversation_id,
                message_id,
            } => {
                let fresh = self.finish_history_read(history)?;
                self.fork_message_with_history(&runtime_id, &conversation_id, &message_id, fresh)
            }
        }
    }

    fn finish_cohub_fork(
        &mut self,
        fork: LoadedCohubFork,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        use velune_conversation::ConversationInitiator::Human;
        let LoadedCohubFork {
            source,
            space_id,
            history,
            human_initiated,
        } = fork;
        if !source.is_current(self) {
            return Err(RuntimeError::operation_indeterminate(
                "Cohub 已创建分叉，会话来源已改变，请从列表查找分叉",
            ));
        }
        // Cohub can copy the parent's explicit initiator into the child.
        if human_initiated && history.conversation.initiator != Some(Human) {
            self.record_conversation_initiator(&history.conversation.id, Human)
                .map_err(|error| {
                    RuntimeError::operation_indeterminate(format!(
                        "Cohub 已创建分叉 {}，但保存发起身份失败：{error}",
                        history.conversation.id
                    ))
                })?;
        }
        self.register_cohub_fork(source, &space_id, &history.conversation)?;
        self.focus_new();
        self.present_history(history, None);
        self.snapshot_result()
    }

    pub(super) fn name_fork(&mut self, source: &ConversationSnapshot) -> Result<(), RuntimeError> {
        let title = self.next_fork_title(source);
        let rename = match &mut self.session.active_state {
            ActiveState::Pi(session) => session.set_name_confirmed(&title).map_err(Into::into),
            state => state
                .live_mut()
                .ok_or_else(|| RuntimeError::invalid("分叉会话尚不可命名"))?
                .rename(&title),
        };
        rename.map_err(|error| RuntimeError::context("分叉会话命名", error))?;
        self.sync_projection()?;
        self.session.refresh_pending_native_fork()?;
        Ok(())
    }
}
