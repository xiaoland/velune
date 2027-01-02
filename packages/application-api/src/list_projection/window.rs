use super::{
    ATTENTION, ConversationListQuery, ListRow, LoadedConversationFacts, compare_list_groups,
};
use crate::{
    ConversationBrowserGrouping, ConversationBrowserPreferences, ConversationGroup,
    ConversationGroupKey, ConversationGroupSignals, ConversationStatusGroup,
};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug, uniffi::Record)]
pub struct LoadedConversationGroup {
    pub group: ConversationGroup,
    pub indices: Vec<u32>,
    /// Present when signals only describe the loaded rows, without a host summary.
    pub signals_loaded_only: Option<u32>,
}

#[derive(Debug, uniffi::Enum)]
pub enum LoadedConversationSearch {
    None,
    /// The source already selected matches for the current query.
    Matched,
    Query {
        text: String,
    },
}

/// Retains one revision of loaded facts across changes to the window's intent.
#[derive(uniffi::Object)]
pub struct LoadedConversationWindow {
    rows: Vec<LoadedConversationFacts>,
    pins: Vec<usize>,
}

#[uniffi::export]
impl LoadedConversationWindow {
    #[uniffi::constructor]
    pub fn new(rows: Vec<LoadedConversationFacts>) -> Arc<Self> {
        let pins = rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| (row.pinned && !row.archived && !row.child).then_some(index))
            .collect();
        Arc::new(Self { rows, pins })
    }

    /// Page descriptors must belong to the current intent. Local queries derive their own totals.
    /// Indices address the input rows.
    pub fn project(
        &self,
        pages: Vec<ConversationGroup>,
        preferences: ConversationBrowserPreferences,
        archived: bool,
        search: LoadedConversationSearch,
        device_in_scope: bool,
    ) -> Vec<LoadedConversationGroup> {
        let searching = !matches!(search, LoadedConversationSearch::None);
        let query = match search {
            LoadedConversationSearch::Query { text } => Some(ConversationListQuery::new(&text)),
            _ => None,
        };
        let rows: Vec<_> = if device_in_scope {
            self.rows.iter().map(ListRow::from).collect()
        } else if archived {
            Vec::new()
        } else {
            self.pins
                .iter()
                .map(|&index| ListRow::from(&self.rows[index]))
                .collect()
        };
        let source = |index: usize| {
            if device_in_scope {
                index
            } else {
                self.pins[index]
            }
        };
        let grouping = match (preferences.grouping, archived) {
            (ConversationBrowserGrouping::Status, true) => ConversationBrowserGrouping::None,
            (grouping, _) => grouping,
        };
        let belongs_to_axis = |key: &ConversationGroupKey| match key {
            ConversationGroupKey::Pinned => !archived,
            ConversationGroupKey::Status {
                status: ConversationStatusGroup::Attention,
            } => !archived,
            ConversationGroupKey::Status { .. } => grouping == ConversationBrowserGrouping::Status,
            ConversationGroupKey::All => grouping == ConversationBrowserGrouping::None,
            ConversationGroupKey::Runtime { .. } => {
                grouping == ConversationBrowserGrouping::Runtime
            }
            ConversationGroupKey::Project { .. } => {
                grouping == ConversationBrowserGrouping::Project
            }
        };

        let mut members = BTreeMap::<ConversationGroupKey, Vec<usize>>::new();
        for (index, row) in rows.iter().enumerate() {
            let mut keys: Vec<ConversationGroupKey> = row
                .groups(&preferences, archived, device_in_scope, || {
                    query
                        .as_ref()
                        .is_none_or(|query| query.matches(&self.rows[source(index)]))
                })
                .into_iter()
                .map(Into::into)
                .collect();
            if !keys.is_empty() {
                let retains_read_review =
                    super::conversation_activity_status(row.activity, row.unread)
                        == crate::ConversationActivityStatus::Read;
                for host in &self.rows[source(index)].source_groups {
                    let retained_read_group = retains_read_review
                        && *host
                            == ConversationGroupKey::Status {
                                status: ConversationStatusGroup::Review,
                            };
                    if retained_read_group && belongs_to_axis(host) && !keys.contains(host) {
                        keys.push(host.clone());
                    }
                }
            }
            for key in keys {
                members.entry(key).or_default().push(index);
            }
        }
        let mut groups: BTreeMap<_, _> = pages
            .into_iter()
            .filter(|page| {
                query.is_none()
                    && belongs_to_axis(&page.key)
                    && (device_in_scope
                        || page.key == ConversationGroupKey::Pinned && page.total != 0)
            })
            .map(|mut group| {
                let signals_loaded_only = (!archived && group.signals.is_none()).then_some(0);
                if signals_loaded_only.is_some() {
                    group.signals = Some(ConversationGroupSignals::default());
                }
                (
                    group.key.clone(),
                    LoadedConversationGroup {
                        group,
                        indices: vec![],
                        signals_loaded_only,
                    },
                )
            })
            .collect();
        for (key, mut indices) in members {
            indices.sort_unstable_by(|left, right| {
                rows[*left]
                    .compare(&rows[*right], (!archived && !searching).then_some(&key))
                    .then(left.cmp(right))
            });
            let mut latest = None;
            let mut signals = ConversationGroupSignals::default();
            for index in &indices {
                latest = latest.max(rows[*index].sort_timestamp());
                rows[*index].add_signals(&mut signals);
            }
            if groups
                .get(&key)
                .is_some_and(|page| page.group.total < indices.len() as u32)
            {
                groups.remove(&key);
            }
            let group = groups
                .entry(key.clone())
                .or_insert_with(|| LoadedConversationGroup {
                    group: ConversationGroup {
                        key: key.clone(),
                        name: None,
                        total: indices.len() as u32,
                        loaded: 0,
                        latest_activity_unix_ms: None,
                        collapsed: false,
                        signals: (!archived).then_some(signals),
                    },
                    indices: vec![],
                    signals_loaded_only: (!archived).then_some(indices.len() as u32),
                });
            group.group.loaded = indices.len() as u32;
            if group.signals_loaded_only.is_some() {
                group.group.signals = Some(signals);
                group.signals_loaded_only = Some(group.group.loaded);
            }
            group.group.latest_activity_unix_ms = group.group.latest_activity_unix_ms.max(latest);
            group.indices = indices
                .into_iter()
                .map(|index| source(index) as u32)
                .collect();
        }
        let mut groups: Vec<_> = groups.into_values().collect();
        for group in &mut groups {
            group.group.collapsed = !searching
                && group.group.key != ATTENTION
                && preferences.collapsed.contains(&group.group.key);
        }
        groups.sort_by(|left, right| {
            compare_list_groups(
                &preferences,
                archived,
                &left.group.key,
                left.group.latest_activity_unix_ms,
                &right.group.key,
                right.group.latest_activity_unix_ms,
            )
        });
        groups
    }
}
