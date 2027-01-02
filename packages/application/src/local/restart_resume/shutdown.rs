use super::*;
use std::thread;
use velune_agent_runtime::version::{ResumeStrategy, variant};

const INTERRUPT_GRACE: Duration = Duration::from_secs(3);
const CLEANUP_GRACE: Duration = Duration::from_secs(12);

pub(in crate::local) fn candidate(session: &session::Session) -> bool {
    if !session.executing()
        || !session.turn_running()
        || session.can_detach_on_shutdown()
        || session.side.is_some()
        || session.unsubmitted_draft.is_some()
        || session.pending_native_fork.is_some()
        || session.cancel_requested
        || session.compacting
        || session.mcp_turn.is_some()
        || session.scheduled_run.is_some()
        || session.pending_shutdown_interaction_count() != 0
    {
        return false;
    }
    let Some((execution, view)) = session.execution().zip(session.projected()) else {
        return false;
    };
    let runtime = &execution.runtime;
    !matches!(variant(runtime.type_id).resume, ResumeStrategy::Unsupported)
        && view.conversation.parent_conversation_id.is_none()
        && view.run_state != RunState::Stopping
        && view.actions.input_access != crate::conversation::InputAccess::ReadOnly
        && match &session.active_state {
            ActiveState::Native(native) if runtime.type_id == RuntimeKind::Codex166 => {
                native.current_codex_turn_id().is_some()
            }
            _ => true,
        }
        && view
            .conversation
            .id
            .strip_prefix(&format!("{}:", runtime.id))
            .is_some_and(|id| !id.is_empty())
        && view.executions.current.as_ref().is_some_and(|activity| {
            !activity.ended
                && view.executions.records.iter().any(|record| {
                    record.id == activity.execution_id && record.kind == ExecutionKind::UserTurn
                })
        })
        && restart_user(session, view).is_some()
}

fn restart_user<'a>(
    session: &'a session::Session,
    view: &'a crate::conversation::ConversationSnapshot,
) -> Option<&'a Message> {
    latest_user(view).or_else(|| {
        let retained = &session.resumed_history.as_ref()?.snapshot;
        (retained.conversation.id == view.conversation.id)
            .then(|| latest_user(retained))
            .flatten()
    })
}

fn interaction_sequence(session: &session::Session) -> u64 {
    match &session.active_state {
        ActiveState::Native(native) => native.live_interaction_sequence(),
        ActiveState::Pi(pi) => pi.interaction_sequence(),
        _ => 0,
    }
}

enum Cancellation {
    Ready,
    Requested,
    Interrupted,
    Ineligible,
}

struct Candidate {
    turn: RestartResumeTurn,
    reader: browsing::HistoryRead,
    activity_id: String,
    anchor: NativeAnchor,
    interaction_sequence: u64,
    state: Cancellation,
}

enum NativeAnchor {
    CodexTurn(String),
    ClaudePrompt(String),
    PiPrompt { users: usize, text: Vec<String> },
}

