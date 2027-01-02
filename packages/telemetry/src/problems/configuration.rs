//! Conclusive results of an explicitly started configuration read.
use super::{reducer::Ledger, *};
use std::collections::BTreeSet;
use velune_application_api::{ConfigurationSnapshot, HarnessExecutableHealth};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct ListObservation {
    pub(super) peer_id: String,
    pub(super) attempt: u64,
    time: i64,
    complete_history: bool,
    checked_executables: BTreeSet<String>,
    pub(super) failures: Vec<ProblemEvent>,
}

impl ClientTelemetry {
    /// Reconcile a real list attempt. Projection-only/cached directory reads
    /// must not be submitted as new attempts.
    pub fn reconcile_configuration_problems(
        &self,
        scope: &str,
        peer_id: String,
        device_name: String,
        attempt: u64,
        snapshot: ConfigurationSnapshot,
        occurred_at_unix_ms: i64,
    ) -> Result<ProblemSnapshot> {
        if attempt == 0 || peer_id.trim().is_empty() || device_name.trim().is_empty() {
            return Err(Error::InvalidProblemEvent);
        }
        let observation =
            ListObservation::new(peer_id, device_name, attempt, snapshot, occurred_at_unix_ms)?;
        let import_raw = !observation.failures.is_empty();
        self.problem_transaction_with_raw(scope, import_raw, |state| {
            state.configuration(observation)
        })
    }
}

impl ListObservation {
    pub(super) fn can_recover(&self, state: &Ledger, record: &ProblemRecord) -> bool {
        let activity = &record.activity;
        record.status == ProblemStatus::Open
            && state.has_open_activity(&activity.id)
            && state.activity_through(&activity.id) <= self.attempt
            && activity.peer_id.as_deref() == Some(&self.peer_id)
            && ((self.complete_history && activity.id.starts_with("history:"))
                || self.checked_executables.contains(&activity.id))
    }

    fn new(
        peer_id: String,
        device_name: String,
        attempt: u64,
        snapshot: ConfigurationSnapshot,
        time: i64,
    ) -> Result<Self> {
        let complete_history = !snapshot.history_pending && !snapshot.shows_archived;
        let mut failures = Vec::new();
        let mut checked_executables = BTreeSet::new();
        let make = |id,
                    operation,
                    subject,
                    conversation_id,
                    failure,
                    user_facing|
         -> Result<ProblemEvent> {
            let event = ProblemEvent::Failed {
                activity: ProblemActivity {
                    id,
                    operation: LocalizedText::plain(operation),
                    subject,
                    conversation_id,
                    peer_id: Some(peer_id.clone()),
                },
                attempt,
                failure,
                occurred_at_unix_ms: time,
                operation_id: None,
                user_facing,
            };
            event.validate()?;
            Ok(event)
        };
        if !snapshot.history_pending {
            for issue in snapshot.history_failures {
                let id = format!(
                    "history:{}",
                    serde_json::to_string(&(
                        &peer_id,
                        issue.stage,
                        &issue.runtime_id,
                        &issue.conversation_id
                    ))?
                );
                let runtime = snapshot
                    .runtime_instances
                    .iter()
                    .find(|r| r.id == issue.runtime_id)
                    .map(|r| r.name.as_str())
                    .unwrap_or(&issue.runtime_id);
                let subject = [
                    Some(device_name.as_str()),
                    Some(runtime),
                    issue.conversation_id.as_deref(),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" / ");
                failures.push(make(
                    id,
                    "读取会话列表",
                    subject,
                    issue.conversation_id,
                    issue.failure.into_details(),
                    issue.user_facing,
                )?);
            }
        }
        for runtime in snapshot.runtime_instances {
            let id = format!(
                "executable:{}",
                serde_json::to_string(&(&peer_id, &runtime.id))?
            );
            let health = snapshot
                .harness_executable_health
                .as_ref()
                .and_then(|map| map.get(&runtime.id));
            if runtime.enabled && health.is_none() {
                continue;
            }
            checked_executables.insert(id.clone());
            if runtime.enabled
                && let Some(health) = health
                && let Some(failure) = health.diagnostic()
            {
                let copy = match health {
                    HarnessExecutableHealth::Unavailable { user_facing, .. } => {
                        user_facing.as_deref().cloned()
                    }
                    _ => None,
                };
                failures.push(make(
                    id,
                    "检测代理程序",
                    format!("{device_name} / {}", runtime.name),
                    None,
                    failure.into_details(),
                    copy,
                )?);
            }
        }
        Ok(Self {
            peer_id,
            attempt,
            time,
            complete_history,
            checked_executables,
            failures,
        })
    }
}

