use crate::conversation::{ConversationSnapshot, ExecutionKind};
use std::collections::HashMap;

/// Codex copies whole native turns. The first input owns the edit boundary,
/// the last input owns the result. A retry can move that result to a later turn.
pub struct CodexForkPoints<'a> {
    initial: Option<&'a str>,
    before: HashMap<&'a str, &'a str>,
    through: HashMap<&'a str, &'a str>,
}

impl<'a> CodexForkPoints<'a> {
    pub fn new(snapshot: &'a ConversationSnapshot) -> Self {
        let mut points = Self {
            initial: None,
            before: HashMap::new(),
            through: HashMap::new(),
        };
        let mut previous = None;
        for (index, work) in snapshot.native_executions().enumerate() {
            let Some(work) = work else {
                previous = None;
                continue;
            };
            let record = work.record;
            let before = previous;
            previous = record
                .runs
                .last()
                .filter(|run| !work.active && run.outcome.is_some())
                .map(|run| run.native_id.as_str());
            if record.kind != ExecutionKind::UserTurn {
                continue;
            }
            let (Some(first), Some(last)) = (work.first_user, work.last_user) else {
                continue;
            };
            let Some(start) = first.branch_point.as_deref() else {
                continue;
            };
            if record.runs.first().is_none_or(|run| run.native_id != start) {
                continue;
            }
            if index == 0 {
                points.initial = Some(&first.id);
            } else if let Some(before) = before {
                points.before.insert(&first.id, before);
            }
            if let Some(end) = previous
                && record.outcome.is_some()
                && last
                    .branch_point
                    .as_deref()
                    .is_some_and(|id| record.runs.iter().any(|run| run.native_id == id))
            {
                points.through.insert(&last.id, end);
            }
        }
        points
    }

    pub fn starts_history(&self, user: &str) -> bool {
        self.initial == Some(user)
    }

    pub fn can_rewind(&self, user: &str) -> bool {
        self.starts_history(user) || self.before.contains_key(user)
    }

    pub fn before(&self, user: &str) -> Option<&'a str> {
        self.before.get(user).copied()
    }

    pub fn through(&self, user: &str) -> Option<&'a str> {
        self.through.get(user).copied()
    }
}
