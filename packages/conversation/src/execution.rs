use crate::{Message, MessageIdentityConfirmation, TurnOutcome};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ExecutionKind {
    UserTurn,
    /// A runtime-initiated task with no established link to a user turn.
    Independent,
    ContextMaintenance,
}

/// One native attempt, including attempts that produced no visible items.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecutionRun {
    pub native_id: String,
    pub outcome: Option<TurnOutcome>,
}

/// Evidence for the grouping of messages, independent of whether the runtime
/// exposes identifiers for its attempts.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ExecutionMembership {
    /// Provisional grouping from the order of visible messages.
    #[default]
    Inferred,
    /// The runtime identified the members. The execution may still be active.
    Native,
    /// A projection kept only part of a native execution. Its remaining
    /// messages still belong together, but do not define a replay boundary.
    Partial,
}

/// One unit of work with one outcome. Several user inputs can contribute to
/// it, and a retry can add a native attempt without adding a user input.
/// A delivery receipt alone cannot establish which inputs were consumed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecutionRecord {
    pub id: String,
    pub kind: ExecutionKind,
    pub message_ids: Vec<String>,
    pub outcome: Option<TurnOutcome>,
    #[serde(default)]
    pub membership: ExecutionMembership,
    /// Last native event included in this work when the journal supports
    /// event-level replay. It may have no visible message of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_through: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<ExecutionRun>,
}

impl ExecutionRecord {
    /// Also true for a partial record, so its visible inputs stay together.
    /// Use [`crate::ConversationSnapshot::native_executions`] to locate cuts.
    pub fn has_native_membership(&self) -> bool {
        self.membership != ExecutionMembership::Inferred
    }

    /// A new native attempt can confirm how its messages are grouped.
    /// Only a full history read can restore previously omitted members.
    pub fn confirm_native_membership(&mut self) {
        if self.membership == ExecutionMembership::Inferred {
            self.membership = ExecutionMembership::Native;
        }
    }

