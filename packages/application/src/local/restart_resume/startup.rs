use super::*;
use crate::local::owner_events::Background;
use velune_agent_runtime::{
    activity::{Processes, SessionStore},
    control::{Observation, Probe, Target},
};

#[derive(Default)]
pub(in crate::local) struct Recovery {
    checked: bool,
    ledger_available: bool,
    created_at: i64,
    queued: VecDeque<RestartResumeTurn>,
    pending: Option<PendingCheck>,
}

impl Recovery {
    pub(in crate::local) fn queued_submission_ids(
        &self,
    ) -> Option<std::collections::BTreeSet<String>> {
        (self.checked && self.ledger_available).then(|| {
            self.queued
                .iter()
                .chain(self.pending.iter().map(|pending| &pending.turn))
                .flat_map(|turn| turn.queue.iter())
                .filter_map(|turn| turn.submission_id().map(str::to_owned))
                .collect()
        })
    }
}

#[cfg(all(test, unix))]
impl Recovery {
    pub(super) fn checks_finished(&self) -> bool {
        self.checked && self.pending.is_none() && self.queued.is_empty()
    }
}

struct PendingCheck {
    turn: RestartResumeTurn,
    worker: Background<CheckedHistory>,
    superseded: bool,
}

type CheckedHistory = Result<(conversation_history::LoadedConversationHistory, bool), RuntimeError>;

enum ExternalCheck {
    Codex(Target),
    Process(SessionStore, String),
}

impl ExternalCheck {
    fn run(&self) -> Result<(), RuntimeError> {
        let available = match self {
            Self::Codex(target) => target.observe() == Observation::Available,
            Self::Process(store, id) => store
                .locate(id)
                .is_some_and(|path| !store.is_running(id, &path, &mut Processes::default())),
        };
        if !available {
            return Err(RuntimeError::invalid(
                "原生控制权或外部运行状态无法确认可用",
            ));
        }
        Ok(())
    }
}

impl CoreRuntime {
    fn load_restart_ledger(&mut self) {
        if std::mem::replace(&mut self.restart_recovery.checked, true) {
            return;
        }
        let path = self.options.home_directory.join(FILE);
        match read_ledger(&path) {
            LedgerFile::Missing => self.restart_recovery.ledger_available = true,
            LedgerFile::Preserved => self.restart_recovery.ledger_available = false,
            LedgerFile::Known(ledger) => {
                self.restart_recovery.ledger_available = true;
                self.restart_recovery.created_at = ledger.created_at_unix_ms;
                self.restart_recovery.queued = ledger.turns.into();
            }
        }
    }

    fn supersede_restart_if(&mut self, predicate: impl Fn(&RestartResumeTurn) -> bool) {
        self.load_restart_ledger();
        for turn in &mut self.restart_recovery.queued {
            if predicate(turn) {
                turn.resume_pending = false;
            }
        }
        if let Some(pending) = &mut self.restart_recovery.pending
            && predicate(&pending.turn)
        {
            pending.superseded = true;
        }
    }

    pub(crate) fn supersede_restart_resume(&mut self, id: &str) {
        self.supersede_restart_if(|turn| turn.ids().contains(&id));
    }

    pub(crate) fn supersede_restart_for_command(
        &mut self,
        traits: velune_application_api::CommandTraits<'_>,
    ) {
        if traits.changes_shared_state() {
            self.supersede_restart_if(|turn| {
                let ids = [turn.public_id.clone(), turn.native_conversation_id.clone()];
                traits.affects_history(&ids)
            });
        }
    }

    fn restart_turn_is_current(
        &self,
        turn: &RestartResumeTurn,
        created_at: i64,
    ) -> Result<(), RuntimeError> {
        if !within_ttl(created_at, organization::unix_ms_now()) {
            return Err(RuntimeError::invalid("重启续跑已过有效期"));
        }
        if turn.ids().iter().any(|id| {
            self.detached_turns.contains(id) || self.scheduled_handoff_blocks_dispatch(id)
        }) {
            return Err(RuntimeError::invalid("会话已有外部执行或控制权交接"));
        }
        if std::iter::once(&self.session)
            .chain(&self.parked)
            .any(|session| {
                turn.ids().iter().any(|id| session.presents(id))
                    && (session.executing()
                        || session.has_pending_execution()
                        || session.send_queue.prepares_context()
                        || !session.send_queue.is_empty()
                        || session.active_state.live().is_some())
            })
        {
            return Err(RuntimeError::invalid("会话已被其他派发或操作接管"));
        }
        let link = self.conversation_links.iter().find(|link| {
            link.id == turn.public_id
                || link
                    .segments
                    .last()
                    .is_some_and(|tail| tail.native_conversation_id == turn.native_conversation_id)
        });
        if link.map(link_digest).transpose()? != turn.link_digest {
            return Err(RuntimeError::invalid("会话关联或当前原生段已改变"));
        }
        let address = self.conversation_read_address(&turn.origin_runtime_id, &turn.public_id)?;
        if address.context_runtime_id != turn.runtime_id {
            return Err(RuntimeError::invalid("会话运行时已改变"));
        }
        Ok(())
    }

