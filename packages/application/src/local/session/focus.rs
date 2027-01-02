use super::*;

impl CoreRuntime {
    pub(crate) fn replace_observed_conversations(
        &mut self,
        observed: std::collections::BTreeSet<(String, String)>,
    ) {
        let observed = observed
            .into_iter()
            .filter_map(|(runtime, id)| {
                self.conversation_read_address(&runtime, &id)
                    .ok()
                    .map(|address| (address.context_runtime_id, address.logical_id))
            })
            .collect();
        if self.observed_conversations == observed {
            // Active subscription leases also keep detailed control probes alive
            // when the transcript itself has not changed.
            self.control_observations.renew_detail_leases();
            return;
        }
        self.note_hidden_cohub_histories(&observed);
        self.observed_conversations = observed;
        self.refresh_observed_control_targets();
        self.signal_owner(OwnerEvent::Sessions);
        self.signal_owner(OwnerEvent::Cohub);
        self.signal_owner(OwnerEvent::Detached);
        self.trim_history_projections();
        self.delivery
            .trim_for_observations(&self.observed_conversations);
    }

    pub(in crate::local) fn preserves_connection_configuration(&self) -> bool {
        self.session.requires_live_connection()
            && self.session.execution().is_some_and(|saved| {
                self.resolve_runtime_address(&saved.runtime.id)
                    .configured_instance()
                    .is_ok_and(|current| {
                        self.runtime_availability_for(current).execution_enabled
                            && current.type_id == saved.runtime.type_id
                    })
            })
    }

    pub(in crate::local) fn focus_existing(&mut self, id: &str) -> bool {
        let logical_id = self.conversation_link(id).map(|link| link.id.clone());
        let id = logical_id.as_deref().unwrap_or(id);
        if self.session.presents(id) {
            return true;
        }
        let Some(index) = self.parked.iter().position(|session| session.presents(id)) else {
            return false;
        };
        let session = self.parked.remove(index);
        let previous = std::mem::replace(&mut self.session, session);
        self.park(previous);
        true
    }

    pub(in crate::local) fn focus_conversation(&mut self, id: &str) {
        if !self.focus_existing(id) {
            self.focus_new();
        }
    }

    pub(in crate::local) fn with_conversation_focus<T>(
        &mut self,
        id: &str,
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let previous = self.session.key;
        let empty = self
            .session
            .is_empty()
            .then(|| std::mem::take(&mut self.session));
        self.focus_conversation(id);
        let result = run(self);
        if let Some(empty) = empty {
            let background = std::mem::replace(&mut self.session, empty);
            self.park(background);
        } else {
            self.focus_key(previous);
        }
        result
    }

    pub(in crate::local) fn focus_key(&mut self, key: SessionKey) {
        if self.session.key == key {
            return;
        }
        match self.parked.iter().position(|session| session.key == key) {
            Some(index) => {
                let session = self.parked.remove(index);
                let previous = std::mem::replace(&mut self.session, session);
                self.park(previous);
            }
            None => self.focus_new(),
        }
    }

    pub(in crate::local) fn focus_new(&mut self) {
        let previous = std::mem::take(&mut self.session);
        self.park(previous);
    }

    fn park(&mut self, session: Session) {
        if !session.is_empty() {
            self.parked.push(session);
        }
    }

    pub(in crate::local) fn for_each_session(
        &mut self,
        mut operation: impl FnMut(&mut Self) -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        let mut result = operation(self);
        for index in 0..self.parked.len() {
            std::mem::swap(&mut self.session, &mut self.parked[index]);
            let outcome = operation(self);
            std::mem::swap(&mut self.session, &mut self.parked[index]);
            result = result.and(outcome);
        }
        result
    }

    pub(in crate::local) fn drain_sessions(&mut self) -> Result<(), RuntimeError> {
        self.for_each_session(Self::drain_runtime)
    }

    pub(in crate::local) fn runtime_in_use(&self, runtime_id: &str) -> bool {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .any(|session| session.holds_host_runtime() && session.uses_runtime(runtime_id))
    }

    pub(in crate::local) fn ensure_work_ended(&self) -> Result<(), RuntimeError> {
        if self.session.work_pending() {
            Err(RuntimeError::outstanding_work())
        } else {
            Ok(())
        }
    }

    fn runs_sub_agents(&self, session: &Session) -> bool {
        let ActiveState::Native(native) = &session.active_state else {
            return false;
        };
        session.work_status() == WorkStatus::Active
            || native.snapshot().is_some_and(|view| {
                view.messages
                    .iter()
                    .flat_map(|message| &message.blocks)
                    .flat_map(|block| block.child_links(&view.conversation.id))
                    .any(|id| self.runs_elsewhere(id))
            })
    }

    pub(in crate::local) fn trim_sessions(&mut self) {
        let kept: Vec<bool> = self
            .parked
            .iter()
            .map(|session| session.pinned() || self.runs_sub_agents(session))
            .collect();
        let mut live_idle = self
            .parked
            .iter()
            .zip(&kept)
            .filter(|(session, pinned)| !**pinned && session.active_state.live().is_some())
            .count();
        let mut index = 0;
        while live_idle > RETAINED_IDLE_SESSIONS && index < self.parked.len() {
            if kept[index] {
                index += 1;
                continue;
            }
            if self.parked[index].active_state.live().is_some() {
                let session = self.parked.remove(index);
                let previous = std::mem::replace(&mut self.session, session);
                let snapshot = match self.owned_native_snapshot() {
                    Ok(snapshot) => snapshot,
                    Err(error) => {
                        tracing::warn!(target:"velune_application",event="session_history_credit_refused",detail=%error);
                        let session = std::mem::replace(&mut self.session, previous);
                        self.parked.insert(index, session);
                        index += 1;
                        continue;
                    }
                };
                if let Err(error) = self.shutdown_active() {
                    tracing::warn!(target: "velune_application", event = "session_close_failed", detail = %error);
                }
                if let Some(snapshot) = snapshot {
                    self.session.set_retained_history(snapshot);
                    self.session.history_cache_weight();
                }
                let mut previous = std::mem::replace(&mut self.session, previous);
                previous.invalidate_history_cache_weight();
                self.parked.insert(index, previous);
                live_idle -= 1;
            }
            index += 1;
        }
        self.trim_history_projections();
    }

    fn trim_history_projections(&mut self) {
        let mut history_kept: Vec<bool> = self
            .parked
            .iter()
            .map(|session| session.pinned() || self.runs_sub_agents(session))
            .collect();
        trim_history_sessions(
            &mut self.parked,
            &mut history_kept,
            &self.observed_conversations,
        );
    }
}