pub(super) fn reduce(
    state: &mut Ledger,
    observation: ListObservation,
    record_ids: Vec<String>,
) -> Result<()> {
    let previous = state
        .list_attempts
        .entry(observation.peer_id.clone())
        .or_default();
    if observation.attempt <= *previous {
        return Ok(());
    }
    *previous = observation.attempt;
    let failed: BTreeSet<_> = observation
        .failures
        .iter()
        .filter_map(|event| match event {
            ProblemEvent::Failed { activity, .. } => Some(activity.id.clone()),
            _ => None,
        })
        .collect();
    for record in state.visible() {
        let activity = &record.activity;
        if observation.can_recover(state, &record) && !failed.contains(&activity.id) {
            state.recover_list_activity(&activity.id, observation.attempt, observation.time);
        }
    }
    for (event, id) in observation.failures.into_iter().zip(record_ids) {
        state.apply(event, id)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(attempt: u64, complete: bool, fails: bool) -> ListObservation {
        let mut event =
            super::super::tests::sequence::failed(attempt, attempt as i64, "timeout", "failed");
        let ProblemEvent::Failed { activity, .. } = &mut event else {
            unreachable!()
        };
        activity.id = "history:source".into();
        activity.peer_id = Some("peer".into());
        ListObservation {
            peer_id: "peer".into(),
            attempt,
            time: attempt as i64,
            complete_history: complete,
            checked_executables: BTreeSet::new(),
            failures: if fails { vec![event] } else { vec![] },
        }
    }

    #[test]
    fn partial_and_out_of_order_list_results_cannot_recover_or_revive_history() {
        let mut state = Ledger::default();
        reduce(&mut state, observation(1, true, true), vec!["first".into()]).unwrap();
        reduce(&mut state, observation(3, false, false), vec![]).unwrap();
        reduce(&mut state, observation(2, true, false), vec![]).unwrap();
        let record = state.visible().remove(0);
        assert_eq!(
            (record.status, record.occurrences),
            (ProblemStatus::Open, 1)
        );
        reduce(&mut state, observation(4, true, true), vec!["retry".into()]).unwrap();
        let record = state.visible().remove(0);
        assert_eq!((record.id.as_str(), record.occurrences), ("first", 2));
        reduce(&mut state, observation(5, true, false), vec![]).unwrap();
        reduce(&mut state, observation(4, true, true), vec!["late".into()]).unwrap();
        let record = state.visible().remove(0);
        assert_eq!(record.status, ProblemStatus::Recovered);
        assert_eq!(record.ended_at_unix_ms, Some(5));
    }

    #[test]
    fn healthy_list_without_open_records_keeps_ordering_in_memory() {
        let home = tempfile::tempdir().unwrap();
        let owner = ClientTelemetry::open(
            home.path(),
            crate::TelemetryIdentity::new("test", "0.1").unwrap(),
            true,
            None,
        )
        .unwrap();
        let apply = |attempt, failed| {
            owner
                .problem_transaction_with_raw("test", failed, |transaction| {
                    transaction.configuration(observation(attempt, true, failed))
                })
                .unwrap()
        };
        let older = owner.begin_problem_attempt("test").unwrap();
        let newer = owner.begin_problem_attempt("test").unwrap();
        assert!(apply(newer, false).records.is_empty());
        assert!(!home.path().join("problem-journal/checkpoint.json").exists());
        assert!(apply(older, true).records.is_empty());
        let next = owner.begin_problem_attempt("test").unwrap();
        assert_eq!(apply(next, true).records[0].status, ProblemStatus::Open);
        let recovered = owner.begin_problem_attempt("test").unwrap();
        assert_eq!(
            apply(recovered, false).records[0].status,
            ProblemStatus::Recovered
        );
        let checkpoint = home.path().join("problem-journal/checkpoint.json");
        let before = std::fs::read(&checkpoint).unwrap();
        let healthy = owner.begin_problem_attempt("test").unwrap();
        assert_eq!(
            apply(healthy, false).records[0].status,
            ProblemStatus::Recovered
        );
        assert_eq!(std::fs::read(&checkpoint).unwrap(), before);
    }
}
