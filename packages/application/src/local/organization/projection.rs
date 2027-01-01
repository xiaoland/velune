use super::projection_cache::ProjectedRow;
use super::*;
use crate::config::ConversationStatusGroup;

mod window;
use window::{BrowseGroups, BrowseSelection};

pub(crate) struct ObservedProjects {
    pub(crate) assignments: BTreeMap<String, String>,
    pub(crate) labels: BTreeMap<String, String>,
    pub(crate) failure: Option<crate::HistoryFailure>,
}

/// A listed source with its cached row.
struct BrowseRow<'a> {
    source: &'a ListedSource,
    conversation: &'a ConversationSummary,
    row: &'a ProjectedRow,
    unread: bool,
}

impl std::ops::Deref for BrowseRow<'_> {
    type Target = ProjectedRow;
    fn deref(&self) -> &ProjectedRow {
        self.row
    }
}

const PROJECTION_BATCH: usize = 2048;

pub(crate) struct SearchProjection {
    sources: ListedEntries,
    next: usize,
}

impl CoreRuntime {
    pub(in crate::local) fn current_analytics_project(&self) -> String {
        let Some(view) = self.session.projected() else {
            return String::new();
        };
        let mut summary = view.conversation.clone();
        if let Some(id) = self.session.conversation_id() {
            summary.id = id.to_owned();
        }
        self.listed_project(&summary)
            .map_or_else(String::new, |key| analytics_project_id(&key))
    }

    pub(crate) fn analytics_project_index(
        &self,
        wanted: &std::collections::BTreeSet<&str>,
    ) -> ObservedProjects {
        use super::super::turn_analytics::sanitize_conversation_id;
        let mut candidates = BTreeMap::<String, Option<String>>::new();
        let mut labels = BTreeMap::new();
        if wanted.is_empty() {
            return ObservedProjects {
                assignments: BTreeMap::new(),
                labels,
                failure: None,
            };
        }
        let (sources, evidence) = self.query_history(None, None, false, Some(wanted));
        for source in sources.into_iter().filter(|source| !source.provisional) {
            let summary = &source.summary;
            let conversation = sanitize_conversation_id(&summary.id);
            let project = self.listed_project(summary).map(|key| {
                let id = analytics_project_id(&key);
                if let Some(name) = self
                    .library_project_name(&key)
                    .filter(|name| !name.contains(['/', '\\']))
                {
                    labels.insert(id.clone(), name.to_owned());
                }
                id
            });
            if wanted.contains(conversation.as_str()) {
                candidates
                    .entry(conversation)
                    .and_modify(|previous| {
                        if *previous != project {
                            *previous = None;
                        }
                    })
                    .or_insert(project);
            }
        }
        let failure = wanted
            .iter()
            .copied()
            .filter(|id| !id.is_empty() && !candidates.contains_key(*id))
            .find_map(|id| {
                let link = self
                    .conversation_links
                    .iter()
                    .find(|link| sanitize_conversation_id(&link.id) == id);
                let owner = id.split_once(':').map(|(owner, _)| owner);
                let affects = |runtime: &str, candidate: Option<&str>| {
                    if let Some(link) = link {
                        link.segments
                            .iter()
                            .filter(|segment| !segment.deleted)
                            .any(|segment| {
                                segment.runtime_instance_id == runtime
                                    && candidate.is_none_or(|candidate| {
                                        candidate == segment.native_conversation_id
                                    })
                            })
                    } else {
                        owner == Some(runtime)
                            && candidate
                                .is_none_or(|candidate| sanitize_conversation_id(candidate) == id)
                    }
                };
                evidence
                    .failures
                    .iter()
                    .find(|issue| affects(&issue.runtime_id, issue.conversation_id.as_deref()))
                    .cloned()
                    .or_else(|| {
                        evidence
                            .pending
                            .iter()
                            .find(|gap| {
                                gap.conversation_ids.as_ref().map_or_else(
                                    || affects(&gap.runtime_id, None),
                                    |ids| {
                                        ids.iter().any(|candidate| {
                                            affects(&gap.runtime_id, Some(candidate))
                                        })
                                    },
                                )
                            })
                            .map(|gap| {
                                let failure = crate::Failure::new(
                                    crate::FailureClass::Unavailable,
                                    "会话历史尚未读完",
                                )
                                .with_code("history_pending");
                                RuntimeError::from(failure).history_failure(
                                    gap.runtime_id.clone(),
                                    gap.stage,
                                    None,
                                )
                            })
                    })
            });
        ObservedProjects {
            assignments: candidates
                .into_iter()
                .filter_map(|(key, project)| Some((key, project?)))
                .collect(),
            labels,
            failure,
        }
    }