    fn retain_members(&mut self, keep: impl Fn(&String) -> bool) {
        let before = self.message_ids.len();
        self.message_ids.retain(keep);
        if before != self.message_ids.len() && self.has_native_membership() {
            self.membership = ExecutionMembership::Partial;
            self.replay_through = None;
            self.outcome = None;
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Activity {
    pub id: String,
    pub execution_id: String,
    pub ended: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Executions {
    pub records: Vec<ExecutionRecord>,
    pub current: Option<Activity>,
}

impl Executions {
    pub fn latest_work(&self) -> Option<&ExecutionRecord> {
        self.records
            .iter()
            .rev()
            .find(|record| record.kind != ExecutionKind::ContextMaintenance)
    }

    pub fn begin(&mut self, kind: ExecutionKind, resume: bool) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let id = format!("activity-{time:x}-{sequence:x}");
        let execution_id = if resume {
            self.records
                .iter_mut()
                .rev()
                .find(|record| {
                    record.kind == kind
                        || (kind == ExecutionKind::UserTurn
                            && record.kind == ExecutionKind::Independent)
                })
                .map(|record| {
                    record.outcome = None;
                    record.replay_through = None;
                    record.id.clone()
                })
        } else {
            None
        }
        .unwrap_or_else(|| {
            self.records.push(ExecutionRecord {
                id: id.clone(),
                kind,
                message_ids: Vec::new(),
                outcome: None,
                membership: ExecutionMembership::Inferred,
                replay_through: None,
                runs: Vec::new(),
            });
            id.clone()
        });
        self.current = Some(Activity {
            id,
            execution_id,
            ended: false,
        });
    }

    pub fn active_record_mut(&mut self) -> Option<&mut ExecutionRecord> {
        let activity = self.current.as_ref().filter(|a| !a.ended)?;
        self.records
            .iter_mut()
            .find(|r| r.id == activity.execution_id)
    }

    pub fn attach(&mut self, message_id: &str) {
        if let Some(record) = self.active_record_mut()
            && !record.message_ids.iter().any(|id| id == message_id)
        {
            record.message_ids.push(message_id.into());
        }
    }

    /// Correct a provisional assignment without discarding unrelated work.
    pub fn detach(&mut self, message_id: &str) {
        if let Some(record) = self
            .records
            .iter_mut()
            .rev()
            .find(|record| record.message_ids.iter().any(|id| id == message_id))
        {
            record.retain_members(|id| id != message_id);
        }
    }

    pub fn finish(&mut self, outcome: Option<TurnOutcome>) {
        if let Some(activity) = &mut self.current
            && !activity.ended
        {
            if let Some(record) = self
                .records
                .iter_mut()
                .find(|r| r.id == activity.execution_id)
                && record.membership != ExecutionMembership::Partial
            {
                record.outcome = outcome;
            }
            activity.ended = true;
        }
    }

    pub fn refine_connection_failure(
        &mut self,
        activity_id: &str,
        execution_id: &str,
        outcome: TurnOutcome,
    ) -> bool {
        if self.current.as_ref().is_some_and(|activity| {
            activity.ended && activity.id == activity_id && activity.execution_id == execution_id
        }) && let Some(record) = self
            .records
            .iter_mut()
            .find(|record| record.id == execution_id && record.outcome == Some(TurnOutcome::Failed))
        {
            record.outcome = Some(outcome);
            return true;
        }
        false
    }

    pub fn record(&self, message_id: &str) -> Option<&ExecutionRecord> {
        self.records
            .iter()
            .find(|r| r.message_ids.iter().any(|id| id == message_id))
    }

    pub fn confirm(&mut self, confirmations: &[MessageIdentityConfirmation]) {
        let ids: BTreeMap<_, _> = confirmations
            .iter()
            .map(|c| (c.previous_id.as_str(), c.current_id.as_str()))
            .collect();
        for record in &mut self.records {
            for id in &mut record.message_ids {
                if let Some(current) = ids.get(id.as_str()) {
                    *id = (*current).into();
                }
            }
            let mut seen = BTreeSet::new();
            record.message_ids.retain(|id| seen.insert(id.clone()));
        }
    }

    pub fn retain(&mut self, messages: &[Message]) {
        self.retain_with_ids(messages, std::iter::empty());
    }

    pub fn retain_with_ids<'a>(
        &mut self,
        messages: &'a [Message],
        retained: impl IntoIterator<Item = &'a str>,
    ) {
        let ids: BTreeSet<_> = messages
            .iter()
            .map(|m| m.id.as_str())
            .chain(retained)
            .collect();
        // An empty native turn has a position but no visible id. Keep it with
        // the preceding retained history, never with a discarded suffix.
        let mut keep_gap = true;
        self.records.retain_mut(|record| {
            let active = self
                .current
                .as_ref()
                .is_some_and(|a| !a.ended && a.execution_id == record.id);
            if record.message_ids.is_empty() {
                return active || (keep_gap && !record.runs.is_empty());
            }
            record.retain_members(|id| ids.contains(id.as_str()));
            keep_gap = !record.message_ids.is_empty();
            active || keep_gap
        });
        if self
            .current
            .as_ref()
            .is_some_and(|a| !self.records.iter().any(|r| r.id == a.execution_id))
        {
            self.current = None;
        }
    }

    pub fn restore(&mut self, previous: &Self, messages: &[Message]) {
        // An ordered native history already specifies membership, outcomes
        // and empty turns. Old live ids cannot reconstruct that order.
        if self
            .records
            .iter()
            .any(ExecutionRecord::has_native_membership)
        {
            self.current = None;
            self.retain(messages);
            return;
        }
        let mut observed = previous.clone();
        observed.current = None;
        observed.retain(messages);
        observed
            .records
            .retain(|record| !record.message_ids.is_empty());
        let claimed: BTreeSet<_> = observed
            .records
            .iter()
            .flat_map(|r| r.message_ids.iter().cloned())
            .collect();
        for record in &mut self.records {
            record.retain_members(|id| !claimed.contains(id));
        }
        self.records.retain(|r| !r.message_ids.is_empty());
        self.records.extend(observed.records);
        let positions: BTreeMap<_, _> = messages
            .iter()
            .enumerate()
            .map(|(index, message)| (message.id.as_str(), index))
            .collect();
        self.records.sort_by_key(|record| {
            record
                .message_ids
                .iter()
                .filter_map(|id| positions.get(id.as_str()).copied())
                .min()
                .unwrap_or(usize::MAX)
        });
        self.current = None;
    }

    pub fn history(
        &mut self,
        id: String,
        kind: ExecutionKind,
        message_ids: Vec<String>,
        outcome: Option<TurnOutcome>,
    ) {
        self.records.push(ExecutionRecord {
            id,
            kind,
            message_ids,
            outcome,
            membership: ExecutionMembership::Inferred,
            replay_through: None,
            runs: Vec::new(),
        });
    }

    pub fn map_ids(&mut self, map: &impl Fn(&str) -> String) {
        for record in &mut self.records {
            record.id = map(&record.id);
            for id in &mut record.message_ids {
                *id = map(id);
            }
        }
        if let Some(activity) = &mut self.current {
            activity.execution_id = map(&activity.execution_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retaining_a_prefix_preserves_empty_turns_only_up_to_its_boundary() {
        let mut executions = Executions::default();
        for (id, visible) in [("a", true), ("b", false), ("c", true), ("d", false)] {
            executions.records.push(ExecutionRecord {
                id: id.into(),
                kind: if visible {
                    ExecutionKind::UserTurn
                } else {
                    ExecutionKind::Independent
                },
                message_ids: if visible { vec![id.into()] } else { vec![] },
                outcome: Some(TurnOutcome::Completed),
                membership: ExecutionMembership::Native,
                replay_through: None,
                runs: vec![ExecutionRun {
                    native_id: id.into(),
                    outcome: Some(TurnOutcome::Completed),
                }],
            });
        }
        executions.retain_with_ids(&[], ["a"]);
        assert_eq!(
            executions
                .records
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[test]
    fn refine_connection_failure_requires_same_ended_activity_and_failed_record() {
        let mut executions = Executions::default();
        executions.begin(ExecutionKind::UserTurn, false);
        let owner = executions.current.clone().unwrap();
        assert!(!executions.refine_connection_failure(
            &owner.id,
            &owner.execution_id,
            TurnOutcome::Completed
        ));
        executions.finish(Some(TurnOutcome::Failed));
        assert!(!executions.refine_connection_failure(
            "other-activity",
            &owner.execution_id,
            TurnOutcome::Completed
        ));
        assert!(!executions.refine_connection_failure(
            &owner.id,
            "other-execution",
            TurnOutcome::Completed
        ));
        assert!(executions.refine_connection_failure(
            &owner.id,
            &owner.execution_id,
            TurnOutcome::Completed
        ));
        assert!(!executions.refine_connection_failure(
            &owner.id,
            &owner.execution_id,
            TurnOutcome::Failed
        ));
        executions.finish(Some(TurnOutcome::Failed));
        assert_eq!(executions.records[0].outcome, Some(TurnOutcome::Completed));
        executions.begin(ExecutionKind::UserTurn, true);
        assert!(!executions.refine_connection_failure(
            &owner.id,
            &owner.execution_id,
            TurnOutcome::Completed
        ));
        assert_eq!(executions.records[0].outcome, None);
    }

    #[test]
    fn explicit_continue_has_new_activity_but_steer_and_identity_share_scope() {
        let mut executions = Executions::default();
        executions.begin(ExecutionKind::UserTurn, false);
        let first = executions.current.clone().unwrap();
        executions.attach("u1");
        executions.attach("work");
        executions.attach("u2");
        executions.finish(Some(TurnOutcome::Cancelled));
        executions.finish(Some(TurnOutcome::Completed));
        assert_eq!(
            executions.record("u1").unwrap().outcome,
            Some(TurnOutcome::Cancelled)
        );
        executions.confirm(&[MessageIdentityConfirmation {
            previous_id: "u1".into(),
            current_id: "native-u1".into(),
        }]);
        executions.map_ids(&|id| format!("segment-1:{id}"));
        executions.begin(ExecutionKind::UserTurn, true);
        assert_ne!(executions.current.as_ref().unwrap().id, first.id);
        assert_eq!(
            executions.current.as_ref().unwrap().execution_id,
            format!("segment-1:{}", first.execution_id)
        );
        assert_eq!(executions.record("segment-1:u2").unwrap().outcome, None);
        executions.finish(Some(TurnOutcome::Completed));
        assert_eq!(
            executions.record("segment-1:native-u1").unwrap().outcome,
            Some(TurnOutcome::Completed)
        );
        assert_eq!(
            executions.record("segment-1:u2").unwrap().outcome,
            Some(TurnOutcome::Completed)
        );
    }

    #[test]
    fn recorded_membership_without_run_ids_wins_and_replay_ids_stay_native() {
        let messages: Vec<Message> = ["a","b","answer"].into_iter().map(|id| {
            serde_json::from_value(serde_json::json!({"id":id,"role":if id == "answer" {"assistant"} else {"user"},"completed":true,"blocks":[]})).unwrap()
        }).collect();
        let mut observed = Executions::default();
        for id in ["a", "b"] {
            observed.begin(ExecutionKind::UserTurn, false);
            observed.attach(id);
            observed.finish(Some(TurnOutcome::Failed));
        }
        let mut history = Executions::default();
        history.history(
            "one".into(),
            ExecutionKind::UserTurn,
            messages.iter().map(|m| m.id.clone()).collect(),
            Some(TurnOutcome::Completed),
        );
        history.records[0].membership = ExecutionMembership::Native;
        history.records[0].replay_through = Some("native-ending".into());
        history.restore(&observed, &messages);
        history.map_ids(&|id| format!("segment/{id}"));
        assert_eq!(history.records.len(), 1);
        let record = history.record("segment/b").unwrap();
        assert_eq!(record.outcome, Some(TurnOutcome::Completed));
        assert_eq!(record.replay_through.as_deref(), Some("native-ending"));
        let mut resumed = history.clone();
        resumed.begin(ExecutionKind::UserTurn, true);
        assert!(
            resumed
                .record("segment/b")
                .unwrap()
                .replay_through
                .is_none()
        );
        history.retain_with_ids(&[], ["segment/a", "segment/b"]);
        let shortened = history.record("segment/a").unwrap();
        assert_eq!(shortened.membership, ExecutionMembership::Partial);
        assert!(shortened.replay_through.is_none());
        assert!(shortened.outcome.is_none());

        // A live result may identify every input without also reporting
        // a replay UUID. Omitting a member still invalidates its endpoint.
        resumed.finish(Some(TurnOutcome::Completed));
        resumed.retain_with_ids(&[], ["segment/a", "segment/answer"]);
        let shortened = resumed.record("segment/a").unwrap();
        assert_eq!(shortened.membership, ExecutionMembership::Partial);
        assert!(shortened.outcome.is_none());

        // A new attempt cannot retroactively restore the dropped input.
        resumed.begin(ExecutionKind::UserTurn, true);
        resumed
            .active_record_mut()
            .unwrap()
            .confirm_native_membership();
        resumed.attach("segment/retry");
        resumed.finish(Some(TurnOutcome::Completed));
        let retried = resumed.record("segment/retry").unwrap();
        assert_eq!(retried.membership, ExecutionMembership::Partial);
        assert!(retried.outcome.is_none());
        assert!(resumed.current.as_ref().unwrap().ended);
    }
}
