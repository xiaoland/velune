use super::{CatalogFile, ProjectStore, RuntimeError, bind_local};
use std::collections::{HashMap, HashSet};
use velune_application_api::{
    ConversationGroupKey as Group, ConversationOrderItem, ConversationPositions, FailureClass,
    ProjectSessionAddress as Session, conversation_group_allows_reorder,
};

/// The document is shared. Only this host's sessions participate in its local
/// directory; ranks still count the other hosts for merged client sections.
#[derive(Default)]
pub(super) struct OrderIndex {
    by_runtime: HashMap<String, HashMap<String, Slots>>,
}

#[derive(Default)]
struct Slots {
    pinned: Option<u32>,
    runtime: Option<u32>,
    projects: Vec<(Option<String>, u32)>,
}

impl OrderIndex {
    pub(super) fn build(catalog: &CatalogFile) -> Result<Self, RuntimeError> {
        let mut index = Self::default();
        for (group, sessions) in catalog.document.orders() {
            validate(group, sessions.iter())?;
            for (position, session) in sessions.iter().enumerate() {
                if session.host_id != catalog.device_host_id {
                    continue;
                }
                let slots = index
                    .by_runtime
                    .entry(session.runtime_id.clone())
                    .or_default()
                    .entry(session.conversation_id.clone())
                    .or_default();
                let position = u32::try_from(position).map_err(|_| invalid_order())?;
                match group {
                    Group::Pinned => slots.pinned = Some(position),
                    Group::Runtime { .. } => slots.runtime = Some(position),
                    Group::Project { path } => slots.projects.push((path.clone(), position)),
                    _ => return Err(invalid_order()),
                }
            }
        }
        Ok(index)
    }
}

impl ProjectStore {
    pub(in crate::local) fn positions(
        &self,
        runtime: &str,
        id: &str,
        project: Option<&str>,
    ) -> Option<ConversationPositions> {
        let slots = self.order.by_runtime.get(runtime)?.get(id)?;
        let positions = ConversationPositions {
            pinned: slots.pinned,
            runtime: slots.runtime,
            project: slots
                .projects
                .iter()
                .find_map(|(key, position)| (key.as_deref() == project).then_some(*position)),
        };
        (positions != ConversationPositions::default()).then_some(positions)
    }

    pub(super) fn set_conversation_order(
        &mut self,
        group: Group,
        mut ordered: Vec<ConversationOrderItem>,
    ) -> Result<bool, RuntimeError> {
        for row in &mut ordered {
            bind_local(&mut row.session.host_id, self.device_host_id());
        }
        validate(&group, ordered.iter().map(|row| &row.session))?;
        let previous = self.catalog.document.order(&group);
        let next = reorder(previous, ordered)?;
        if previous == next {
            return Ok(false);
        }
        let mut catalog = self.catalog.clone();
        catalog
            .document
            .set_order(group, next, &catalog.writer_id, super::super::unix_ms_now());
        self.commit(catalog)?;
        Ok(true)
    }
}

fn invalid_order() -> RuntimeError {
    RuntimeError::invalid("会话排序无效")
}

fn validate<'a>(
    group: &Group,
    sessions: impl Iterator<Item = &'a Session>,
) -> Result<(), RuntimeError> {
    if !conversation_group_allows_reorder(group.clone()) {
        return Err(invalid_order());
    }
    let mut seen = HashSet::new();
    for session in sessions {
        if session.host_id.trim().is_empty()
            || session.runtime_id.trim().is_empty()
            || session.conversation_id.trim().is_empty()
            || !seen.insert(session)
            || matches!(group, Group::Runtime { runtime_id } if *runtime_id != session.runtime_id)
        {
            return Err(invalid_order());
        }
    }
    Ok(())
}

/// A filtered or paged view owns only its visible slots. New rows get new
/// slots; rows on other devices and unloaded pages remain in their old ones.
fn reorder(
    previous: &[Session],
    ordered: Vec<ConversationOrderItem>,
) -> Result<Vec<Session>, RuntimeError> {
    if ordered.is_empty() {
        return Ok(vec![]);
    }
    if ordered.len() == 1 {
        return Err(invalid_order());
    }
    let ranks: HashMap<_, _> = previous
        .iter()
        .enumerate()
        .map(|(i, row)| (row, i as u32))
        .collect();
    let mut slots = Vec::with_capacity(ordered.len());
    let mut next = previous.to_vec();
    for row in &ordered {
        let position = ranks.get(&row.session).copied();
        if row.previous_position != position {
            return Err(RuntimeError::classified_invalid(
                "会话顺序已在其他设备上更改，请刷新后重试".into(),
                FailureClass::Stale,
            ));
        }
        if let Some(position) = position {
            slots.push(position as usize);
        } else {
            slots.push(next.len());
            next.push(row.session.clone());
        }
    }
    slots.sort_unstable();
    for (index, row) in slots.into_iter().zip(ordered) {
        next[index] = row.session;
    }
    Ok(next)
}
