use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use velune_agent_runtime::cohub::{CohubOpen, CohubSession};

pub(crate) struct CohubLivenessRead {
    runtime_id: String,
    reader: runtime_source::Reader,
    preparation: runtime_execution::ExecutionPreparation,
}

impl CohubLivenessRead {
    pub(crate) fn load(self) -> (String, Result<Vec<String>, String>) {
        let result = (|| {
            let resources = self.preparation.resolve_default_resources()?;
            let reader = self.reader.with_prepared_resources(resources.as_ref());
            let runtime_source::Reader::Cohub(config) = reader.as_ref() else {
                unreachable!("Cohub liveness source");
            };
            velune_agent_runtime::cohub::list_active_conversations(config, &self.runtime_id)
                .map_err(|error| RuntimeError::context("观察 Cohub 活跃会话", error))
        })();
        (self.runtime_id, result.map_err(|error| error.to_string()))
    }
}

#[derive(Default)]
pub(in crate::local) enum CohubObservation {
    #[default]
    None,
    Connecting(ObservationCancellation),
    Live {
        bridge: Box<CohubSession>,
        source: runtime_source::RuntimeSourceKey,
        revision: Option<u64>,
    },
    RetryAt(Instant),
}

pub(in crate::local) struct ObservationCancellation(Arc<AtomicBool>);

impl Drop for ObservationCancellation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

impl CohubObservation {
    pub(in crate::local) fn is_live(&self) -> bool {
        matches!(self, Self::Live { .. })
    }

    fn can_connect(&self, now: Instant) -> bool {
        matches!(self, Self::None) || matches!(self, Self::RetryAt(at) if now >= *at)
    }
}

pub(crate) struct CohubObservationRequest {
    key: session::SessionKey,
    source: runtime_source::RuntimeSourceKey,
    conversation_id: String,
    preparation: runtime_execution::ExecutionPreparation,
    seed: velune_agent_runtime::cohub::CohubResumeSeed,
    cancelled: Arc<AtomicBool>,
}

pub(crate) struct CohubObservationResult {
    request: CohubObservationRequest,
    connection: Result<Box<CohubSession>, RuntimeError>,
}

impl CohubObservationRequest {
    pub(crate) fn connect(self) -> CohubObservationResult {
        let connection = (|| {
            if self.cancelled.load(Ordering::Acquire) {
                return Err(RuntimeError::invalid("Cohub 会话观察已关闭"));
            }
            let runtime_id = self.source.runtime_id();
            let native_id = self
                .conversation_id
                .strip_prefix(&format!("{runtime_id}:"))
                .ok_or_else(|| {
                    RuntimeError::invalid_conversation_id(&self.conversation_id, runtime_id)
                })?;
            let prepared = self.preparation.prepare()?;
            let reader = self
                .source
                .reader()
                .with_prepared_resources(prepared.as_ref());
            let runtime_source::Reader::Cohub(config) = reader.as_ref() else {
                unreachable!("Cohub observation source");
            };
            CohubSession::open(
                config,
                runtime_id,
                CohubOpen::Observe {
                    native_id,
                    cancelled: &self.cancelled,
                    seed: Some(&self.seed),
                },
            )
            .map(Box::new)
            .map_err(|error| RuntimeError::context("Cohub 会话观察", error))
        })();
        CohubObservationResult {
            request: self,
            connection,
        }
    }

    pub(crate) fn defer(self) -> CohubObservationResult {
        CohubObservationResult {
            request: self,
            connection: Err(RuntimeError::busy()),
        }
    }
}

fn history_address(session: &session::Session) -> Option<(&str, &str)> {
    if session.side.is_some()
        || session.logical_projection.is_some()
        || session.unsubmitted_draft.is_some()
    {
        return None;
    }
    let ActiveState::History(history) = &session.active_state else {
        return None;
    };
    Some((&history.conversation.runtime_id, &history.conversation.id))
}

