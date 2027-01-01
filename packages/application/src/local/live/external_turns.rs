use super::*;

impl CoreRuntime {
    pub(super) fn external_turn_sources(&self) -> Vec<(String, SessionStore)> {
        self.runtime_instances
            .iter()
            .filter(|runtime| self.runtime_execution_enabled(runtime))
            .filter_map(|runtime| Some((runtime.id.clone(), self.session_store(runtime)?)))
            .collect()
    }

    fn install_external_turns(&mut self, sample: ExternalTurnSample) -> bool {
        if self.elsewhere.at.is_some_and(|at| at >= sample.started) {
            return false;
        }
        let mut found = Vec::new();
        for (runtime_id, source, running) in sample.turns {
            let current = self
                .resolve_runtime_address(&runtime_id)
                .configured_instance()
                .ok()
                .filter(|runtime| self.runtime_execution_enabled(runtime))
                .and_then(|runtime| self.session_store(runtime));
            if current.as_ref() != Some(&source) {
                continue;
            }
            found.extend(
                running
                    .into_iter()
                    .map(|native| external_turn(&runtime_id, &native)),
            );
        }
        self.elsewhere.at = Some(sample.started);
        self.elsewhere.completed_at = Some(sample.completed);
        let changed = self.elsewhere.found != found;
        self.elsewhere.found = found;
        changed
    }

    pub(crate) fn collect_external_turns(&mut self) -> bool {
        let cage_changed = self.collect_cage_turns();
        if let Some(result) = self.elsewhere.pending.as_ref().and_then(|job| job.take()) {
            self.elsewhere.pending = None;
            if let Ok(sample) = result {
                return self.install_external_turns(sample) || cage_changed;
            }
        }
        cage_changed
    }

    pub(in crate::local) fn poll_external_turns(&mut self) {
        self.collect_external_turns();
        let now = Instant::now();
        self.poll_cage_turns(now);
        if self.elsewhere.pending.is_none()
            && self
                .elsewhere
                .completed_at
                .is_none_or(|at| now.duration_since(at) >= LIVENESS_INTERVAL)
        {
            let sources = self.external_turn_sources();
            if sources.is_empty() {
                self.install_external_turns(ExternalTurnSample::read(now, sources));
            } else {
                self.read_external_turns(now, sources);
            }
        }
    }

    pub(crate) fn native_files_changed(&mut self) {
        self.poll_cage_turns(Instant::now());
        if self.elsewhere.pending.is_none() {
            let sources = self.external_turn_sources();
            if sources.is_empty() {
                let now = Instant::now();
                self.install_external_turns(ExternalTurnSample::read(now, sources));
            } else {
                self.read_external_turns(Instant::now(), sources);
            }
        }
    }

    pub(crate) fn external_activity_deadline(&self) -> Option<Instant> {
        (!self.elsewhere.found.is_empty() && self.elsewhere.pending.is_none())
            .then(|| self.elsewhere.completed_at.map(|at| at + LIVENESS_INTERVAL))
            .flatten()
            .into_iter()
            .chain(self.elsewhere.cage.deadline())
            .min()
    }

    fn read_external_turns(&mut self, now: Instant, sources: Vec<(String, SessionStore)>) {
        self.elsewhere.pending = owner_events::Background::spawn(
            "velune-native-activity",
            self.owner_waker(OwnerEvent::Changes),
            move || ExternalTurnSample::read(now, sources),
        )
        .ok();
        if self.elsewhere.pending.is_none() {
            self.elsewhere.completed_at = Some(now);
        }
    }

    pub(in crate::local) fn refresh_external_turns(&mut self) {
        self.collect_external_turns();
        let now = Instant::now();
        self.poll_cage_turns(now);
        if self
            .elsewhere
            .at
            .is_none_or(|at| now.duration_since(at) >= LIVENESS_INTERVAL)
        {
            self.install_external_turns(ExternalTurnSample::read(
                now,
                self.external_turn_sources(),
            ));
        }
    }

    fn external_turn_unowned(
        &self,
        item: &crate::ConversationActivityFact,
        scanned: Option<Instant>,
    ) -> bool {
        let Some(scanned) = scanned else {
            return false;
        };
        !std::iter::once(&self.session)
            .chain(&self.parked)
            .any(|session| {
                session.projected().is_some_and(|snapshot| {
                    snapshot.conversation.id == item.conversation_id
                        && snapshot.conversation.runtime_id == item.context_runtime_id
                }) && (session.executing()
                    || session
                        .last_execution
                        .is_some_and(|at| at + OWN_WRITES_SETTLE >= scanned))
            })
    }

    pub(super) fn external_activity_entries(
        &self,
    ) -> impl Iterator<Item = (&crate::ConversationActivityFact, Option<Instant>)> {
        self.elsewhere
            .found
            .iter()
            .map(move |item| (item, self.elsewhere.at))
            .chain(self.elsewhere.cage.entries())
    }

