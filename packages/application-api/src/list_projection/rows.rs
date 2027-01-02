use crate::{
    ConversationBrowserGrouping, ConversationBrowserPreferences, ConversationBrowserProject,
    ConversationGroupKey, ConversationGroupSignals, ConversationGroupSort, ConversationStatusGroup,
};
use std::cmp::Ordering;
use velune_conversation::ConversationInitiator;

pub(super) const ATTENTION: ConversationGroupKey = ConversationGroupKey::Status {
    status: ConversationStatusGroup::Attention,
};

/// Independent positions are needed when switching grouping without a round trip.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, uniffi::Record,
)]
#[serde(rename_all = "camelCase", default)]
pub struct ConversationPositions {
    pub pinned: Option<u32>,
    pub project: Option<u32>,
    pub runtime: Option<u32>,
}

impl ConversationPositions {
    pub fn position(&self, group: &ConversationGroupKey) -> Option<u32> {
        match group {
            ConversationGroupKey::Pinned => self.pinned,
            ConversationGroupKey::Project { .. } => self.project,
            ConversationGroupKey::Runtime { .. } => self.runtime,
            ConversationGroupKey::Status { .. } | ConversationGroupKey::All => None,
        }
    }
}

#[uniffi::export]
pub fn conversation_group_allows_reorder(group: ConversationGroupKey) -> bool {
    matches!(
        group,
        ConversationGroupKey::Pinned
            | ConversationGroupKey::Project { .. }
            | ConversationGroupKey::Runtime { .. }
    )
}

/// List facts shared by directory pagination and the client-side loaded window.
#[derive(Debug, Clone, uniffi::Record)]
pub struct LoadedConversationFacts {
    pub id: String,
    pub runtime_id: String,
    pub title: String,
    pub created_at_unix_ms: Option<i64>,
    pub project: Option<String>,
    pub initiator: Option<ConversationInitiator>,
    pub pinned: bool,
    pub archived: bool,
    pub child: bool,
    /// The core-owned activity fact for this row. `None` means no observed activity.
    #[uniffi(default = None)]
    pub activity: Option<crate::ConversationActivityFact>,
    pub failed: bool,
    pub unread: bool,
    /// Project names, working directory and agent name from the row's source.
    #[uniffi(default = [])]
    pub search_context: Vec<String>,
    #[uniffi(default = None)]
    pub positions: Option<ConversationPositions>,
    /// The groups assigned by the host listing for this same row revision.
    /// Local projection may retain them when the row still belongs to the axis;
    /// this carries open-read retention across incremental client projections.
    #[uniffi(default = [])]
    pub source_groups: Vec<ConversationGroupKey>,
}

pub struct ConversationListQuery(String);

impl ConversationListQuery {
    pub fn new(text: &str) -> Self {
        Self(text.trim().to_lowercase())
    }

    pub fn matches_normalized(&self, texts: impl IntoIterator<Item = impl AsRef<str>>) -> bool {
        self.0.is_empty()
            || texts
                .into_iter()
                .any(|text| text.as_ref().contains(&self.0))
    }

    pub(super) fn matches(&self, row: &LoadedConversationFacts) -> bool {
        self.matches_normalized(
            std::iter::once(row.title.as_str())
                .chain(row.project.as_deref())
                .chain(row.search_context.iter().map(String::as_str))
                .map(str::to_lowercase),
        )
    }
}

pub struct ListRow<'a> {
    pub id: &'a str,
    pub runtime_id: &'a str,
    pub title: &'a str,
    pub created_at_unix_ms: Option<i64>,
    pub project: Option<&'a str>,
    pub initiator: Option<ConversationInitiator>,
    pub pinned: bool,
    pub archived: bool,
    pub child: bool,
    pub activity: Option<&'a crate::ConversationActivityFact>,
    pub failed: bool,
    pub unread: bool,
    pub positions: Option<ConversationPositions>,
}