impl CoreRuntime {
    pub(super) fn cohub_liveness_read(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<CohubLivenessRead, RuntimeError> {
        let reader = runtime_source::Reader::Cohub(Box::new(self.cohub_history_config(runtime)?));
        let preparation = self.history_preparation(runtime, &reader)?;
        Ok(CohubLivenessRead {
            runtime_id: runtime.id.clone(),
            reader,
            preparation,
        })
    }

    pub(crate) fn observes_cohub_history(&self) -> bool {
        self.observed_conversations.iter().any(|(runtime_id, _)| {
            self.resolve_runtime_address(runtime_id)
                .configured_instance()
                .is_ok_and(|runtime| {
                    self.runtime_execution_enabled(runtime) && runtime.type_id == RuntimeKind::Cohub
                })
        })
    }

    pub(crate) fn take_cohub_observation(&mut self) -> Option<CohubObservationRequest> {
        let now = Instant::now();
        let request = std::iter::once(&self.session)
            .chain(&self.parked)
            .find_map(|session| {
                let (runtime_id, conversation_id) = history_address(session)?;
                if !session.cohub_observation.can_connect(now)
                    || !session.history_turn_running()
                    || !self
                        .observed_conversations
                        .contains(&(runtime_id.to_owned(), conversation_id.to_owned()))
                {
                    return None;
                }
                let runtime = self
                    .resolve_runtime_address(runtime_id)
                    .configured_instance()
                    .ok()?;
                if !self.runtime_execution_enabled(runtime) || runtime.type_id != RuntimeKind::Cohub
                {
                    return None;
                }
                let source = self.runtime_source_key(runtime).ok()?;
                Some(CohubObservationRequest {
                    key: session.key,
                    conversation_id: conversation_id.to_owned(),
                    preparation: self.history_preparation(runtime, source.reader()).ok()?,
                    source,
                    seed: session.cohub_seed(session.projected()?),
                    cancelled: Arc::new(AtomicBool::new(false)),
                })
            })?;
        self.cohub_observation_session(request.key)?
            .cohub_observation =
            CohubObservation::Connecting(ObservationCancellation(request.cancelled.clone()));
        Some(request)
    }

    fn cohub_observation_session(
        &mut self,
        key: session::SessionKey,
    ) -> Option<&mut session::Session> {
        std::iter::once(&mut self.session)
            .chain(&mut self.parked)
            .find(|session| session.key == key)
    }

    pub(crate) fn finish_cohub_observation(&mut self, result: CohubObservationResult) {
        let CohubObservationResult {
            request,
            connection,
        } = result;
        let address = (
            request.source.runtime_id().to_owned(),
            request.conversation_id,
        );
        let wanted =
            self.observed_conversations.contains(&address) && request.source.is_current(self);
        let Some(session) = self.cohub_observation_session(request.key) else {
            return;
        };
        if !matches!(&session.cohub_observation, CohubObservation::Connecting(ObservationCancellation(cancelled))
            if Arc::ptr_eq(cancelled, &request.cancelled))
        {
            return;
        }
        if !wanted
            || request.cancelled.load(Ordering::Acquire)
            || history_address(session) != Some((&address.0, &address.1))
        {
            session.cohub_observation = CohubObservation::None;
            return;
        }
        session.cohub_observation = match connection {
            Ok(bridge) => CohubObservation::Live {
                bridge,
                source: request.source,
                revision: None,
            },
            Err(error) => {
                tracing::debug!(target: "velune_application", event = "cohub_observation_connect_failed", detail = %error);
                CohubObservation::RetryAt(Instant::now() + COHUB_LIVENESS_INTERVAL)
            }
        };
    }

    pub(crate) fn cohub_observation_deadline(&self) -> Option<Instant> {
        let now = Instant::now();
        std::iter::once(&self.session)
            .chain(&self.parked)
            .filter_map(|session| {
                let CohubObservation::RetryAt(at) = session.cohub_observation else {
                    return None;
                };
                let (runtime, id) = history_address(session)?;
                (at > now
                    && session.history_turn_running()
                    && self
                        .observed_conversations
                        .iter()
                        .any(|address| address.0 == runtime && address.1 == id))
                .then_some(at)
            })
            .min()
    }

    pub(crate) fn advance_cohub_observations(&mut self) {
        let current: BTreeSet<_> = std::iter::once(&self.session)
            .chain(&self.parked)
            .filter_map(|session| {
                let CohubObservation::Live { source, .. } = &session.cohub_observation else {
                    return None;
                };
                source.is_current(self).then_some(session.key)
            })
            .collect();
        let waker = self.owner_waker(OwnerEvent::Cohub);
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            if !session.cohub_observation.is_live() {
                continue;
            }
            let address =
                history_address(session).map(|(runtime, id)| (runtime.to_owned(), id.to_owned()));
            let Some((runtime_id, id)) = address.filter(|address| {
                current.contains(&session.key) && self.observed_conversations.contains(address)
            }) else {
                session.cohub_observation = CohubObservation::None;
                continue;
            };
            let CohubObservation::Live {
                bridge, revision, ..
            } = &mut session.cohub_observation
            else {
                unreachable!()
            };
            if let Some(waker) = &waker {
                bridge.register_waker(waker);
            }
            let polled = bridge.poll();
            let snapshot = bridge
                .snapshot()
                .filter(|snapshot| Some(snapshot.revision) != *revision);
            if let Some(snapshot) = snapshot {
                *revision = Some(snapshot.revision);
                let mut snapshot = snapshot.clone();
                let running = bridge.turn_running();
                let ActiveState::History(history) = &session.active_state else {
                    unreachable!("observed history")
                };
                transcript_window::merge_history(&mut snapshot, std::iter::once(history.as_ref()));
                bridge.apply_retained_usage(&mut snapshot);
                let mut basis = history.cohub_resume.clone().unwrap_or_default();
                bridge.update_resume_basis(Arc::make_mut(&mut basis));
                let history = session.history_mut().expect("observed history");
                history.cohub_resume = Some(basis);
                history.run_state = snapshot.run_state;
                history.revision = history.revision.saturating_add(1);
                history.conversation.title = snapshot.conversation.title;
                history.messages = snapshot.messages;
                history.executions = snapshot.executions;
                history.pending_interactions = snapshot.pending_interactions;
                history.follow_up.queue = snapshot.follow_up.queue;
                history.actions.can_cancel = snapshot.actions.can_cancel;
                self.elsewhere
                    .note_cohub_conversation_running(&runtime_id, &id, running);
                let now = Instant::now();
                let watch = SourceWatch::for_session(session, &id, now);
                watch.cohub_live_at = Some(now);
                watch.refresh_generation = watch.refresh_generation.wrapping_add(1);
                watch.refresh_requested = false;
                watch.next_check = now + COHUB_LIVENESS_INTERVAL;
            }
            if let Err(error) = polled {
                tracing::debug!(target: "velune_application", event = "cohub_observation_disconnected", detail = %error);
                let now = Instant::now();
                SourceWatch::for_session(session, &id, now).request_refresh(now);
                session.cohub_observation =
                    CohubObservation::RetryAt(now + COHUB_LIVENESS_INTERVAL);
            }
        }
    }

    pub(in crate::local) fn note_hidden_cohub_histories(
        &mut self,
        visible: &BTreeSet<(String, String)>,
    ) {
        let cohub_ids = self.enabled_cohub_runtime_ids();
        let now = Instant::now();
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            let Some((runtime_id, id)) = history_address(session) else {
                continue;
            };
            if !cohub_ids.contains(runtime_id) {
                continue;
            }
            let address = (runtime_id.to_owned(), id.to_owned());
            if self.observed_conversations.contains(&address) && !visible.contains(&address) {
                session.cohub_observation = CohubObservation::None;
                SourceWatch::for_session(session, &address.1, now).request_refresh(now);
            }
        }
    }
}
