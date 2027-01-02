use super::*;
use std::{sync::mpsc, task::Waker, time::Instant};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum OwnerEvent {
    Sessions,
    Detached,
    Cohub,
    Mcp,
    Resources,
    Scheduled,
    Restart,
    Handoff,
    ForkRecovery,
    Changes,
    ExecutableHealth,
    ExternalData,
    Leases,
    SubmissionSettlement,
}

impl OwnerEvent {
    pub(crate) const ALL: [Self; 14] = [
        Self::Sessions,
        Self::Detached,
        Self::Cohub,
        Self::Mcp,
        Self::Resources,
        Self::Scheduled,
        Self::Restart,
        Self::Handoff,
        Self::ForkRecovery,
        Self::Changes,
        Self::ExecutableHealth,
        Self::ExternalData,
        Self::Leases,
        Self::SubmissionSettlement,
    ];
}

impl CoreRuntime {
    pub(crate) fn published_activity(&self) -> Vec<crate::ConversationActivityFact> {
        self.observed_activity_facts()
    }

    pub(crate) fn owns_observed_projection(&self, id: &str) -> bool {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .any(|session| {
                session.conversation_id() == Some(id)
                    && (session.active_state.live().is_some()
                        || session.cohub_observation.is_live())
            })
    }

    pub(crate) fn set_owner_wakers(&mut self, wakers: BTreeMap<OwnerEvent, Waker>) {
        self.owner_wakers = wakers;
        if let Some(changes) = self.owner_waker(OwnerEvent::Changes) {
            self.worktree_origins.get_mut().attach(changes);
        }

        self.data_changes.attach(
            self.owner_waker(OwnerEvent::Changes),
            self.owner_waker(OwnerEvent::ExternalData),
        );
        self.execution_workers
            .set_waker(self.owner_waker(OwnerEvent::Sessions));
        self.control_observations
            .set_waker(self.owner_waker(OwnerEvent::Sessions));
        self.subscription_quota
            .set_identity_waker(self.owner_waker(OwnerEvent::Resources));
        self.signal_owner(OwnerEvent::Resources);
    }

    pub(super) fn owner_waker(&self, event: OwnerEvent) -> Option<Waker> {
        self.owner_wakers.get(&event).cloned()
    }

    pub(crate) fn signal_owner(&self, event: OwnerEvent) {
        if let Some(waker) = self.owner_wakers.get(&event) {
            waker.wake_by_ref();
        }
    }

    pub(super) fn register_session_waker(&self, state: &ActiveState) {
        if let Some(waker) = self.owner_wakers.get(&OwnerEvent::Sessions)
            && let Some(live) = state.live()
        {
            live.register_waker(waker);
        }
    }

    pub(super) fn install_execution(
        &mut self,
        state: ActiveState,
        execution: execution::SessionExecution,
    ) {
        self.register_session_waker(&state);
        self.session.install_execution(state, execution);
    }

    pub(crate) fn advance_session_events(&mut self) -> Option<Instant> {
        if let Err(error) = self.drain_sessions() {
            tracing::warn!(target:"velune_application", event="application_advance_failed", detail=%error);
        }
        let side_chat_deadline = self.advance_side_chats(Instant::now());
        self.trim_sessions();
        self.publish_background_observations();
        self.publish_agent_observations();
        self.publish_execution();
        if !self.resource_sync_due.is_empty()
            || !self.retired_gateway_providers.is_empty()
            || !self.pending_provider_identity_changes.is_empty()
        {
            self.signal_owner(OwnerEvent::Resources);
        }
        if self.scheduled_runs_pending {
            self.signal_owner(OwnerEvent::Scheduled);
        }
        self.advance_mcp_events();
        std::iter::once(&self.session)
            .chain(&self.parked)
            .flat_map(|session| {
                session
                    .active_state
                    .live()
                    .and_then(LiveConversation::next_poll_deadline)
                    .into_iter()
                    .chain(session.native_controls.cancellation_deadline())
                    .chain(session.pi_edit.as_ref().and_then(editing::PiEdit::deadline))
            })
            .chain(side_chat_deadline)
            .min()
    }

    pub(crate) fn advance_external_data(&self) -> Option<Instant> {
        self.billing
            .advance()
            .into_iter()
            .chain(self.provider_account.advance())
            .min()
    }

    pub(crate) fn advance_resource_events(&mut self) {
        self.sync_due_resources();
        self.retire_gateway_configurations();
    }

    pub(crate) fn advance_mcp_events(&mut self) {
        self.finish_mcp_controls();
        self.deliver_mcp_wakes();
    }
}

pub(super) struct Background<T> {
    receive: mpsc::Receiver<T>,
    thread: std::thread::JoinHandle<()>,
}

impl<T: Send + 'static> Background<T> {
    pub(super) fn spawn(
        name: &str,
        waker: Option<Waker>,
        operation: impl FnOnce() -> T + Send + 'static,
    ) -> std::io::Result<Self> {
        struct Notify(Option<Waker>);
        impl Drop for Notify {
            fn drop(&mut self) {
                if let Some(waker) = self.0.take() {
                    waker.wake();
                }
            }
        }
        let (send, receive) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let _notify = Notify(waker);
                let send = send;
                let _ = send.send(operation());
            })?;
        Ok(Self { receive, thread })
    }

    pub(super) fn take(&self) -> Option<Result<T, mpsc::TryRecvError>> {
        match self.receive.try_recv() {
            Err(mpsc::TryRecvError::Empty) => None,
            result => Some(result),
        }
    }

    pub(super) fn abandon_and_join(self) {
        drop(self.receive);
        let _ = self.thread.join();
    }
}