    /// The project the session belongs to, resolved from the project library and
    /// the session's observed location. A session no project claims has none.
    fn listed_project(&self, summary: &ConversationSummary) -> Option<String> {
        self.session_project(summary).0.project_id
    }

    pub(in crate::local) fn library_project_name(&self, id: &str) -> Option<&str> {
        self.project_library()
            .projects
            .iter()
            .find(|project| project.id == id)
            .map(|project| project.name.as_str())
    }

    pub(in crate::local) fn listed(&self, source: &ListedSource) -> ListedConversation {
        let row = self.browse_row(source);
        let item = BrowseRow {
            source,
            conversation: &source.summary,
            unread: self.browse_unread(&source.summary, &row),
            row: &row,
        };
        self.render_browse_row(&item)
    }

    fn browse_row(&self, source: &ListedSource) -> ProjectedRow {
        #[cfg(test)]
        crate::local::PROJECTED_ROWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let summary = &source.summary;
        let marks = self.marks(&summary.id);
        let archived =
            source.archived_natively || marks.is_some_and(|m| m.archived_at_unix_ms.is_some());
        let seen = marks
            .and_then(|m| m.seen_activity_unix_ms)
            .map_or(self.organization.read_baseline_unix_ms, |seen| {
                seen.max(self.organization.read_baseline_unix_ms)
            });
        let (membership, facts) = self.session_project(summary);
        let positions = self.projects.positions(
            &summary.runtime_id,
            &summary.id,
            membership.project_id.as_deref(),
        );
        ProjectedRow::new(
            source,
            self.generated_title(summary)
                .unwrap_or_else(|| summary.title.display_text()),
            self.conversation_initiator(summary),
            membership.project_id,
            (
                facts
                    .as_ref()
                    .and_then(|facts| facts.worktree_label.clone()),
                facts.and_then(|facts| facts.branch),
            ),
            positions,
            [
                !archived
                    && (marks.is_some_and(|m| m.pinned_at_unix_ms.is_some())
                        || self.native_pinned(summary)),
                !archived
                    && summary.read_state().map_or_else(
                        || {
                            marks.is_some_and(|m| m.marked_unread)
                                || summary
                                    .native_activity
                                    .as_ref()
                                    .map_or(summary.updated_at_unix_ms, |activity| {
                                        activity.content_at_unix_ms
                                    })
                                    .is_some_and(|at| at > seen)
                        },
                        |receipt| receipt.unread,
                    ),
                archived,
                membership.reason == velune_application_api::ProjectMembershipReason::Manual,
            ],
        )
    }

    fn browse_unread(&self, summary: &ConversationSummary, row: &ProjectedRow) -> bool {
        let Some(failure) = summary
            .native_activity
            .as_ref()
            .and_then(|activity| activity.failure.as_ref())
        else {
            return row.unread;
        };
        if row.archived || summary.native_read_state.is_some() {
            return row.unread;
        }
        let seen = self
            .marks(&summary.id)
            .and_then(|marks| marks.seen_activity_unix_ms)
            .unwrap_or_default()
            .max(self.organization.read_baseline_unix_ms);
        row.unread
            || (failure.occurred_at_unix_ms.is_some_and(|at| at > seen)
                && self.listed_failure_is_current(summary) == Some(true))
    }

