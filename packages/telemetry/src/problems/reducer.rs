use super::*;
use std::collections::BTreeMap;
use velune_application_api::{Failure, RecoveryContext, UserFacing};

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Ledger {
    activities: BTreeMap<String, Progress>,
    records: BTreeMap<String, StoredRecord>,
    // Legacy observations carry opaque IDs. Preserve the alias and assigned
    // attempt until all legacy producers are removed in 7b.
    legacy_ids: BTreeMap<String, Option<ObservationRef>>,
    operations: BTreeMap<String, Option<ObservationRef>>,
    #[serde(default)]
    raw_operations: BTreeMap<String, String>,
    #[serde(default)]
    raw_aliases: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) list_attempts: BTreeMap<String, u64>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Progress {
    through: u64,
    open: Option<String>,
    #[serde(default)]
    observation_id: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct ObservationRef {
    record_id: String,
    attempt: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredRecord {
    view: ProblemRecord,
    legacy: Option<DiagnosticProblem>,
}

/// One failed attempt of an activity.
struct Occurrence {
    attempt: u64,
    failure: FailureDetails,
    time: i64,
    operation_id: Option<String>,
    legacy: Option<DiagnosticProblem>,
}

impl Ledger {
    pub(super) fn apply(&mut self, event: ProblemEvent, new_id: String) -> Result<()> {
        match event {
            ProblemEvent::Failed {
                activity,
                attempt,
                failure,
                occurred_at_unix_ms,
                operation_id,
                user_facing,
            } => {
                let key = typed_key(&activity.id);
                let reference = self.fail(
                    key,
                    new_id,
                    activity,
                    Occurrence {
                        attempt,
                        failure,
                        time: occurred_at_unix_ms,
                        operation_id: operation_id.clone(),
                        legacy: None,
                    },
                )?;
                if let Some(copy) = user_facing
                    && let Some(record) = reference
                        .as_ref()
                        .and_then(|r| self.records.get_mut(&r.record_id))
                {
                    record.view.user_facing = copy;
                }
                if let Some(operation) = operation_id {
                    // Even a failure below the watermark claims its trace
                    // correlation. A raw report must not recreate that failure.
                    if let Some(prior) = self.operations.insert(operation, reference).flatten()
                        && self
                            .records
                            .get(&prior.record_id)
                            .is_some_and(|r| r.legacy.is_some())
                    {
                        self.dismiss(&prior.record_id, prior.attempt, occurred_at_unix_ms);
                    }
                }
            }
            ProblemEvent::Observed {
                activity,
                attempt,
                observation_id,
                failure,
                occurred_at_unix_ms,
            } => {
                let key = typed_key(&activity.id);
                let progress = self.activities.entry(key.clone()).or_default();
                if attempt <= progress.through {
                    return Ok(());
                }
                if progress.observation_id.as_deref() == Some(&observation_id) {
                    progress.through = attempt;
                    return Ok(());
                }
                match failure {
                    Some(failure) => {
                        self.fail(
                            key.clone(),
                            new_id,
                            activity,
                            Occurrence {
                                attempt,
                                failure,
                                time: occurred_at_unix_ms,
                                operation_id: None,
                                legacy: None,
                            },
                        )?;
                    }
                    None => self.recover(&key, attempt, occurred_at_unix_ms),
                }
                self.activities
                    .get_mut(&key)
                    .ok_or(Error::StorageFormat)?
                    .observation_id = Some(observation_id);
            }
            ProblemEvent::Recovered {
                activity_id,
                through_attempt,
                occurred_at_unix_ms,
            } => self.recover(
                &typed_key(&activity_id),
                through_attempt,
                occurred_at_unix_ms,
            ),
            ProblemEvent::Dismissed {
                record_id,
                through_attempt,
                occurred_at_unix_ms,
            } => self.dismiss(&record_id, through_attempt, occurred_at_unix_ms),
        }
        Ok(())
    }

    fn fail(
        &mut self,
        key: String,
        new_id: String,
        activity: ProblemActivity,
        mut occurrence: Occurrence,
    ) -> Result<Option<ObservationRef>> {
        occurrence.failure.diagnostics = Default::default();
        let attempt = occurrence.attempt;
        let progress = self.activities.entry(key.clone()).or_default();
        if attempt <= progress.through {
            return Ok(None);
        }

        let id = if let Some(open_id) = progress.open.take() {
            let record = self.records.get_mut(&open_id).ok_or(Error::StorageFormat)?;
            if same_cause(&record.view.failure, &occurrence.failure) {
                let Occurrence {
                    failure,
                    time,
                    operation_id,
                    legacy,
                    ..
                } = occurrence;
                record.view.attempt = attempt;
                record.view.last_occurred_at_unix_ms = time;
                record.view.occurrences += 1;
                record.view.user_facing = copy(&activity, &failure, legacy.as_ref());
                record.view.failure = failure;
                record.view.activity = activity;
                record.view.operation_id = operation_id;
                record.legacy = legacy;
                open_id
            } else {
                end(record, ProblemStatus::Superseded, occurrence.time);
                self.insert(new_id, activity, occurrence)?
            }
        } else {
            self.insert(new_id, activity, occurrence)?
        };
        let progress = self.activities.get_mut(&key).ok_or(Error::StorageFormat)?;
        progress.through = attempt;
        progress.open = Some(id.clone());
        Ok(Some(ObservationRef {
            record_id: id,
            attempt,
        }))
    }

    fn insert(
        &mut self,
        id: String,
        activity: ProblemActivity,
        Occurrence {
            attempt,
            failure,
            time,
            operation_id,
            legacy,
        }: Occurrence,
    ) -> Result<String> {
        if self.records.contains_key(&id) {
            return Err(Error::StorageFormat);
        }
        let view = ProblemRecord {
            id: id.clone(),
            user_facing: copy(&activity, &failure, legacy.as_ref()),
            activity,
            attempt,
            failure,
            first_occurred_at_unix_ms: time,
            last_occurred_at_unix_ms: time,
            occurrences: 1,
            status: ProblemStatus::Open,
            ended_at_unix_ms: None,
            operation_id,
        };
        self.records
            .insert(id.clone(), StoredRecord { view, legacy });
        Ok(id)
    }

    fn recover(&mut self, key: &str, through: u64, time: i64) {
        // Replay of a previously committed success can precede a failure.
        // Live success-only activities stay in the transaction's process state.
        let progress = self.activities.entry(key.into()).or_default();
        if through < progress.through {
            return;
        }
        progress.through = through;
        if let Some(id) = progress.open.take()
            && let Some(record) = self.records.get_mut(&id)
        {
            end(record, ProblemStatus::Recovered, time);
        }
    }

    fn dismiss(&mut self, id: &str, through: u64, time: i64) {
        let Some(record) = self.records.get_mut(id) else {
            return;
        };
        if through != record.view.attempt || record.view.status == ProblemStatus::Dismissed {
            return;
        }
        if record.view.status == ProblemStatus::Open {
            for progress in self.activities.values_mut() {
                if progress.open.as_deref() == Some(id) {
                    progress.open = None;
                    break;
                }
            }
        }
        end(record, ProblemStatus::Dismissed, time);
    }

    pub(super) fn visible(&self) -> Vec<ProblemRecord> {
        let mut rows: Vec<_> = self
            .records
            .values()
            .filter(|r| r.view.status != ProblemStatus::Dismissed)
            .map(|r| r.view.clone())
            .collect();
        rows.sort_by_key(|r| (r.last_occurred_at_unix_ms, r.id.clone()));
        rows
    }

    pub(super) fn diagnostics(&self) -> Vec<DiagnosticProblem> {
        let mut rows: Vec<_> = self
            .records
            .values()
            .filter(|r| r.view.status != ProblemStatus::Dismissed)
            .map(StoredRecord::diagnostic)
            .collect();
        rows.sort_by_key(|r| (r.occurred_at_unix_ms, r.id.clone()));
        rows
    }

    /// Roll closed history in bounded batches; watermarks and opaque legacy
    /// aliases are independent of visible history and are never evicted.
    pub(super) fn compact(&mut self) -> Result<bool> {
        let previous_count = self.records.len();
        self.records
            .retain(|_, r| r.view.status != ProblemStatus::Dismissed);
        let mut closed: Vec<_> = self
            .records
            .values()
            .filter(|r| r.view.status != ProblemStatus::Open)
            .map(|r| {
                Ok((
                    r.view.ended_at_unix_ms,
                    r.view.id.clone(),
                    serde_json::to_vec(r)?.len(),
                ))
            })
            .collect::<Result<_>>()?;
        closed.sort();
        let mut bytes: usize = closed.iter().map(|(_, _, size)| size).sum();
        let mut count = closed.len();
        for (_, id, size) in closed {
            if count <= 512 && bytes <= journal::HISTORY_BYTES {
                break;
            }
            self.records.remove(&id);
            bytes -= size;
            count -= 1;
        }
        Ok(self.records.len() != previous_count)
    }

    pub(super) fn max_attempt(&self) -> u64 {
        self.activities
            .values()
            .map(|p| p.through)
            .chain(self.list_attempts.values().copied())
            .max()
            .unwrap_or(0)
    }

    pub(super) fn has_open_activity(&self, id: &str) -> bool {
        self.activities
            .get(&typed_key(id))
            .is_some_and(|progress| progress.open.is_some())
    }

    pub(super) fn activity_through(&self, id: &str) -> u64 {
        self.activities
            .get(&typed_key(id))
            .map_or(0, |progress| progress.through)
    }

    // Persist a previously transient watermark only alongside a failure.
    pub(super) fn restore_success_before_failure(
        &mut self,
        id: &str,
        success: runtime::HealthyWatermark,
    ) {
        if success.through > self.activity_through(id) {
            let key = typed_key(id);
            self.recover(&key, success.through, success.time);
            if let Some(observation_id) = success.observation_id
                && let Some(progress) = self.activities.get_mut(&key)
            {
                progress.observation_id = Some(observation_id);
            }
        }
    }

    pub(super) fn recover_list_activity(&mut self, id: &str, through: u64, time: i64) {
        self.recover(&typed_key(id), through, time);
    }

    // A raw correlation is useful while its last observed shard remains or
    // while the matched record is open. Unseen explicit operations are kept.
    pub(super) fn retire_raw_correlations(
        &mut self,
        retained: &std::collections::BTreeSet<String>,
    ) -> bool {
        let open = |reference: &Option<ObservationRef>| {
            reference.as_ref().is_some_and(|r| {
                self.records.get(&r.record_id).is_some_and(|record| {
                    record.view.status == ProblemStatus::Open && record.view.attempt == r.attempt
                })
            })
        };
        let old_ops: Vec<_> = self
            .raw_operations
            .iter()
            .filter(|(id, shard)| {
                !retained.contains(*shard) && !self.operations.get(*id).is_some_and(open)
            })
            .map(|(id, _)| id.clone())
            .collect();
        let old_aliases: Vec<_> = self
            .raw_aliases
            .iter()
            .filter(|(id, shard)| {
                !retained.contains(*shard) && !self.legacy_ids.get(*id).is_some_and(open)
            })
            .map(|(id, _)| id.clone())
            .collect();
        let changed = !old_ops.is_empty() || !old_aliases.is_empty();
        for id in old_ops {
            self.operations.remove(&id);
            self.raw_operations.remove(&id);
        }
        for id in old_aliases {
            self.legacy_ids.remove(&id);
            self.raw_aliases.remove(&id);
        }
        changed
    }

    // 7b removes the opaque-ID adapter. Both adapters use the same fail,
    // recover and dismiss transitions.
    pub(super) fn record_legacy(
        &mut self,
        mut problem: DiagnosticProblem,
        raw_activity: Option<String>,
        raw_shard: Option<String>,
    ) -> Result<()> {
        problem.id = problem.id.to_ascii_uppercase();
        problem.operation_id = problem.operation_id.filter(|id| !id.is_empty());
        let explicit = raw_activity.is_none();
        if let Some(shard) = raw_shard {
            self.raw_aliases.insert(problem.id.clone(), shard.clone());
            if let Some(operation) = &problem.operation_id {
                self.raw_operations.insert(operation.clone(), shard);
            }
        }
        if let Some(time) = problem.resolved_at_unix_ms {
            self.settle_legacy(problem, time);
            return Ok(());
        }
        if self.legacy_ids.contains_key(&problem.id) {
            return Ok(());
        }
        if let Some(reference) = problem
            .operation_id
            .as_ref()
            .and_then(|id| self.operations.get(id))
            .cloned()
        {
            self.legacy_ids
                .insert(problem.id.clone(), reference.clone());
            if let Some(reference) = reference {
                self.enrich(&reference, &problem, explicit);
            }
            return Ok(());
        }
        let id = problem
            .activity_key
            .clone()
            .or(raw_activity)
            .or_else(|| problem.operation_id.clone())
            .unwrap_or_else(|| problem.id.clone());
        let key = serde_json::to_string(&("legacy", &problem.peer_id, &id))?;
        if !explicit
            && problem.operation_id.as_deref() == Some(id.as_str())
            && self.activities.contains_key(&key)
        {
            return Ok(());
        }
        let attempt = self
            .activities
            .get(&key)
            .map_or(Some(1), |p| p.through.checked_add(1))
            .ok_or(Error::StorageFormat)?;
        let activity = ProblemActivity {
            id,
            operation: LocalizedText::plain(&problem.source),
            subject: match problem
                .activity_key
                .as_ref()
                .or(problem.peer_id.as_ref())
                .or(problem.operation_id.as_ref())
            {
                Some(context) => format!("{} ({context})", problem.source),
                None => problem.source.clone(),
            },
            conversation_id: None,
            peer_id: problem.peer_id.clone(),
        };
        let mut failure = Failure::new(problem.failure_class, problem.detail.clone())
            .with_code(problem.code.clone().unwrap_or_default())
            .into_details();
        failure.phase = problem.phase.clone().unwrap_or_default();
        let reference = self.fail(
            key,
            problem.id.clone(),
            activity,
            Occurrence {
                attempt,
                failure,
                time: problem.occurred_at_unix_ms,
                operation_id: problem.operation_id.clone(),
                legacy: Some(problem.clone()),
            },
        )?;
        if let Some(reference) = reference {
            if let Some(operation) = problem.operation_id {
                self.operations.insert(operation, Some(reference.clone()));
            }
            self.legacy_ids.insert(problem.id, Some(reference));
        }
        Ok(())
    }

    // Existing core failure notices express settlement as a resolved DTO with
    // the original observation ID. Translate that fact to recovery, and keep
    // its display copy for the transitional projection only.
    fn settle_legacy(&mut self, mut problem: DiagnosticProblem, time: i64) {
        let reference = self
            .legacy_ids
            .get(&problem.id)
            .cloned()
            .or_else(|| {
                problem
                    .operation_id
                    .as_ref()
                    .and_then(|id| self.operations.get(id))
                    .cloned()
            })
            .flatten();
        self.legacy_ids
            .insert(problem.id.clone(), reference.clone());
        if let Some(operation) = &problem.operation_id {
            self.operations
                .entry(operation.clone())
                .or_insert(reference.clone());
        }
        let Some(reference) = reference else { return };
        let Some(record) = self.records.get_mut(&reference.record_id).filter(|r| {
            r.view.attempt == reference.attempt && r.view.status == ProblemStatus::Open
        }) else {
            return;
        };
        let Some(prior) = &record.legacy else { return };
        problem.inherit_context(prior);
        record.legacy = Some(problem);
        self.recover_reference(&reference, time);
    }

    fn recover_reference(&mut self, reference: &ObservationRef, time: i64) {
        if let Some(key) = self
            .activities
            .iter()
            .find(|(_, p)| p.open.as_deref() == Some(&reference.record_id))
            .map(|(key, _)| key.clone())
        {
            self.recover(&key, reference.attempt, time);
        }
    }

    fn enrich(&mut self, reference: &ObservationRef, problem: &DiagnosticProblem, explicit: bool) {
        let Some(record) = self.records.get_mut(&reference.record_id).filter(|r| {
            r.view.attempt == reference.attempt && r.view.status == ProblemStatus::Open
        }) else {
            return;
        };
        let Some(prior) = record.legacy.as_mut() else {
            return;
        };
        if explicit {
            let mut replacement = problem.clone();
            replacement.inherit_context(prior);
            *prior = replacement;
            record.view.failure.message.clone_from(&problem.detail);
            record.view.user_facing =
                copy(&record.view.activity, &record.view.failure, Some(prior));
        } else {
            prior.inherit_context(problem);
            record.view.user_facing =
                copy(&record.view.activity, &record.view.failure, Some(prior));
        }
    }

    pub(super) fn finish_legacy(&mut self, ids: Vec<String>, dismiss: bool, time: i64) {
        for id in ids {
            let id = id.to_ascii_uppercase();
            let reference = self.legacy_ids.get(&id).cloned().unwrap_or_else(|| {
                self.records
                    .values()
                    .find(|r| {
                        r.legacy.is_none() && legacy::typed_alias(&r.view.id, r.view.attempt) == id
                    })
                    .map(|r| ObservationRef {
                        record_id: r.view.id.clone(),
                        attempt: r.view.attempt,
                    })
            });
            let Some(reference) = reference else { continue };
            if dismiss {
                self.dismiss(&reference.record_id, reference.attempt, time);
            } else {
                self.recover_reference(&reference, time);
            }
        }
    }
}

fn typed_key(id: &str) -> String {
    format!("typed:{id}")
}

fn copy(
    activity: &ProblemActivity,
    failure: &FailureDetails,
    legacy: Option<&DiagnosticProblem>,
) -> UserFacing {
    let mut copy = UserFacing::for_failure(
        failure,
        activity.operation.clone(),
        RecoveryContext {
            conversation_id: activity.conversation_id.as_deref(),
            target: activity.peer_id.as_deref(),
        },
    );
    if let Some(legacy) = legacy {
        if let Some(title) = &legacy.title {
            copy.title.clone_from(title);
        }
        if let Some(explanation) = &legacy.explanation {
            copy.explanation.clone_from(explanation);
        }
        if let Some(recovery) = &legacy.recovery {
            copy.recovery.clone_from(recovery);
        }
    }
    copy
}

fn same_cause(a: &FailureDetails, b: &FailureDetails) -> bool {
    a.class() == b.class() && a.code == b.code && a.phase == b.phase
}

fn end(record: &mut StoredRecord, status: ProblemStatus, time: i64) {
    record.view.status = status;
    record.view.ended_at_unix_ms = Some(time);
}

impl StoredRecord {
    fn diagnostic(&self) -> DiagnosticProblem {
        let r = &self.view;
        let mut problem = self.legacy.clone().unwrap_or_else(|| {
            let copy = r.user_facing.clone();
            DiagnosticProblem {
                id: legacy::typed_alias(&r.id, r.attempt),
                occurred_at_unix_ms: r.last_occurred_at_unix_ms,
                source: format!("{} · {}", r.activity.operation.template, r.activity.subject),
                detail: r.failure.message.clone(),
                code: Some(r.failure.code.clone()),
                phase: Some(r.failure.phase.clone()),
                operation_id: r.operation_id.clone(),
                peer_id: r.activity.peer_id.clone(),
                activity_key: Some(r.activity.id.clone()),
                runtime_id: None,
                logical_conversation_id_sha256: r
                    .activity
                    .conversation_id
                    .as_deref()
                    .map(crate::diagnostic_id),
                resolved_at_unix_ms: r.ended_at_unix_ms,
                failure_class: r.failure.class(),
                title: Some(copy.title),
                explanation: Some(copy.explanation),
                recovery: Some(copy.recovery),
                shutdown_work_ids: vec![],
            }
        });
        if problem.resolved_at_unix_ms.is_none() {
            problem.detail.clone_from(&r.failure.message);
            problem.failure_class = r.failure.class();
            problem.code = (!r.failure.code.is_empty()).then(|| r.failure.code.clone());
            problem.phase = (!r.failure.phase.is_empty()).then(|| r.failure.phase.clone());
        }
        problem.occurred_at_unix_ms = r.last_occurred_at_unix_ms;
        problem.resolved_at_unix_ms = r.ended_at_unix_ms;
        problem
    }
}