    pub(in crate::local) fn external_turn_is_active(
        &self,
        runtime_id: &str,
        native_id: &str,
    ) -> bool {
        self.external_activity_entries().any(|(item, scanned)| {
            item.context_runtime_id == runtime_id
                && item.conversation_id == native_id
                && self.external_turn_unowned(item, scanned)
        })
    }

    pub(in crate::local) fn observe_current_external_turn(&mut self) -> bool {
        if !self.can_observe_current_external_turn() {
            return false;
        }
        self.refresh_external_turns();
        self.current_external_turn_is_active()
    }

    pub(in crate::local) fn can_observe_current_external_turn(&self) -> bool {
        matches!(self.session.active_state, ActiveState::History(_))
            && self.session.side.is_none()
            && self.session.unsubmitted_draft.is_none()
    }

    pub(in crate::local) fn current_external_turn_is_active(&self) -> bool {
        self.can_observe_current_external_turn()
            && self.session.projected().is_some_and(|snapshot| {
                self.external_turn_is_active(
                    &snapshot.conversation.runtime_id,
                    &snapshot.conversation.id,
                ) && !self.child_finished_by_local_runtime(
                    snapshot.conversation.parent_conversation_id.as_deref(),
                    &snapshot.conversation.id,
                )
            })
    }

    pub(in crate::local) fn child_finished_by_local_runtime(
        &self,
        parent_id: Option<&str>,
        child: &str,
    ) -> bool {
        let Some(parent_id) = parent_id else {
            return false;
        };
        std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|parent| {
                parent.conversation_id() == Some(parent_id) && parent.active_state.live().is_some()
            })
            .is_some_and(|parent| self.parent_finished_child(parent, child))
    }

    pub(in crate::local) fn elsewhere_conversations(&self) -> Vec<crate::ConversationActivityFact> {
        let enabled_cohub = self.enabled_cohub_runtime_ids();
        let local = self
            .external_activity_entries()
            .filter(|(item, scanned)| self.external_turn_unowned(item, *scanned))
            .map(|(item, _)| item.clone());
        let cohub_candidates: Vec<_> = {
            let cohub = self.elsewhere.cohub.borrow();
            cohub
                .active
                .iter()
                .filter(|(runtime_id, _)| enabled_cohub.contains(runtime_id.as_str()))
                .flat_map(|(runtime_id, ids)| {
                    ids.iter().map(|conversation_id| {
                        running_elsewhere_fact(runtime_id, conversation_id, RunState::Running)
                    })
                })
                .filter(|item| self.external_turn_unowned(item, cohub.scanned_at))
                .collect()
        };
        local
            .chain(cohub_candidates)
            .filter_map(|item| {
                let matches = |segment: &crate::config::ConversationSegmentReference| {
                    segment.runtime_instance_id == item.context_runtime_id
                        && segment.native_conversation_id == item.conversation_id
                        && !segment.deleted
                };
                let Some(link) = self.conversation_link(&item.conversation_id) else {
                    return Some(item);
                };
                if link.segments.last().is_some_and(matches) {
                    let mut item = item;
                    item.conversation_id = link.id.clone();
                    Some(item)
                } else if link.segments.iter().any(matches) {
                    None
                } else {
                    Some(item)
                }
            })
            .collect()
    }

    pub(super) fn parent_finished_child(
        &self,
        parent: &super::super::session::Session,
        child: &str,
    ) -> bool {
        let Ok(work) = parent.work() else {
            return false;
        };
        let pi_path_reference = parent.projected().and_then(|parent| {
            let runtime_id = &parent.conversation.runtime_id;
            let runtime = self
                .resolve_runtime_address(runtime_id)
                .configured_instance()
                .ok()?;
            if runtime.type_id != RuntimeKind::Pi {
                return None;
            }
            self.indexed_pi_path(runtime, child)
                .map(|path| format!("{runtime_id}:{}", path.display()))
        });
        !work
            .iter()
            .filter_map(|task| task.conversation_id.as_deref())
            .any(|id| id == child || pi_path_reference.as_deref() == Some(id))
            && (parent.work_status() == velune_agent_runtime::work::WorkStatus::Settled
                || (!work.is_empty()
                    && work.iter().all(|task| task.conversation_id.is_some())
                    && !parent
                        .active_state
                        .live()
                        .is_some_and(LiveConversation::has_pending_metadata)))
    }
}

pub(super) fn external_turn(runtime_id: &str, native_id: &str) -> crate::ConversationActivityFact {
    running_elsewhere_fact(
        runtime_id,
        &format!("{runtime_id}:{native_id}"),
        RunState::Elsewhere,
    )
}

fn running_elsewhere_fact(
    runtime_id: &str,
    conversation_id: &str,
    run_state: RunState,
) -> crate::ConversationActivityFact {
    crate::ConversationActivityFact {
        run_state,
        running: true,
        own_running: true,
        blocks_idle_submission: true,
        ..crate::ConversationActivityFact::inactive(runtime_id.into(), conversation_id.into())
    }
}