    fn render_browse_row(&self, row: &BrowseRow<'_>) -> ListedConversation {
        let running = self
            .observed_activity_facts()
            .iter()
            .any(|activity| activity.running && activity.conversation_id == row.conversation.id);
        self.render_browse_row_with_running(row, running)
    }

    fn render_browse_row_with_running(
        &self,
        row: &BrowseRow<'_>,
        running: bool,
    ) -> ListedConversation {
        let summary = &row.source.summary;
        let mut conversation = summary.projected();
        if !row.source.archived_natively {
            self.set_listed_management_capabilities(&mut conversation, summary.unlisted_alias);
        }
        conversation.initiator = row.initiator;
        self.apply_generated_title(&mut conversation);
        let agent_uri = self.agents_uri(summary);
        ListedConversation {
            conversation,
            native_id: self.native_segment(summary).1,
            agent_uri_unavailable: agent_uri.as_ref().err().copied(),
            agents_uri: agent_uri.ok(),
            positions: row.positions,
            pinned: row.pinned,
            unread: row.unread,
            status: if running {
                velune_application_api::ConversationActivityStatus::Active
            } else if row.unread {
                velune_application_api::ConversationActivityStatus::Unread
            } else {
                velune_application_api::ConversationActivityStatus::Read
            },
            archived: row.archived,
            moved: row.moved,
            failed: !row.archived && self.failure_unhandled(summary),
            worktree_label: row.worktree_label.as_deref().map(str::to_owned),
            worktree_branch: row.worktree_branch.as_deref().map(str::to_owned),
            project: row.project.clone(),
            group: None,
        }
    }

    pub(in crate::local) fn browse_read(
        &self,
        mut sources: Vec<ListedSource>,
        search: Option<&str>,
        extend_index: bool,
    ) -> Page {
        let mut rounds = 0;
        loop {
            let page = self.browse_window(sources, search, true, extend_index || rounds > 0);
            let mut wanted = self.provisional_rows(&page);
            if wanted.is_empty() {
                return page;
            }
            if rounds > 0 {
                for (runtime, ids) in &mut wanted {
                    self.skip_failed_summaries(
                        runtime,
                        velune_application_api::HistoryReadStage::Summary,
                        ids,
                    );
                }
                wanted.retain(|_, ids| !ids.is_empty());
                if wanted.is_empty() {
                    return self.browse_window(self.cached_sources(), search, false, true);
                }
            }
            rounds += 1;
            let mut failed = false;
            for (runtime_id, ids) in &wanted {
                let started = std::time::Instant::now();
                let runtime = self
                    .resolve_runtime_address(runtime_id)
                    .configured_instance();
                let read = runtime.and_then(|runtime| self.read_indexed(runtime, ids));
                tracing::info!(target: "velune_application", event = "list_window_read",
                    runtime_id = %runtime_id, conversations = ids.len(), round = rounds,
                    elapsed_ms = started.elapsed().as_millis() as u64);
                if let Err(error) = read {
                    failed = true;
                    tracing::warn!(target:"velune_application",event="runtime_history_read_failed",phase="list_window",runtime_id=%runtime_id,detail=%error);
                }
            }
            if failed || rounds > 4 {
                return self.browse_window(self.cached_sources(), search, false, true);
            }
            sources = self.cached_sources();
        }
    }

    pub(in crate::local) fn provisional_rows(&self, page: &Page) -> BTreeMap<String, Vec<String>> {
        self.provisional_rows_in_group(page, None)
    }

    pub(in crate::local) fn provisional_rows_in_group(
        &self,
        page: &Page,
        group: Option<&ConversationGroupKey>,
    ) -> BTreeMap<String, Vec<String>> {
        let listed = self.listed_sources();
        let mut wanted = BTreeMap::<String, Vec<String>>::new();
        for item in page.conversations.iter().filter(|item| {
            group.is_none_or(|group| item.group.as_ref() == Some(group))
                && listed
                    .get(&item.conversation.id)
                    .is_some_and(|source| source.provisional)
        }) {
            wanted
                .entry(item.conversation.runtime_id.clone())
                .or_default()
                .push(item.conversation.id.clone());
        }
        wanted
    }