impl<'a> From<&'a LoadedConversationFacts> for ListRow<'a> {
    fn from(row: &'a LoadedConversationFacts) -> Self {
        Self {
            id: &row.id,
            runtime_id: &row.runtime_id,
            title: &row.title,
            created_at_unix_ms: row.created_at_unix_ms,
            project: row.project.as_deref(),
            initiator: row.initiator,
            pinned: row.pinned,
            archived: row.archived,
            child: row.child,
            activity: row.activity.as_ref(),
            failed: row.failed,
            unread: row.unread,
            positions: row.positions,
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub enum ListGroup<'a> {
    Pinned,
    Status(ConversationStatusGroup),
    All,
    Runtime(&'a str),
    Project(Option<&'a str>),
}

impl From<ListGroup<'_>> for ConversationGroupKey {
    fn from(group: ListGroup<'_>) -> Self {
        match group {
            ListGroup::Pinned => Self::Pinned,
            ListGroup::Status(status) => Self::Status { status },
            ListGroup::All => Self::All,
            ListGroup::Runtime(id) => Self::Runtime {
                runtime_id: id.to_owned(),
            },
            ListGroup::Project(path) => Self::Project {
                path: path.map(str::to_owned),
            },
        }
    }
}

pub fn in_list_scope(
    preferences: &ConversationBrowserPreferences,
    project: Option<&str>,
    initiator: Option<ConversationInitiator>,
) -> bool {
    let project_matches = match &preferences.project {
        ConversationBrowserProject::All => true,
        ConversationBrowserProject::Unspecified => project.is_none(),
        ConversationBrowserProject::Path { path } => project == Some(path.as_str()),
    };
    project_matches && matches_initiator(preferences, initiator)
}

fn matches_initiator(
    preferences: &ConversationBrowserPreferences,
    initiator: Option<ConversationInitiator>,
) -> bool {
    preferences.initiator.unwrap_or_default().includes(
        velune_conversation::ConversationOrigin::from_initiator(initiator),
    )
}

impl<'a> ListRow<'a> {
    /// The only automatic row order. `None` sorts last.
    pub fn sort_timestamp(&self) -> Option<i64> {
        self.created_at_unix_ms
    }

    /// Every status group the row qualifies for. Attention is orthogonal to the
    /// activity state, pinned rows stay out of all of them, and `attention_first`
    /// keeps the overlay exclusive outside status grouping.
    pub fn groups(
        &self,
        preferences: &ConversationBrowserPreferences,
        archived: bool,
        device_in_scope: bool,
        matches_search: impl FnOnce() -> bool,
    ) -> Vec<ListGroup<'a>> {
        if self.child || self.archived != archived {
            return Vec::new();
        }
        // The agent and initiator filters apply to every row. Pinned rows ignore only
        // the project and device scope.
        if preferences
            .runtime_id
            .as_deref()
            .is_some_and(|id| id != self.runtime_id)
            || !matches_initiator(preferences, self.initiator)
        {
            return Vec::new();
        }
        if self.pinned && !archived {
            return matches_search()
                .then_some(ListGroup::Pinned)
                .into_iter()
                .collect();
        }
        if !device_in_scope
            || !in_list_scope(preferences, self.project, self.initiator)
            || !matches_search()
        {
            return Vec::new();
        }
        let attention = !archived
            && (self
                .activity
                .is_some_and(|activity| activity.needs_attention)
                || self.failed);
        if preferences.grouping == ConversationBrowserGrouping::Status && !archived {
            let mut groups = Vec::with_capacity(3);
            if attention {
                groups.push(ListGroup::Status(ConversationStatusGroup::Attention));
            }
            let running = self.activity.is_some_and(|activity| activity.running);
            if running {
                groups.push(ListGroup::Status(ConversationStatusGroup::Running));
            }
            match super::conversation_activity_status(self.activity, self.unread) {
                crate::ConversationActivityStatus::Unread => {
                    groups.push(ListGroup::Status(ConversationStatusGroup::Review))
                }
                crate::ConversationActivityStatus::Read if !running => {
                    groups.push(ListGroup::Status(ConversationStatusGroup::Idle))
                }
                _ => {}
            }
            return groups;
        }
        if preferences.attention_first && attention {
            return vec![ListGroup::Status(ConversationStatusGroup::Attention)];
        }
        let group = match preferences.grouping {
            ConversationBrowserGrouping::Status | ConversationBrowserGrouping::None => {
                ListGroup::All
            }
            ConversationBrowserGrouping::Runtime => ListGroup::Runtime(self.runtime_id),
            ConversationBrowserGrouping::Project => ListGroup::Project(self.project),
        };
        vec![group]
    }

    pub fn compare(&self, other: &Self, manual_group: Option<&ConversationGroupKey>) -> Ordering {
        if let Some(group) = manual_group {
            let rank = |row: &Self| {
                row.positions
                    .and_then(|positions| positions.position(group))
                    .unwrap_or(u32::MAX)
            };
            let order = rank(self).cmp(&rank(other));
            if !order.is_eq() {
                return order;
            }
        }
        let time = match (self.sort_timestamp(), other.sort_timestamp()) {
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(a), Some(b)) => b.cmp(&a),
            (None, None) => Ordering::Equal,
        };
        time.then_with(|| self.id.cmp(other.id))
    }

    pub fn add_signals(&self, signals: &mut ConversationGroupSignals) {
        if self
            .activity
            .is_some_and(|activity| activity.needs_attention)
        {
            signals.waiting += 1;
        }
        if self.activity.is_some_and(|activity| activity.own_running) {
            signals.running += 1;
        } else if self
            .activity
            .is_some_and(|activity| activity.background_running)
        {
            signals.background_running += 1;
        }
        if self.failed {
            signals.failed += 1;
        }
        if super::conversation_activity_status(self.activity, self.unread)
            == crate::ConversationActivityStatus::Unread
        {
            signals.unread += 1;
        }
    }
}

pub fn compare_list_groups(
    preferences: &ConversationBrowserPreferences,
    archived: bool,
    left: &ConversationGroupKey,
    left_created: Option<i64>,
    right: &ConversationGroupKey,
    right_created: Option<i64>,
) -> Ordering {
    if !archived && preferences.grouping == ConversationBrowserGrouping::Status {
        let place = |key: &ConversationGroupKey| match key {
            ConversationGroupKey::Pinned => 0,
            ConversationGroupKey::Status { status } => 1 + *status as usize,
            _ => 0,
        };
        return place(left).cmp(&place(right)).then_with(|| left.cmp(right));
    }
    if preferences.group_sort == ConversationGroupSort::Manual {
        let place = |key: &ConversationGroupKey| match key {
            key if *key == ATTENTION => (0, 0),
            ConversationGroupKey::Pinned => (1, 0),
            key => preferences
                .group_order
                .iter()
                .position(|ordered| ordered == key)
                .map_or((3, 0), |at| (2, at)),
        };
        return place(left).cmp(&place(right)).then_with(|| left.cmp(right));
    }
    let rank = |key: &ConversationGroupKey| match key {
        key if *key == ATTENTION => 0,
        ConversationGroupKey::Pinned => 1,
        ConversationGroupKey::Project { path: None } => 3,
        _ => 2,
    };
    rank(left)
        .cmp(&rank(right))
        .then_with(|| right_created.cmp(&left_created))
        .then_with(|| left.cmp(right))
}