    fn restart_source_is_current(&self, turn: &RestartResumeTurn) -> Result<(), RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&turn.runtime_id)
            .configured_instance()?;
        if !self.runtime_execution_enabled(runtime)
            || runtime.type_id != turn.kind
            || !turn
                .source
                .matches(&self.execution_context(runtime)?.into())
        {
            return Err(RuntimeError::invalid("运行时已停用或原生来源已改变"));
        }
        let address = self.conversation_read_address(&turn.origin_runtime_id, &turn.public_id)?;
        let same_conversation = self
            .conversation_links
            .iter()
            .find(|link| link.id == turn.public_id)
            .map_or(address.context_runtime_id == turn.runtime_id, |link| {
                link.segments.iter().any(|segment| {
                    segment.runtime_instance_id == turn.runtime_id
                        && segment.native_conversation_id == turn.native_conversation_id
                })
            });
        if !same_conversation {
            return Err(RuntimeError::invalid("恢复队列的会话来源已改变"));
        }
        Ok(())
    }

    fn start_restart_check(
        &self,
        turn: &RestartResumeTurn,
    ) -> Result<Background<CheckedHistory>, RuntimeError> {
        self.restart_source_is_current(turn)?;
        let admission = self.restart_turn_is_current(turn, self.restart_recovery.created_at);
        let resume = turn.resume_pending
            && admission.is_ok()
            && !turn.queue.iter().any(|item| item.delivery.locked());
        if !resume && turn.queue.is_empty() {
            return Err(admission
                .err()
                .unwrap_or_else(|| RuntimeError::invalid("无需续跑")));
        }
        let probe = if resume {
            match self.restart_external_check(turn) {
                Ok(check) => Some(check),
                Err(error) if turn.queue.is_empty() => return Err(error),
                Err(_) => None,
            }
        } else {
            None
        };
        let conversation_history::ConversationRead::Load(read) =
            self.prepare_cold_conversation_read(&turn.origin_runtime_id, &turn.public_id)?
        else {
            return Err(RuntimeError::invalid("会话无法冷读"));
        };
        let expected = turn.history_digest.clone();
        let has_queue = !turn.queue.is_empty();
        Background::spawn(
            "velune-restart-resume",
            self.owner_waker(OwnerEvent::Restart),
            move || {
                let control_before_read = match &probe {
                    Some(check @ ExternalCheck::Codex(_)) => check.run(),
                    _ => Ok(()),
                };
                let control_before_read = match control_before_read {
                    Err(error) if !has_queue => return Err(error),
                    result => result,
                };
                let loaded = read.load();
                let check = || -> Result<(), RuntimeError> {
                    control_before_read?;
                    let tail = loaded
                        .restart_tail()
                        .ok_or_else(|| RuntimeError::invalid("原生历史无法冷读"))?;
                    if history_digest(tail)? != expected {
                        return Err(RuntimeError::invalid("原生历史已改变"));
                    }
                    if let Some(check @ ExternalCheck::Process(..)) = &probe {
                        check.run()?;
                    }
                    Ok(())
                };
                let resume = if probe.is_some() {
                    match check() {
                        Ok(()) => true,
                        Err(error) if !has_queue => return Err(error),
                        Err(_) => false,
                    }
                } else {
                    false
                };
                Ok((loaded, resume))
            },
        )
        .map_err(|error| RuntimeError::context("启动重启续跑校验", error))
    }

    fn restart_external_check(
        &self,
        turn: &RestartResumeTurn,
    ) -> Result<ExternalCheck, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&turn.runtime_id)
            .configured_instance()?;
        let native_id = turn
            .native_conversation_id
            .strip_prefix(&format!("{}:", turn.runtime_id))
            .filter(|id| !id.is_empty())
            .ok_or_else(|| RuntimeError::invalid("重启续跑的原生会话身份无效"))?;
        Ok(if turn.kind == RuntimeKind::Codex166 {
            ExternalCheck::Codex(Target {
                execution: self.runtime_location(runtime)?.0,
                os_home: turn.source.os_home.clone(),
                agent_dir: turn.source.agent_dir.clone(),
                native_id: native_id.to_owned(),
                probe: Probe::Codex,
            })
        } else {
            let store = self
                .session_store(runtime)
                .ok_or_else(|| RuntimeError::invalid("此物理来源无法观察外部运行时活动"))?;
            ExternalCheck::Process(store, native_id.to_owned())
        })
    }

    fn retire_restart_resume(&self, turn: &RestartResumeTurn) -> Result<(), RuntimeError> {
        let path = self.options.home_directory.join(FILE);
        let LedgerFile::Known(mut ledger) = read_ledger(&path) else {
            return Err(unknown_ledger());
        };
        let saved = ledger
            .turns
            .iter_mut()
            .find(|saved| saved.same_session(turn))
            .ok_or_else(|| RuntimeError::invalid("续跑记录已改变"))?;
        if saved.resume_pending {
            saved.resume_pending = false;
            ledger
                .turns
                .retain(|saved| saved.resume_pending || !saved.queue.is_empty());
            write_ledger(&path, ledger)?;
        }
        Ok(())
    }

    fn dispatch_restart_turn(
        &mut self,
        mut turn: RestartResumeTurn,
        loaded: conversation_history::LoadedConversationHistory,
        resume: bool,
    ) -> Result<(), RuntimeError> {
        let created_at = self.restart_recovery.created_at;
        self.restart_source_is_current(&turn)?;
        let resume = resume && self.restart_turn_is_current(&turn, created_at).is_ok();
        let (snapshot, projection, reusable) = self.finish_loaded_history(loaded)?;
        if !reusable || (resume && snapshot.conversation.id != turn.native_conversation_id) {
            return Err(RuntimeError::invalid("关联会话的当前原生段无法读取"));
        }
        // The native history may have caught up while the host was down.
        if let Some(head) = turn.queue.front()
            && let Some(id) = head.delivery.native_id()
            && snapshot.executions.record(id).is_some()
        {
            edit_saved_queue(&self.options.home_directory, &head.id, |queue, index| {
                queue.remove(index);
                Ok(())
            })?;
            turn.queue.pop_front();
            if turn.queue.is_empty() && !turn.resume_pending {
                return Ok(());
            }
        }
        // Retirement applies to the original interrupted round. The queued inputs remain on disk.
        let retired = self.retire_restart_resume(&turn);
        let admission = Admission {
            created_at,
            history_digest: turn.history_digest,
        };
        let result = self.with_conversation_focus(&turn.public_id, |core| {
            if !core.session.presents(&turn.public_id) || resume {
                core.present_history(snapshot, projection);
            }
            core.session
                .send_queue
                .install_restart_entries(turn.queue, resume && retired.is_ok());
            retired?;
            if !resume {
                return Ok(());
            }
            let (result, _) = core.dispatch_internal_execution(
                execution_workers::ExecutionCommandKind::Send,
                |core| {
                    core.resume_turn_inner(
                        &turn.runtime_id,
                        turn.selection,
                        turn.effort,
                        turn.permission_mode,
                        Some(&admission),
                    )
                },
            );
            if result
                .as_ref()
                .is_err_and(|error| !error.delivery_accepted())
                && !core.restart_submission_pending()
            {
                core.abandon_restart_submission();
            }
            result.map(|_| ())
        });
        self.signal_owner(OwnerEvent::Sessions);
        self.publish_execution();
        result
    }

    fn skip_restart_turn(&self, turn: &RestartResumeTurn, error: RuntimeError) {
        warn(turn, error);
        if let Err(error) = self.retire_restart_resume(turn) {
            warn(turn, error);
        }
    }

    pub(crate) fn advance_restart_resume(&mut self) {
        self.load_restart_ledger();
        if let Some(pending) = &self.restart_recovery.pending {
            let Some(result) = pending.worker.take() else {
                return;
            };
            let pending = self
                .restart_recovery
                .pending
                .take()
                .expect("pending restart check");
            let result = result
                .unwrap_or_else(|_| Err(RuntimeError::invalid("重启续跑校验 worker 异常结束")));
            let turn = pending.turn;
            match result {
                Ok((loaded, resume)) => {
                    let runtime_id = turn.runtime_id.clone();
                    if let Err(error) =
                        self.dispatch_restart_turn(turn, loaded, resume && !pending.superseded)
                    {
                        tracing::warn!(target: "velune_application", event = "restart_resume_turn_skipped", %runtime_id, detail = %error);
                    }
                }
                Err(error) => self.skip_restart_turn(&turn, error),
            }
        }
        if let Some(turn) = self.restart_recovery.queued.pop_front() {
            match self.start_restart_check(&turn) {
                Ok(worker) => {
                    self.restart_recovery.pending = Some(PendingCheck {
                        turn,
                        worker,
                        superseded: false,
                    })
                }
                Err(error) => {
                    self.skip_restart_turn(&turn, error);
                    if !self.restart_recovery.queued.is_empty() {
                        self.signal_owner(OwnerEvent::Restart);
                    }
                }
            }
        }
    }
}
