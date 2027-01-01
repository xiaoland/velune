use super::*;
use crate::config::ConversationBrowserPreferences;
use velune_application_api::{ListRow, ProjectLocation, compare_list_groups};

pub(super) struct BrowseSelection<'a> {
    pub(super) preferences: &'a ConversationBrowserPreferences,
    pub(super) searching: bool,
    pub(super) include_provisional: bool,
    pub(super) known_first: bool,
}

pub(super) struct BrowseGroups {
    pub(super) conversations: Vec<ListedConversation>,
    pub(super) descriptors: Vec<ConversationGroup>,
    pub(super) failed: HashMap<String, bool>,
}

impl CoreRuntime {
    /// The user's projects with the activity and worktrees their listed sessions add.
    pub(super) fn browse_projects(&self, all: &[BrowseRow<'_>]) -> Vec<ConversationProject> {
        let archived_view = self.browser_window.is_archived();
        let mut seen = HashMap::<&str, (Option<i64>, BTreeSet<&str>)>::new();
        for item in all.iter().filter(|item| {
            item.conversation.parent_conversation_id.is_none() && item.archived == archived_view
        }) {
            let Some(id) = item.project.as_deref() else {
                continue;
            };
            let (latest, cwds) = seen.entry(id).or_default();
            *latest = (*latest).max(item.conversation.updated_at_unix_ms);
            if let Some(cwd) = item.conversation.cwd.as_deref() {
                cwds.insert(cwd);
            }
        }
        let mut projects: Vec<ConversationProject> = self
            .project_library()
            .projects
            .iter()
            .map(|project| {
                let mut directories = Vec::new();
                let mut native_runtime_id = None;
                for location in &project.locations {
                    match location {
                        ProjectLocation::Directory { path, .. } => directories.push(path.clone()),
                        ProjectLocation::Native { space } => {
                            native_runtime_id.get_or_insert_with(|| space.runtime_id.clone());
                        }
                    }
                }
                let (latest, cwds) = seen.remove(project.id.as_str()).unwrap_or_default();
                let mut directories = directories.into_iter();
                let primary_folder = directories.next();
                let folders: Vec<String> = directories.collect();
                let worktrees = cwds
                    .into_iter()
                    .filter(|cwd| {
                        primary_folder.as_deref() != Some(*cwd)
                            && !folders.iter().any(|folder| folder == cwd)
                    })
                    .map(str::to_owned)
                    .collect();
                ConversationProject {
                    path: project.id.clone(),
                    primary_folder,
                    native_runtime_id,
                    name: Some(project.name.clone()),
                    folders,
                    worktrees,
                    latest_activity_unix_ms: latest.or(project.last_used_unix_ms),
                }
            })
            .collect();
        projects.sort_by(|l, r| {
            r.latest_activity_unix_ms
                .cmp(&l.latest_activity_unix_ms)
                .then_with(|| l.path.cmp(&r.path))
        });
        projects
    }

    pub(super) fn browse_groups(
        &self,
        all: &[BrowseRow<'_>],
        selection: BrowseSelection<'_>,
        matches_search: impl Fn(&BrowseRow<'_>) -> bool,
    ) -> BrowseGroups {
        let BrowseSelection {
            preferences,
            searching,
            include_provisional,
            known_first,
        } = selection;
        let archived_view = self.browser_window.is_archived();
        let collapsed_keys: BTreeSet<_> = preferences.collapsed.iter().collect();
        let attention_key = ConversationGroupKey::Status {
            status: ConversationStatusGroup::Attention,
        };
        let mut failed = HashMap::new();
        let activity = if archived_view {
            Vec::new()
        } else {
            self.observed_activity_facts()
        };
        let activity_by_id: HashMap<&str, &crate::ConversationActivityFact> = activity
            .iter()
            .map(|fact| (fact.conversation_id.as_str(), fact))
            .collect();
        if !archived_view {
            failed = self.observed_failed_turns(
                all.iter()
                    .filter(|item| {
                        !item.archived
                            && (item.unread || self.failure_declared(item.conversation))
                            && (item.pinned
                                || velune_application_api::in_list_scope(
                                    preferences,
                                    item.project.as_deref(),
                                    item.initiator,
                                ) && preferences
                                    .runtime_id
                                    .as_ref()
                                    .is_none_or(|id| id == &item.conversation.runtime_id)
                                    && matches_search(item))
                    })
                    .map(|item| item.conversation),
            );
        }
        let facts: Vec<_> = all
            .iter()
            .map(|item| ListRow {
                id: &item.conversation.id,
                runtime_id: &item.conversation.runtime_id,
                title: &item.title,
                created_at_unix_ms: item.conversation.created_at_unix_ms,
                project: item.project.as_deref(),
                initiator: item.initiator,
                pinned: item.pinned,
                archived: item.archived,
                child: item.conversation.parent_conversation_id.is_some(),
                activity: activity_by_id.get(item.conversation.id.as_str()).copied(),
                failed: self.failure_unhandled(item.conversation),
                unread: item.unread,
                positions: item.positions,
            })
            .collect();
        let open = self.session.conversation_id().map(str::to_owned);
        let mut retained_groups = BTreeSet::new();
        {
            let mut retention = self.read_group_retention.borrow_mut();
            retention.prepare(open.clone(), preferences);
            if let Some(open) = open.as_deref()
                && let Some((index, row)) = facts.iter().enumerate().find(|(_, row)| row.id == open)
                && row.unread
            {
                retention.capture(
                    row.groups(preferences, archived_view, true, || {
                        matches_search(&all[index])
                    })
                    .into_iter()
                    .map(Into::into)
                    .filter(|key: &ConversationGroupKey| {
                        matches!(
                            key,
                            ConversationGroupKey::Status {
                                status: velune_application_api::ConversationStatusGroup::Review,
                            }
                        )
                    }),
                );
            }
            retained_groups.clone_from(retention.groups());
        }
        let mut members = BTreeMap::<ConversationGroupKey, (Vec<usize>, Option<i64>)>::new();
        for (index, row) in facts.iter().enumerate() {
            for key in row.groups(preferences, archived_view, true, || {
                matches_search(&all[index])
            }) {
                let key: ConversationGroupKey = key.into();
                let (indices, latest) = members.entry(key).or_default();
                indices.push(index);
                *latest = (*latest).max(row.sort_timestamp());
            }
        }
        if let Some(open) = open.as_deref()
            && let Some((index, row)) = facts.iter().enumerate().find(|(_, row)| row.id == open)
        {
            for key in retained_groups {
                let (indices, latest) = members.entry(key).or_default();
                if !indices.contains(&index) {
                    indices.push(index);
                }
                *latest = (*latest).max(row.sort_timestamp());
            }
        }
        let mut groups: Vec<(ConversationGroupKey, Vec<usize>, Option<i64>)> = members
            .into_iter()
            .map(|(key, (indices, latest))| (key, indices, latest))
            .collect();
        groups.sort_by(|(lk, _, ll), (rk, _, rl)| {
            compare_list_groups(preferences, archived_view, lk, *ll, rk, *rl)
        });
        let page = self.conversation_browser_limits.page as usize;
        let total = self.conversation_browser_limits.total as usize;
        let mut remaining = if !searching {
            self.browser_window
                .remaining_initial_capacity(groups.iter().map(|(key, ..)| key), total)
        } else {
            total
        };
        let mut conversations = Vec::new();
        let mut descriptors = Vec::new();
        for (key, mut indices, latest) in groups {
            let manual = (!archived_view && !searching).then_some(&key);
            let order = |left: &usize, right: &usize| facts[*left].compare(&facts[*right], manual);
            let collapsed = !searching && key != attention_key && collapsed_keys.contains(&key);
            let provisional = |index: usize| all[index].source.provisional;
            let window_order = |left: &usize, right: &usize| {
                (known_first && provisional(*left))
                    .cmp(&(known_first && provisional(*right)))
                    .then_with(|| order(left, right))
                    .then_with(|| left.cmp(right))
            };
            let loaded = if collapsed {
                0
            } else if searching {
                if matches!(&key, ConversationGroupKey::Status { .. }) {
                    indices.len().min(total)
                } else {
                    let loaded = indices.len().min(remaining);
                    remaining -= loaded;
                    loaded
                }
            } else {
                self.browser_window
                    .loaded_rows(&key, indices.len(), page, &mut remaining)
            };
            if loaded != 0 && loaded < indices.len() {
                // Select the loaded prefix without sorting the rest of the group.
                indices.select_nth_unstable_by(loaded, window_order);
            }
            let mut visible: Vec<_> = indices[..loaded]
                .iter()
                .filter(|index| include_provisional || known_first && !provisional(**index))
                .collect();
            visible.sort_by(|left, right| order(left, right).then_with(|| left.cmp(right)));
            let loaded = visible.len();
            for index in visible {
                let source = &all[*index];
                let mut item = self.render_browse_row_with_running(
                    source,
                    activity_by_id
                        .get(source.conversation.id.as_str())
                        .is_some_and(|fact| fact.running),
                );
                item.group = Some(key.clone());
                conversations.push(item);
            }
            let mut signals = ConversationGroupSignals::default();
            for index in &indices {
                facts[*index].add_signals(&mut signals);
            }
            descriptors.push(ConversationGroup {
                name: match &key {
                    ConversationGroupKey::Project { path: Some(path) } => {
                        self.library_project_name(path).map(str::to_owned)
                    }
                    _ => None,
                },
                key,
                total: indices.len() as u32,
                loaded: loaded as u32,
                latest_activity_unix_ms: latest,
                collapsed,
                signals: (!archived_view).then_some(signals),
            });
        }

        BrowseGroups {
            conversations,
            descriptors,
            failed,
        }
    }
}
