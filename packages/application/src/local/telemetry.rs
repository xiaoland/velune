use super::*;

impl CoreRuntime {
    pub(crate) fn mcp_recorder(
        &mut self,
        entry: velune_mcp::recording::McpEntrypoint,
    ) -> velune_mcp::recording::Recorder {
        self.mcp_recorder
            .get_or_insert_with(|| {
                let journal = velune_telemetry::LocalJournal::recovering(
                    &self.options.home_directory.join("mcp-logs"),
                )
                .inspect_err(|_| tracing::warn!("MCP journal unavailable"))
                .ok();
                velune_mcp::recording::Recorder::new(entry, journal, self.telemetry.clone())
            })
            .for_entry(entry)
    }

    pub(crate) fn close_mcp_journal(&mut self) {
        if self
            .mcp_recorder
            .take()
            .is_some_and(|r| r.shutdown().is_err())
        {
            tracing::warn!("MCP journal drain not confirmed");
        }
    }

    pub(crate) fn set_telemetry(&mut self, owner: Arc<velune_telemetry::ClientTelemetry>) {
        if let Some(r) = &self.mcp_recorder {
            r.set_telemetry(owner.clone());
        }
        self.telemetry = Some(owner);
        self.publish_execution();
    }

    pub(crate) fn publish_execution(&self) {
        if let Some(owner) = &self.telemetry {
            let count = std::iter::once(&self.session)
                .chain(&self.parked)
                .filter(|session| session.turn_running())
                .count();
            owner.observe_execution(count as u64);
        }
    }
    pub(super) fn started_turn_observation(&mut self) {
        let conversation = self.session.conversation_id().map(str::to_owned);
        let runtime = self.session.execution_runtime_id().map(str::to_owned);
        if let Some(observation) = &mut self.session.turn_observation {
            observation.session_identity(conversation.as_deref(), runtime.as_deref());
            observation.execution_started();
        }
        self.mark_turn_analytics_dispatched();
    }
    pub(super) fn begin_turn_observation(&mut self) {
        self.begin_turn_observation_with_kind(velune_conversation::ExecutionKind::UserTurn);
    }
    pub(super) fn begin_turn_observation_with_kind(
        &mut self,
        kind: velune_conversation::ExecutionKind,
    ) {
        self.session.turn_observation = self.telemetry.as_ref().map(|owner| {
            owner.operation(
                "execution.turn",
                velune_telemetry::TraceCarrier::current().as_ref(),
            )
        });
        if let Some(runner) = self.session.gateway().map(|gateway| gateway.runner()) {
            let unique = !self.session.work_pending();
            let parent = unique
                .then(|| {
                    self.session
                        .turn_observation
                        .as_ref()
                        .and_then(|op| op.carrier())
                })
                .flatten();
            let revision = unique
                .then(|| {
                    self.session
                        .turn_observation
                        .as_ref()
                        .and_then(|op| op.revision())
                })
                .flatten();
            runner.set_telemetry(self.telemetry.clone(), parent, revision);
        }
        self.begin_turn_analytics(kind);
    }

    pub(super) fn complete_failed_turn_observation(
        &mut self,
        outcome: velune_telemetry::Outcome,
        error: &RuntimeError,
    ) {
        if let Some(observation) = &mut self.session.turn_observation {
            observation.failure_class(error.class());
        }
        self.complete_turn_observation(outcome);
    }

    pub(super) fn complete_turn_observation(&mut self, outcome: velune_telemetry::Outcome) {
        if self.session.turn_analytics.is_some() {
            if matches!(outcome, velune_telemetry::Outcome::Failure) {
                self.abort_turn_analytics();
            } else {
                let turn_outcome = match outcome {
                    velune_telemetry::Outcome::Success => {
                        Some(velune_conversation::TurnOutcome::Completed)
                    }
                    velune_telemetry::Outcome::Cancelled => {
                        Some(velune_conversation::TurnOutcome::Cancelled)
                    }
                    velune_telemetry::Outcome::Unknown => None,
                    velune_telemetry::Outcome::Failure => {
                        Some(velune_conversation::TurnOutcome::Failed)
                    }
                };
                self.finish_turn_analytics(None, None, turn_outcome);
            }
        }
        if let Some(mut observation) = self.session.turn_observation.take() {
            if let Some(owner) = &self.telemetry
                && owner.active_revision() != observation.revision()
            {
                let mut result =
                    owner.operation("execution.result", observation.carrier().as_ref());
                result.retain_identity_from(&observation);
                result.correlation_gap(velune_telemetry::CorrelationGap::RetiredGeneration);
                result.execution_finished(outcome);
                result.complete(outcome);
            }
            if self
                .telemetry
                .as_ref()
                .is_none_or(|owner| owner.active_revision() == observation.revision())
            {
                observation.execution_finished(outcome);
            }
            observation.complete(outcome);
        }
    }
}

pub(super) fn observe<T, E>(
    owner: Option<&Arc<velune_telemetry::ClientTelemetry>>,
    name: &'static str,
    body: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let mut observation = owner
        .map(|owner| owner.operation(name, velune_telemetry::TraceCarrier::current().as_ref()));
    let result = if let Some(observation) = &observation {
        observation.run(body)
    } else {
        body()
    };
    if let Some(observation) = &mut observation {
        observation.complete(if result.is_ok() {
            velune_telemetry::Outcome::Success
        } else {
            velune_telemetry::Outcome::Failure
        });
    }
    result
}