    pub(in crate::local) fn browse_window(
        &self,
        sources: Vec<ListedSource>,
        search: Option<&str>,
        include_provisional: bool,
        known_first: bool,
    ) -> Page {
        self.browse_entries(
            ListedEntries::new(sources),
            search,
            include_provisional,
            known_first,
        )
    }

    fn search_texts(
        &self,
        row: &ProjectedRow,
        summary: &ConversationSummary,
        project_names: &mut HashMap<String, Option<String>>,
    ) -> [Option<String>; 4] {
        let project = row.project.as_deref().and_then(|id| {
            if !project_names.contains_key(id) {
                let name = self.library_project_name(id).map(str::to_lowercase);
                project_names.insert(id.to_owned(), name);
            }
            project_names[id].clone()
        });
        [
            Some(row.title.to_lowercase()),
            row.project.as_ref().map(|path| path.to_lowercase()),
            project,
            summary.cwd.as_ref().map(|cwd| cwd.to_lowercase()),
        ]
    }

    pub(crate) fn prepare_search_projection(&self) -> Option<SearchProjection> {
        if self.shows_archived() || !self.conversation_links.is_empty() {
            return None;
        }
        let sources = self.installed_active_entries().without_provisional();
        (sources.iter().len() > PROJECTION_BATCH
            && !self.projection_cache.borrow().prepared_for(&sources))
        .then_some(SearchProjection { sources, next: 0 })
    }

    pub(crate) fn warm_search_projection(&self, work: &mut SearchProjection) -> bool {
        let mut cache = self.projection_cache.borrow_mut();
        cache.validate(self.projection_basis());
        let end = (work.next + PROJECTION_BATCH).min(work.sources.iter().len());
        let mut project_names = HashMap::new();
        for (position, source) in work.sources[work.next..end].iter().enumerate() {
            let row = cache.warm(work.next + position, source, || self.browse_row(source));
            row.haystack(|| self.search_texts(row, &source.summary, &mut project_names));
        }
        work.next = end;
        if end == work.sources.iter().len() {
            cache.remember_prepared(work.sources.clone());
            true
        } else {
            false
        }
    }

