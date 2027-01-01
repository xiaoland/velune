use super::*;
use velune_agent_runtime::work::WorkStatus;
use velune_application_api::{
    ShutdownImpact, ShutdownSession, ShutdownTurnSource, ShutdownWork, ShutdownWorkKind,
};

impl CoreRuntime {
    pub(crate) fn shutdown_impact(&self) -> ShutdownImpact {
        let mut impact = ShutdownImpact::default();
        let login_provider = self
            .authentication_provider
            .as_ref()
            .and_then(|(gateway, provider)| self.provider(gateway, provider).ok());
        if let Some(login) = self
            .authentication
            .as_ref()
            .filter(|login| login.is_running())
        {
            let source = login.source();
            let name = source
                .source_instance_id
                .as_deref()
                .and_then(|id| self.agent_harnesses.iter().find(|harness| harness.id == id))
                .map(|harness| harness.name.clone())
                .or_else(|| login_provider.map(|provider| provider.name.clone()));
            let id = source
                .source_instance_id
                .as_deref()
                .unwrap_or(&source.harness_type_id);
            include_login(&mut impact, id, name);
        }
        if let Some(login) = self
            .subscription_login
            .as_ref()
            .filter(|login| login.is_running())
        {
            let service = match login {
                crate::provider_login::Login::Codex(_) => "Codex",
                crate::provider_login::Login::Claude(_) => "Claude",
            };
            let (id, name) = login_provider.map_or((service, service), |provider| {
                (&provider.id, &provider.name)
            });
            include_login(&mut impact, id, Some(name.into()));
        }
        for (runtime_id, _) in self
            .pending_runtime_auth
            .iter()
            .filter(|(_, auth)| auth.is_running())
        {
            let name = self
                .read_agent_runtime(runtime_id)
                .ok()
                .map(|runtime| runtime.name);
            include_login(&mut impact, runtime_id, name);
        }
        for session in std::iter::once(&self.session).chain(&self.parked) {
            let live_work = session.pending_reap().is_none()
                && !session.native_controls.cleanup_required
                && !session.pi_cleanup_required;
            let queued = session.send_queue.unsaved_count() as u32;
            let interactions = if live_work {
                session.pending_shutdown_interaction_count() as u32
            } else {
                0
            };
            let work = session_shutdown_work(session, live_work, interactions);
            let detaches = session.can_detach_on_shutdown();
            let resumable = !detaches && live_work && restart_resume::candidate(session);
            let describe = |kind| session_work(session, kind, detaches, resumable);
            if detaches {
                impact.detaching_work_count += u32::from(!work.is_empty());
                impact.detaching_queued_message_count += queued;
                impact.detaching_pending_interaction_count += interactions;
                if queued > 0 {
                    impact
                        .affected_work
                        .push(describe(ShutdownWorkKind::QueuedInput));
                }
                if interactions > 0 {
                    impact
                        .affected_work
                        .push(describe(ShutdownWorkKind::Interaction));
                }
                continue;
            }
            impact.stopping_work_count += u32::from(!work.is_empty());
            impact.resumable_stopping_work_count += u32::from(resumable);
            impact.affected_work.extend(work.into_iter().map(describe));
            if queued > 0 {
                impact.stopping_queued_message_count += queued;
                if !resumable || !session.send_queue.restorable() {
                    impact.non_restorable_stopping_queued_message_count += queued;
                }
                impact
                    .affected_work
                    .push(describe(ShutdownWorkKind::QueuedInput));
            }
        }
        impact
    }

    pub(crate) fn shutdown_conversation_title(&self, id: &str) -> Option<String> {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .filter(|session| session.presents(id))
            .find_map(session_title)
    }

    pub(crate) fn shutdown_history_title(&self, runtime_id: &str, id: &str) -> Option<String> {
        self.shutdown_conversation_title(id).or_else(|| {
            let listings = self.history_listings.borrow();
            let listing = listings.get(runtime_id)?;
            let marked = std::collections::HashSet::from([id]);
            let entry = listing.selected_entries(Some(&marked)).next()?;
            match &entry.state {
                browsing::EntryState::Read(summary) => {
                    summary.title.display_text_if_named().map(str::to_owned)
                }
                _ => None,
            }
        })
    }

    pub fn close_if_idle(
        &mut self,
        stop_work: bool,
        reap_deadline: std::time::Instant,
    ) -> Result<(), RuntimeError> {
        self.for_each_session(|core| match core.drain_runtime() {
            Err(_) if core.session.pending_reap().is_some() => Ok(()),
            result => result,
        })?;
        let impact = self.shutdown_impact();
        if (!stop_work && impact.stopping_work_count != 0)
            || impact
                .affected_work
                .iter()
                .any(|work| work.kind == ShutdownWorkKind::PendingOperation)
        {
            log_impact("runtime_close_blocked", &impact, true);
            return Err(RuntimeError::busy());
        }
        self.for_each_session(|core| {
            if let Some(pending) = core.session.pending_reap() {
                pending.wait_for_reap(reap_deadline)?;
                core.drain_runtime()?;
            }
            Ok(())
        })?;
        self.for_each_session(Self::close_active)?;
        self.wait_for_reaps(reap_deadline)?;
        self.parked.clear();
        restart_resume::clear_ledger(&self.options.home_directory)?;
        self.stop_close_services();
        self.finish_close()
    }

