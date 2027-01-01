use super::owner::Owner;
use crate::{Application, ClientView, ClientViewId, local::OwnerEvent};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

struct View {
    state: crate::local::ClientState,
    created: u64,
    used: u64,
    presentation_isolated: bool,
    observations: ViewObservations,
}

const VIEW_OBSERVATION_LEASE: Duration = Duration::from_secs(90);

#[derive(Default)]
struct ViewObservations {
    conversations: BTreeSet<(String, String)>,
    expires_at: Option<Instant>,
    active: bool,
}

impl ViewObservations {
    fn replace(&mut self, conversations: BTreeSet<(String, String)>, now: Instant) {
        self.conversations = conversations;
        self.active = !self.conversations.is_empty();
        self.expires_at = self.active.then_some(now + VIEW_OBSERVATION_LEASE);
    }

    fn renew(&mut self, now: Instant) {
        if !self.conversations.is_empty() {
            self.active = true;
            self.expires_at = Some(now + VIEW_OBSERVATION_LEASE);
        }
    }

    fn active(&self, now: Instant) -> bool {
        self.active && self.expires_at.is_some_and(|expires_at| now < expires_at)
    }

    fn expire(&mut self, now: Instant) -> bool {
        if self.active && self.expires_at.is_some_and(|expires_at| now >= expires_at) {
            self.active = false;
            return true;
        }
        false
    }
}

#[derive(Default)]
pub(super) struct ClientViews {
    entries: BTreeMap<ClientViewId, View>,
}

impl ClientViews {
    pub(super) fn presentation_isolated(&self, view: &ClientViewId) -> bool {
        self.entries
            .get(view)
            .is_some_and(|view| view.presentation_isolated)
    }
    pub(super) fn incarnation(&self, view: &ClientViewId) -> Option<u64> {
        self.entries.get(view).map(|view| view.created)
    }

    pub(super) fn is_current(&self, view: &ClientViewId, incarnation: u64) -> bool {
        self.incarnation(view) == Some(incarnation)
    }

    #[cfg(test)]
    pub(super) fn last_used(&self, view: &ClientViewId) -> Option<u64> {
        self.entries.get(view).map(|view| view.used)
    }
}

impl Owner {
    pub(super) fn with_view<T>(
        &mut self,
        view: &ClientViewId,
        _remote: bool,
        operation: impl FnOnce(&mut Application) -> T,
    ) -> T {
        self.sync_handoff_compaction_events();
        self.ensure_view(view, false);
        self.sequence = self.sequence.wrapping_add(1);
        let current = self.views.entries.get_mut(view).expect("view was inserted");
        current.used = self.sequence;
        let presentation_isolated = current.presentation_isolated;
        self.application
            .runtime
            .enter_client_state(&mut current.state, presentation_isolated);
        let result = operation(&mut self.application);
        self.application
            .runtime
            .leave_client_state(&mut current.state);
        result
    }

    pub(super) fn ensure_view(&mut self, view: &ClientViewId, presentation_isolated: bool) {
        if !self.views.entries.contains_key(view)
            && self.views.entries.len() >= 128
            && let Some(expired) = self
                .views
                .entries
                .iter()
                .min_by_key(|(_, view)| view.used)
                .map(|(key, _)| key.clone())
        {
            self.views.entries.remove(&expired);
            self.sync_observed_conversations();
        }
        self.sequence = self.sequence.wrapping_add(1);
        self.views
            .entries
            .entry(view.clone())
            .or_insert_with(|| View {
                state: self.application.runtime.client_state(),
                created: self.sequence,
                used: 0,
                presentation_isolated,
                observations: ViewObservations::default(),
            });
    }

    pub(super) fn touch_client_view(&mut self, client: &ClientView) {
        let view = client.id();
        self.ensure_view(view, client.is_isolated());
        self.sequence = self.sequence.wrapping_add(1);
        if let Some(current) = self.views.entries.get_mut(view) {
            current.used = self.sequence;
            current.observations.renew(Instant::now());
        }
        self.sync_observed_conversations();
    }

    pub(super) fn release_view(&mut self, view: &ClientViewId) {
        self.views.entries.remove(view);
        self.watch_feed.release(view);
        self.sync_observed_conversations();
    }

    pub(super) fn set_observed_conversations(
        &mut self,
        view: &ClientViewId,
        presentation_isolated: bool,
        conversations: BTreeSet<(String, String)>,
    ) {
        self.ensure_view(view, presentation_isolated);
        if let Some(current) = self.views.entries.get_mut(view) {
            current.observations.replace(conversations, Instant::now());
        }
        self.sync_observed_conversations();
    }

    pub(super) fn observation_deadline(&self) -> Option<Instant> {
        self.views
            .entries
            .values()
            .filter(|view| view.observations.active)
            .filter_map(|view| view.observations.expires_at)
            .min()
    }

    pub(super) fn sync_observed_conversations(&mut self) {
        self.arm(OwnerEvent::Leases, self.observation_deadline());
        let now = Instant::now();
        let observed = self
            .views
            .entries
            .values()
            .filter(|view| view.observations.active(now))
            .flat_map(|view| view.observations.conversations.iter().cloned())
            .chain(self.watch_feed.observed(now))
            .collect();
        self.application
            .runtime
            .replace_observed_conversations(observed);
    }

    pub(super) fn expire_observation_leases(&mut self, now: Instant) {
        let mut expired = false;
        for view in self.views.entries.values_mut() {
            expired |= view.observations.expire(now);
        }
        if expired {
            self.sync_observed_conversations();
        }
    }
}

#[cfg(test)]
#[path = "observation_tests.rs"]
mod observation_tests;
