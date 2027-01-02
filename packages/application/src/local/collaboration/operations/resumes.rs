use super::*;
use crate::local::{conversations::TurnRequest, owner_events::Background};
use ledger::{Resume, ResumePlan};
use std::time::{Duration, Instant};

pub(in crate::local::collaboration) struct ResumeRead {
    resume: Resume,
    worker: Background<conversation_history::LoadedConversationHistory>,
}

// Use the native inputs, not transient ACP message ids, to detect intervening
// work across process boundaries. Never persist the prompt in the ledger.
fn head(view: &ConversationSnapshot) -> Option<Vec<u8>> {
    let inputs: Vec<_> = view
        .messages
        .iter()
        .filter(|m| m.role == crate::conversation::MessageRole::User)
        .map(|m| &m.blocks)
        .collect();
    if inputs.is_empty() {
        return None;
    }
    digest(&(&view.conversation.id, &view.conversation.cwd, inputs))
        .ok()
        .map(Vec::from)
}

impl CoreRuntime {
    pub(super) fn resume_target(&self, id: &str) -> Option<Vec<u8>> {
        let (runtime, _) = self
            .resolve_runtime_address(id)
            .require_available()
            .ok()?
            .into_execution();
        let runtime = runtime.instance();
        if runtime.type_id != RuntimeKind::Devin {
            return None;
        }
        let execution = self.runtime_execution(id.into()).ok()?;
        digest(&(runtime, execution)).ok().map(Vec::from)
    }

    pub(super) fn plan_resume(&self, bound: &BoundTurn, ids: &[String]) -> Option<ResumePlan> {
        let target = bound.resume_target.clone()?;
        let view = self.session.projected()?;
        let runtime = &view.context_runtime_id;
        if self.session.cancel_requested
            || !view.pending_interactions.is_empty()
            || !self.session.send_queue.is_empty()
            || self.resume_target(runtime)? != target
        {
            return None;
        }
        let prompt = view
            .messages
            .iter()
            .rev()
            .find(|m| Some(&m.id) == ids.first())?;
        let due = prompt
            .turn_usage
            .as_ref()?
            .rate_limits
            .iter()
            .filter(|l| l.used_percent == 100)
            .filter_map(|l| l.resets_at_unix_ms)
            .max()?;
        Some(ResumePlan {
            due,
            runtime: runtime.clone(),
            target,
            head: head(view)?,
        })
    }

    pub(super) fn describe_resume(
        &self,
        fact: &mut Value,
        device: &str,
        conversation: &str,
        turn: &str,
    ) -> Result<()> {
        if let Some((due, status, next)) = self.ledger().resume_status(turn)? {
            fact["rate_limit_reset_unix_ms"] = json!(due);
            fact["auto_resume"] = json!({"status":status,"at_unix_ms":due});
            if let Some(next) = next {
                fact["auto_resume"]["turn_ref"] = json!(turn_ref(device, conversation, &next));
            }
        }
        Ok(())
    }

    pub(super) fn resume_changed(&self) {
        self.collaboration.events.send_modify(|_| {});
        self.signal_owner(OwnerEvent::Mcp);
    }

    pub(in crate::local) fn supersede_mcp_resume(
        &self,
        id: &str,
    ) -> std::result::Result<(), RuntimeError> {
        if let Some(ledger) = &self.collaboration.ledger
            && ledger
                .supersede_resumes(id)
                .map_err(|_| RuntimeError::invalid("无法撤销此前的限额续跑"))?
        {
            self.resume_changed();
        }
        Ok(())
    }