fn prompt_text(message: &Message) -> Vec<String> {
    message
        .blocks
        .iter()
        .filter_map(|block| match block {
            crate::conversation::MessageBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

impl NativeAnchor {
    fn matches(&self, loaded: &browsing::LoadedHistory) -> bool {
        match self {
            Self::CodexTurn(id) => loaded
                .native_turns
                .last()
                .is_some_and(|(last, outcome)| id == last && interrupted(*outcome)),
            Self::ClaudePrompt(id) => {
                latest_user(&loaded.snapshot).is_some_and(|message| message.id == *id)
            }
            Self::PiPrompt { users, text } => {
                let view = &loaded.snapshot;
                view.messages
                    .iter()
                    .filter(|message| message.role == MessageRole::User)
                    .count()
                    == *users
                    && latest_user(view).is_some_and(|message| prompt_text(message) == *text)
            }
        }
    }
}

#[derive(Default)]
pub(in crate::local) struct Shutdown {
    candidates: BTreeMap<session::SessionKey, Candidate>,
    cleanup_error: Option<RuntimeError>,
}

impl CoreRuntime {
    pub(in crate::local) fn note_restart_cleanup_failure(&mut self, error: &RuntimeError) {
        if let Some(shutdown) = &mut self.restart_shutdown {
            shutdown
                .cleanup_error
                .get_or_insert_with(|| RuntimeError::context_error("重启退出的运行时清理", error));
        }
    }

    fn capture_restart_turn(&self) -> Result<Candidate, RuntimeError> {
        let session = &self.session;
        let execution = session.execution().expect("candidate execution");
        let runtime = &execution.runtime;
        let view = session.projected().expect("candidate snapshot");
        let activity = view
            .executions
            .current
            .as_ref()
            .expect("candidate activity");
        let context = match &execution.captured {
            Some(captured) => self.execution_context_from(runtime, &captured.execution)?,
            None => self.execution_context(runtime)?,
        };
        let native_conversation_id = view.conversation.id.clone();
        let reader = self.prepare_history_read(&runtime.id, &native_conversation_id)?;
        if reader.source() != &self.session_execution_source(execution)? {
            return Err(RuntimeError::invalid("原执行的历史来源已改变"));
        }
        let origin = session
            .logical_projection
            .as_ref()
            .map_or(&view.conversation, |p| &p.origin);
        let saved_link = session
            .logical_projection
            .as_ref()
            .map(|p| link_digest(&p.link))
            .transpose()?;
        let user = restart_user(session, view).expect("candidate user prompt");
        let anchor = match &session.active_state {
            ActiveState::Native(native) => native.current_codex_turn_id().map_or_else(
                || NativeAnchor::ClaudePrompt(user.id.clone()),
                |id| NativeAnchor::CodexTurn(id.to_owned()),
            ),
            _ => NativeAnchor::PiPrompt {
                users: self.native_snapshot().map_or(0, |snapshot| {
                    snapshot
                        .messages
                        .iter()
                        .filter(|message| message.role == MessageRole::User)
                        .count()
                }),
                text: prompt_text(user),
            },
        };
        let settings = user.turn_settings.as_ref();
        let analytics = session.turn_analytics.as_ref();
        Ok(Candidate {
            turn: RestartResumeTurn {
                runtime_id: runtime.id.clone(),
                kind: runtime.type_id,
                native_conversation_id,
                public_id: session
                    .conversation_id()
                    .expect("candidate conversation identity")
                    .to_owned(),
                origin_runtime_id: origin.runtime_id.clone(),
                link_digest: saved_link,
                source: context.into(),
                selection: session.model_selection.clone().flatten(),
                effort: analytics
                    .and_then(|tracker| tracker.effort.clone())
                    .or_else(|| settings.and_then(|settings| settings.effort.clone())),
                permission_mode: analytics
                    .and_then(|tracker| tracker.permission_mode.clone())
                    .or_else(|| settings.and_then(|settings| settings.permission_mode.clone())),
                history_digest: String::new(),
                resume_pending: true,
                queue: session.send_queue.restart_entries(),
            },
            reader,
            activity_id: activity.id.clone(),
            anchor,
            interaction_sequence: interaction_sequence(session),
            state: Cancellation::Ready,
        })
    }

    pub(in crate::local) fn persist_native_queue_head(
        &self,
        head: follow_up::QueuedTurn,
    ) -> Result<(), RuntimeError> {
        let mut turn = self.capture_restart_turn()?.turn;
        turn.resume_pending = false;
        turn.queue = self.session.send_queue.recovered_tail();
        turn.queue.push_front(head);
        store_ledger(&self.options.home_directory, vec![turn])
    }

    pub(in crate::local) fn observe_restart_shutdown(&mut self) {
        let Some(candidate) = self
            .restart_shutdown
            .as_mut()
            .and_then(|shutdown| shutdown.candidates.get_mut(&self.session.key))
        else {
            return;
        };
        if matches!(candidate.state, Cancellation::Ineligible)
            || self.session.active_state.live().is_none()
        {
            return;
        }
        if self.session.pending_shutdown_interaction_count() != 0
            || interaction_sequence(&self.session) != candidate.interaction_sequence
        {
            candidate.state = Cancellation::Ineligible;
            warn(&candidate.turn, "取消期间运行时提出了新的实时审批");
            return;
        }
        let Some(view) = self.session.projected() else {
            return;
        };
        let Some(activity) = view.executions.current.as_ref() else {
            return;
        };
        if activity.id != candidate.activity_id {
            candidate.state = Cancellation::Ineligible;
        } else if activity.ended {
            let outcome = view
                .executions
                .records
                .iter()
                .find(|record| record.id == activity.execution_id)
                .and_then(|record| record.outcome);
            candidate.state = if matches!(
                candidate.state,
                Cancellation::Requested | Cancellation::Interrupted
            ) && interrupted(outcome)
            {
                Cancellation::Interrupted
            } else {
                warn(&candidate.turn, "原轮次未以重启取消所需的中断状态结束");
                Cancellation::Ineligible
            };
        }
    }

    fn request_restart_interrupt(&mut self, deadline: Instant) {
        if self.session.has_pending_execution() {
            return;
        }
        let Some(candidate) = self
            .restart_shutdown
            .as_mut()
            .and_then(|shutdown| shutdown.candidates.get_mut(&self.session.key))
        else {
            return;
        };
        if !matches!(candidate.state, Cancellation::Ready) {
            return;
        }
        let result = match &mut self.session.active_state {
            ActiveState::Native(native) => native
                .cancel_for_restart(deadline)
                .map_err(|error| RuntimeError::context("原生重启取消", error)),
            ActiveState::Pi(pi) => pi
                .cancel()
                .map_err(|error| RuntimeError::context("Pi 重启取消", error)),
            _ => Err(RuntimeError::invalid("原生连接已释放")),
        };
        match result {
            Ok(()) => {
                candidate.state = Cancellation::Requested;
                self.session.cancel_requested = true;
                self.session.send_queue.pause_after_stop();
            }
            Err(error) => {
                candidate.state = Cancellation::Ineligible;
                warn(&candidate.turn, error);
            }
        }
    }

    pub fn close_stopping_work_for_restart(
        &mut self,
        reap_deadline: Instant,
    ) -> Result<(), RuntimeError> {
        self.restart_shutdown = Some(Shutdown::default());
        let result = self.run_restart_shutdown(reap_deadline);
        self.restart_shutdown = None;
        result
    }

    fn advance_restart_shutdown(&mut self) {
        if let Err(error) = self.drain_sessions() {
            tracing::warn!(target: "velune_application", event = "restart_shutdown_poll_failed", detail = %error);
        }
    }

    fn run_restart_shutdown(&mut self, reap_deadline: Instant) -> Result<(), RuntimeError> {
        self.for_each_session(|core| {
            if candidate(&core.session) {
                match core.capture_restart_turn() {
                    Ok(candidate) => {
                        core.restart_shutdown.as_mut().expect("shutdown transaction")
                            .candidates.insert(core.session.key, candidate);
                    }
                    Err(error) => tracing::warn!(target: "velune_application", event = "restart_resume_capture_failed", detail = %error),
                }
            }
            Ok(())
        })?;
        self.advance_restart_shutdown();
        let deadline = Instant::now() + INTERRUPT_GRACE;
        while Instant::now() < deadline
            && self
                .restart_shutdown
                .as_ref()
                .expect("shutdown transaction")
                .candidates
                .values()
                .any(|candidate| {
                    matches!(
                        candidate.state,
                        Cancellation::Ready | Cancellation::Requested
                    )
                })
        {
            self.for_each_session(|core| {
                core.request_restart_interrupt(deadline);
                Ok(())
            })?;
            thread::sleep(POLL_INTERVAL);
            self.advance_restart_shutdown();
        }
        self.for_each_session(|core| {
            if matches!(core.session.active_state, ActiveState::Pi(_)) {
                core.session.pi_cleanup_required = true;
            }
            Ok(())
        })?;
        let deadline = Instant::now() + CLEANUP_GRACE;
        loop {
            self.advance_restart_shutdown();
            if !self.has_pending_execution()
                && !std::iter::once(&self.session)
                    .chain(&self.parked)
                    .any(|session| session.pi_cleanup_required)
            {
                break;
            }
            if Instant::now() >= deadline {
                return Err(RuntimeError::operation_indeterminate(
                    "重启退出未能在期限内收回运行时进程",
                ));
            }
            thread::sleep(POLL_INTERVAL);
        }
        self.for_each_session(Self::close_active)?;
        self.wait_for_reaps(reap_deadline)?;
        self.parked.clear();
        let shutdown = self
            .restart_shutdown
            .as_mut()
            .expect("shutdown transaction");
        if let Some(error) = shutdown.cleanup_error.take() {
            return Err(error);
        }
        let candidates = std::mem::take(&mut shutdown.candidates);
        let mut turns = Vec::new();
        for (
            _,
            Candidate {
                mut turn,
                reader,
                state,
                anchor,
                ..
            },
        ) in candidates
        {
            if !matches!(state, Cancellation::Interrupted) {
                if matches!(state, Cancellation::Ready | Cancellation::Requested) {
                    warn(&turn, "优雅取消未在期限内确认原轮次终态");
                }
                continue;
            }
            let saved = reader.load().and_then(|loaded| {
                if !loaded.source().is_current(self) || !anchor.matches(&loaded) {
                    return Err(RuntimeError::invalid("原生历史未确认原轮次已中断"));
                }
                history_digest(&loaded)
            });
            match saved {
                Ok(digest) => {
                    turn.history_digest = digest;
                    turns.push(turn);
                }
                Err(error) => warn(&turn, error),
            }
        }
        store_ledger(&self.options.home_directory, turns).inspect_err(|error| {
            tracing::warn!(target: "velune_application", event = "restart_resume_ledger_write_failed", detail = %error);
        })?;
        self.stop_close_services();
        self.finish_close()
    }
}
