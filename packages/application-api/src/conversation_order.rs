//! Move visible siblings without changing a fork relationship. The input is
//! the exact flattened section that supplies the client's insertion lines.
use crate::{
    ConversationGroupKey, ConversationOrderItem, ConversationPositions, ProjectLibraryOperation,
    ProjectSessionAddress, conversation_group_allows_reorder,
};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Debug, uniffi::Record)]
pub struct ConversationOrderRow {
    pub session: ProjectSessionAddress,
    /// Absent for flat sections, including a fork whose parent isn't in this group.
    pub fork_parent_id: Option<String>,
    pub positions: Option<ConversationPositions>,
}

#[derive(uniffi::Object)]
pub struct ConversationOrderPlan {
    group: ConversationGroupKey,
    rows: Vec<ConversationOrderItem>,
    parents: Vec<Option<usize>>,
    ends: Vec<usize>,
}

#[uniffi::export]
impl ConversationOrderPlan {
    #[uniffi::constructor]
    pub fn new(group: ConversationGroupKey, rows: Vec<ConversationOrderRow>) -> Arc<Self> {
        let mut ids = HashMap::with_capacity(rows.len());
        let mut parents = Vec::with_capacity(rows.len());
        let mut ends: Vec<_> = (1..=rows.len()).collect();
        for (index, row) in rows.iter().enumerate() {
            let host = row.session.host_id.as_str();
            let parent = row
                .fork_parent_id
                .as_deref()
                .and_then(|id| ids.get(&(host, id)).copied());
            parents.push(parent);
            ids.insert((host, row.session.conversation_id.as_str()), index);
        }
        for i in (0..parents.len()).rev() {
            if let Some(parent) = parents[i] {
                ends[parent] = ends[parent].max(ends[i]);
            }
        }
        let rows = rows
            .into_iter()
            .map(|row| ConversationOrderItem {
                session: row.session,
                previous_position: row.positions.and_then(|p| p.position(&group)),
            })
            .collect();
        Arc::new(Self {
            group,
            rows,
            parents,
            ends,
        })
    }

    /// Indices are in display order and include the source. A caller can use
    /// the same stops for direct manipulation, keyboard and assistive actions.
    pub fn siblings(&self, source: u32) -> Vec<u32> {
        let Some(parent) = self.parents.get(source as usize) else {
            return vec![];
        };
        if !conversation_group_allows_reorder(self.group.clone()) {
            return vec![];
        }
        self.parents
            .iter()
            .enumerate()
            .filter_map(|(i, p)| (p == parent).then_some(i as u32))
            .collect()
    }

    pub fn end_index(&self, row: u32) -> u32 {
        self.ends.get(row as usize).copied().unwrap_or_default() as u32
    }

    /// Move to the given sibling's place. A downward insertion goes after
    /// that sibling's last visible child. Collapsed children stay in the store.
    pub fn move_to(&self, source: u32, destination: u32) -> Option<ProjectLibraryOperation> {
        if source == destination || !self.siblings(source).contains(&destination) {
            return None;
        }
        let (from, to) = (source as usize, destination as usize);
        let mut ordered = self.rows.clone();
        let end = self.ends[from];
        if from < to {
            ordered[from..self.ends[to]].rotate_left(end - from);
        } else {
            ordered[to..end].rotate_right(end - from);
        }
        Some(ProjectLibraryOperation::SetConversationOrder {
            group: self.group.clone(),
            ordered,
        })
    }

    pub fn restore(&self) -> Option<ProjectLibraryOperation> {
        (conversation_group_allows_reorder(self.group.clone())
            && self.rows.iter().any(|row| row.previous_position.is_some()))
        .then(|| ProjectLibraryOperation::SetConversationOrder {
            group: self.group.clone(),
            ordered: vec![],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(host: &str, id: &str, parent: Option<&str>) -> ConversationOrderRow {
        ConversationOrderRow {
            session: ProjectSessionAddress {
                host_id: host.into(),
                runtime_id: "r".into(),
                conversation_id: id.into(),
            },
            fork_parent_id: parent.map(str::to_owned),
            positions: None,
        }
    }

    #[test]
    fn branches_move_intact_while_children_only_move_between_siblings() {
        let rows = vec![
            row("mac", "a", None),
            row("mac", "x", Some("a")),
            row("mac", "y", Some("a")),
            row("work", "b", None),
            row("work", "z", Some("b")),
            row("work", "other", Some("a")),
        ];
        let plan = ConversationOrderPlan::new(ConversationGroupKey::Pinned, rows.clone());
        assert_eq!(plan.siblings(0), [0, 3, 5]);
        assert_eq!(plan.siblings(2), [1, 2]);
        assert_eq!(plan.end_index(0), 3);
        let moved = |from, to| {
            let Some(ProjectLibraryOperation::SetConversationOrder { ordered, .. }) =
                plan.move_to(from, to)
            else {
                panic!("expected a move")
            };
            ordered
                .into_iter()
                .map(|row| row.session.conversation_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(moved(0, 3), ["b", "z", "a", "x", "y", "other"]);
        assert_eq!(moved(3, 0), ["b", "z", "a", "x", "y", "other"]);
        assert_eq!(moved(1, 2), ["a", "y", "x", "b", "z", "other"]);
        assert!(plan.move_to(1, 3).is_none());
        assert!(plan.move_to(0, 0).is_none());
        assert!(plan.move_to(8, 0).is_none());
        assert!(plan.restore().is_none());
        let flat = ConversationOrderPlan::new(ConversationGroupKey::All, rows);
        assert!(flat.move_to(0, 3).is_none());
    }
}