    pub(in crate::local) fn browse_entries(
        &self,
        sources: ListedEntries,
        search: Option<&str>,
        include_provisional: bool,
        known_first: bool,
    ) -> Page {
        let archived_view = self.browser_window.is_archived();
        let marked: Option<std::collections::HashSet<&str>> =
            archived_view.then(|| self.archived_conversation_ids().collect());
        let mut cache = self.projection_cache.borrow_mut();
        cache.validate(self.projection_basis());
        let slots: Vec<_> = sources
            .iter()
            .filter(|source| {
                source.archived_natively
                    || marked
                        .as_ref()
                        .is_none_or(|ids| ids.contains(source.summary.id.as_str()))
            })
            .map(|source| {
                let slot = cache.slot(source, || self.browse_row(source));
                (source, slot)
            })
            .collect();
        cache.finish_request();
        if !archived_view {
            cache.remember_prepared(sources.clone());
        }
        drop(cache);
        let cache = self.projection_cache.borrow();
        let all: Vec<_> = slots
            .into_iter()
            .map(|(source, slot)| BrowseRow {
                source,
                conversation: &source.summary,
                unread: self.browse_unread(&source.summary, cache.row(slot)),
                row: cache.row(slot),
            })
            .collect();

        let needle = search.map(velune_application_api::ConversationListQuery::new);
        let searched_id = search.map(str::trim);
        let preferences = self.conversation_browser_preferences.clone();
        let projects = if needle.is_some() {
            Vec::new()
        } else {
            self.browse_projects(&all)
        };
        let runtime_names: BTreeMap<&str, String> = self
            .runtime_instances
            .iter()
            .map(|r| (r.id.as_str(), r.name.to_lowercase()))
            .collect();
        let project_names = std::cell::RefCell::new(HashMap::new());
        let matches = |item: &BrowseRow<'_>| {
            let Some(needle) = &needle else { return true };
            if searched_id.is_some_and(|id| agent_uri::names_conversation(item.conversation, id)) {
                return true;
            }
            let haystack = item.haystack(|| {
                self.search_texts(item.row, item.conversation, &mut project_names.borrow_mut())
            });
            needle.matches_normalized(
                haystack.iter().flatten().map(String::as_str).chain(
                    runtime_names
                        .get(item.conversation.runtime_id.as_str())
                        .map(String::as_str),
                ),
            )
        };
        let in_scope = |item: &BrowseRow<'_>| {
            item.conversation.parent_conversation_id.is_none()
                && item.archived == archived_view
                && velune_application_api::in_list_scope(
                    &preferences,
                    item.project.as_deref(),
                    item.initiator,
                )
        };
        let runtime_ids = if needle.is_none() {
            let mut previous = None;
            all.iter()
                .filter(|item| in_scope(item))
                .map(|item| item.conversation.runtime_id.as_str())
                .filter(|id| previous.replace(*id) != Some(*id))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .map(str::to_owned)
                .collect()
        } else {
            Vec::new()
        };
        let BrowseGroups {
            mut conversations,
            descriptors,
            mut failed,
        } = self.browse_groups(
            &all,
            BrowseSelection {
                preferences: &preferences,
                searching: needle.is_some(),
                include_provisional,
                known_first,
            },
            matches,
        );
        let open: Vec<String> = std::iter::once(&self.session)
            .chain(&self.parked)
            .filter_map(|session| session.conversation_id().map(str::to_owned))
            .collect();
        if !open.is_empty() {
            for item in &all {
                if open.contains(&item.conversation.id)
                    && !conversations
                        .iter()
                        .any(|listed| listed.conversation.id == item.conversation.id)
                {
                    conversations.push(self.render_browse_row(item));
                }
            }
        }
        let sub_agents: Vec<&ConversationSummary> = if sources.has_children() {
            let parents: BTreeSet<&str> = conversations
                .iter()
                .map(|item| item.conversation.id.as_str())
                .collect();
            all.iter()
                .map(|item| item.conversation)
                .filter(|summary| {
                    summary
                        .parent_conversation_id
                        .as_deref()
                        .is_some_and(|parent| parents.contains(parent))
                })
                .collect()
        } else {
            Vec::new()
        };
        let remaining_failures = self.observed_failed_turns(
            conversations
                .iter()
                .filter(|item| !item.archived)
                .map(|item| &item.conversation)
                .chain(sub_agents.iter().copied())
                .filter(|summary| !failed.contains_key(&summary.id)),
        );
        failed.extend(remaining_failures);
        self.sub_agent_failures.borrow_mut().extend(
            sub_agents
                .iter()
                .filter_map(|summary| Some((summary.id.clone(), *failed.get(&summary.id)?))),
        );
        let working_directory_projects = if needle.is_none() {
            self.working_directory_projects()
        } else {
            HashMap::new()
        };
        let page = Page {
            working_directory_projects,
            conversations,
            groups: descriptors,
            preferences,
            runtime_ids,
            projects,
        };
        drop(all);
        drop(cache);
        self.note_superseded_reads(&self.last_listed.borrow().entries, &sources);
        *self.last_listed.borrow_mut() = ListedProjection {
            history_generation: self.list_index_generation(),
            entries: sources,
            sources: self
                .runtime_instances
                .iter()
                .filter(|runtime| self.runtime_execution_enabled(runtime))
                .filter_map(|runtime| self.runtime_source_key(runtime).ok())
                .collect(),
        };
        page
    }
}

fn analytics_project_id(key: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("project:{:x}", Sha256::digest(key.as_bytes()))
}