    pub(crate) fn advance_mcp_resumes(&mut self) -> Option<Instant> {
        if self.collaboration.ledger.is_none()
            && !self
                .options
                .home_directory
                .join("mcp-ledger.sqlite3")
                .is_file()
        {
            return None;
        }
        if let Some(read) = &self.collaboration.resume_read {
            let loaded = read.worker.take()?;
            let resume = self.collaboration.resume_read.take()?.resume;
            let home = self.session.key;
            let result = loaded
                .map_err(|_| Error::new(Code::Unavailable, "续跑读取会话时中断"))
                .and_then(|loaded| self.resume_after_reset(&resume, loaded));
            self.focus_key(home);
            if let Err(error) = result {
                self.skip_resume(&resume, error);
            }
            self.resume_changed();
        }
        self.open_mcp_ledger().ok()?;
        let resume = self.ledger().next_resume().ok()??;
        let remaining = resume.plan.due.saturating_sub(unix_ms_now());
        if remaining > 0 {
            return Instant::now().checked_add(Duration::from_millis(remaining as u64));
        }
        let worker = (|| {
            self.check_resume_target(&resume)?;
            let conversation_history::ConversationRead::Load(request) = self
                .prepare_cold_conversation_read(&resume.plan.runtime, &resume.conversation)
                .map_err(failure)?
            else {
                return Err(missing());
            };
            Background::spawn(
                "velune-mcp-resume",
                self.owner_waker(OwnerEvent::Mcp),
                move || request.load(),
            )
            .map_err(|e| Error::new(Code::Unavailable, format!("无法启动续跑读取任务：{e}")))
        })();
        match worker {
            Ok(worker) => self.collaboration.resume_read = Some(ResumeRead { resume, worker }),
            Err(error) => self.skip_resume(&resume, error),
        }
        None
    }

    fn skip_resume(&self, resume: &Resume, error: Error) {
        if matches!(
            self.ledger().end_resume(&resume.source, Some(&error)),
            Ok(true)
        ) {
            tracing::warn!(target:"velune_application",event="mcp_resume_skipped",reason=?error.code);
            self.resume_changed();
        }
    }

    fn check_resume_target(&self, resume: &Resume) -> Result<()> {
        self.resolve_runtime_address(&resume.plan.runtime)
            .require_available()
            .map_err(failure)?;
        if self.resume_target(&resume.plan.runtime).as_ref() != Some(&resume.plan.target) {
            return Err(closed("execution_target_changed"));
        }
        if self.login_running()
            || self.detached_turns.contains(&resume.conversation)
            || self.scheduled_handoff_blocks_dispatch(&resume.conversation)
            || self
                .mcp_session(&resume.conversation)
                .is_some_and(|session| {
                    session.mcp_turn.is_some()
                        || session.has_pending_execution()
                        || session.executing()
                        || !session.send_queue.is_empty()
                        || session.projected().is_some_and(|v| {
                            !v.pending_interactions.is_empty()
                                || matches!(
                                    v.run_state,
                                    RunState::Running | RunState::Stopping | RunState::Elsewhere
                                )
                        })
                })
        {
            return Err(busy());
        }
        Ok(())
    }

    fn resume_after_reset(
        &mut self,
        resume: &Resume,
        loaded: conversation_history::LoadedConversationHistory,
    ) -> Result<()> {
        self.check_resume_target(resume)?;
        let (snapshot, projection, reusable) =
            self.finish_loaded_history(loaded).map_err(failure)?;
        if !reusable
            || head(&snapshot).as_ref() != Some(&resume.plan.head)
            || !snapshot.pending_interactions.is_empty()
            || matches!(
                snapshot.run_state,
                RunState::Running | RunState::Stopping | RunState::Elsewhere
            )
        {
            return Err(closed("history_changed"));
        }
        let device = self.mcp_device()?;
        let id = &resume.conversation;
        if !self.focus_existing(id) {
            self.focus_conversation(id);
            self.present_history(snapshot, projection);
        }
        let view = self.session.projected().ok_or_else(missing)?;
        if head(view).as_ref() != Some(&resume.plan.head) || self.observe_current_external_turn() {
            return Err(closed("history_changed"));
        }
        let (runtime_id, source_runtime_id, selection) = self.mcp_existing_target(None)?;
        if runtime_id != resume.plan.runtime {
            return Err(missing());
        }
        let turn = ledger::identity()?;
        if !self
            .ledger()
            .claim_resume(&resume.source, &turn, unix_ms_now())?
        {
            return Ok(());
        }
        let request = TurnRequest {
            question_id: None,
            submission_id: None,
            cohub_source: velune_agent_runtime::cohub::CohubPromptSource::PublicApi,
            conversation_id: id.clone(),
            runtime_id,
            source_runtime_id,
            selection,
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: "continue".into(),
                effort: None,
                permission_mode: None,
                attachments: Vec::new(),
            },
        };
        self.bind_mcp_turn(&turn, Some(resume.plan.target.clone()));
        let (submission, ticket) =
            self.dispatch_bound_turn(&device, request, None, false, turn, api::Delivery::Pull)?;
        if let Some(ticket) = ticket {
            self.collaboration
                .controls
                .insert(ticket, Control::Resume(submission));
        }
        Ok(())
    }
}