    pub(super) fn stop_close_services(&mut self) {
        self.authentication = None;
        self.subscription_login = None;
        self.pending_runtime_auth.clear();
        self.subscription_quota.stop();
        self.billing.stop();
        self.provider_account.stop();
        self.runtime_quota.stop();
        self.execution_backends.shutdown();
        self.collaboration.shutdown();
    }

    pub(super) fn finish_close(&mut self) -> Result<(), RuntimeError> {
        self.execution_workers.shutdown();
        self.abandon_detached_attachment();
        self.retire_gateway_configurations();
        let _ = self.analytics.barrier();
        self.repository.unlock()?;
        Ok(())
    }
}

fn session_shutdown_work(
    session: &session::Session,
    live_work: bool,
    interactions: u32,
) -> Vec<ShutdownWorkKind> {
    let mut work = Vec::new();
    // Pending user operations can own input or a write. A reap or metadata
    // refresh can stay busy for scheduling without owning either.
    if session.has_pending_shutdown_work() {
        work.push(ShutdownWorkKind::PendingOperation);
    }
    if live_work {
        if session.turn_running() {
            work.push(ShutdownWorkKind::Turn);
        }
        if session.work_status() == WorkStatus::Active {
            work.push(ShutdownWorkKind::BackgroundTask);
        }
        if interactions > 0 {
            work.push(ShutdownWorkKind::Interaction);
        }
    }
    work
}

fn turn_source(session: &session::Session, kind: ShutdownWorkKind) -> Option<ShutdownTurnSource> {
    // A terminal may outlive the turn that launched it. For background-only
    // sessions identify the last turn explicitly, never infer a terminal owner.
    match kind {
        ShutdownWorkKind::Turn if session.scheduled_run.is_some() => {
            Some(ShutdownTurnSource::Scheduled)
        }
        ShutdownWorkKind::Turn if session.mcp_turn.is_some() => {
            Some(ShutdownTurnSource::Collaboration)
        }
        ShutdownWorkKind::BackgroundTask if !session.turn_running() => session
            .finished_mcp_activity
            .as_ref()
            .filter(|(id, _)| session.finished_activity.as_ref() == Some(id))
            .map(|_| ShutdownTurnSource::PreviousCollaboration),
        _ => None,
    }
}

fn session_work(
    session: &session::Session,
    kind: ShutdownWorkKind,
    detaches: bool,
    resumable: bool,
) -> ShutdownWork {
    let terminal_count = match (&session.active_state, kind) {
        (ActiveState::Native(native), ShutdownWorkKind::BackgroundTask) => {
            native.active_terminal_count() as u32
        }
        _ => 0,
    };
    ShutdownWork {
        kind,
        session: session.execution().map(|execution| ShutdownSession {
            runtime_name: execution.runtime.name.clone(),
            detaches,
            resumable,
            turn_source: turn_source(session, kind),
            terminal_count,
        }),
        id: session.shutdown_identity(),
        title: session_title(session),
    }
}

fn session_title(session: &session::Session) -> Option<String> {
    if let Some(side) = &session.side {
        return side.title.display_text_if_named().map(str::to_owned);
    }
    let summary = &session.projected()?.conversation;
    let title = session
        .logical_projection
        .as_ref()
        .filter(|projection| {
            projection
                .active_segment(&summary.id)
                .is_some_and(|(index, _)| index > 0)
        })
        .map_or(&summary.title, |projection| &projection.origin.title);
    title.display_text_if_named().map(str::to_owned)
}

fn include_login(impact: &mut ShutdownImpact, id: &str, title: Option<String>) {
    impact.stopping_work_count += 1;
    impact.affected_work.push(ShutdownWork {
        kind: ShutdownWorkKind::Login,
        session: None,
        id: id.to_owned(),
        title,
    });
}

pub(crate) fn log_impact(stage: &'static str, impact: &ShutdownImpact, blocked: bool) {
    let affected = impact
        .affected_work
        .iter()
        .map(|work| (work.kind, work.id.as_str()))
        .collect::<Vec<_>>();
    tracing::info!(
        target: "velune_application",
        event = "shutdown_assessed",
        stage,
        blocked,
        work = ?affected,
        stopping = impact.stopping_work_count,
        resumable = impact.resumable_stopping_work_count,
        lost_local_input = impact.non_restorable_stopping_queued_message_count,
        detaching = impact.detaching_work_count,
        lost_remote_input = impact.detaching_queued_message_count,
        remote_interactions = impact.detaching_pending_interaction_count,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_does_not_inherit_mcp_origin_across_unrelated_turns() {
        let mut session = session::Session::default();
        session.finished_mcp_activity = Some(("activity".into(), "mcp-turn".into()));
        session.finished_activity = Some("activity".into());
        let previous =
            |session: &session::Session| turn_source(session, ShutdownWorkKind::BackgroundTask);
        assert_eq!(
            previous(&session),
            Some(ShutdownTurnSource::PreviousCollaboration)
        );
        session.finished_activity = Some("next".into());
        assert_eq!(previous(&session), None);
    }
}
