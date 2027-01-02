use super::*;
use crate::config::ConversationSegmentReference;
use crate::{HistoryFailure, HistoryReadStage, SearchCoverage, SearchPending, SearchScope};

#[derive(Default)]
pub(in crate::local) struct SearchEvidence {
    pub(in crate::local) failures: Vec<HistoryFailure>,
    pub(in crate::local) pending: Vec<SearchPending>,
}

impl SearchEvidence {
    fn coverage(self, scope: SearchScope) -> SearchCoverage {
        if self.failures.is_empty() && self.pending.is_empty() {
            SearchCoverage::Complete { scope }
        } else {
            SearchCoverage::Partial {
                scope,
                failures: self.failures,
                pending: self.pending,
            }
        }
    }

    fn observe(
        &mut self,
        observations: &[HistoryFailure],
        runtime_id: &str,
        stage: HistoryReadStage,
        candidates: Option<BTreeSet<String>>,
    ) {
        let matching = observations
            .iter()
            .filter(|issue| issue.runtime_id == runtime_id && issue.stage == stage);
        let pending = match candidates {
            Some(mut ids) => {
                for issue in matching {
                    if issue
                        .conversation_id
                        .as_ref()
                        .is_some_and(|id| ids.remove(id))
                    {
                        self.failures.push(issue.clone());
                    }
                }
                (!ids.is_empty()).then(|| Some(ids.into_iter().collect()))
            }
            None => {
                let mut matching = matching.cloned().peekable();
                let pending = matching.peek().is_none().then_some(None);
                self.failures.extend(matching);
                pending
            }
        };
        if let Some(conversation_ids) = pending {
            self.pending.push(SearchPending {
                runtime_id: runtime_id.to_owned(),
                stage,
                conversation_ids,
            });
        }
    }
}

pub(in crate::local) fn archives_natively(runtime: &RuntimeInstance) -> bool {
    velune_agent_runtime::version::variant(runtime.type_id).can_archive_conversations
}

/// What a history query covers: the conversations it needs and the links it projects.
pub(in crate::local) struct HistoryScope<'a> {
    archived: Option<bool>,
    selected_runtime: Option<&'a str>,
    wanted_conversations: Option<&'a BTreeSet<&'a str>>,
    marked: BTreeSet<&'a str>,
    links: BTreeMap<&'a str, bool>,
    projected_links: Vec<(
        &'a str,
        &'a ConversationSegmentReference,
        &'a ConversationSegmentReference,
    )>,
}

impl HistoryScope<'_> {
    fn in_scope(&self, runtime: &str) -> bool {
        self.selected_runtime.is_none_or(|id| runtime == id)
    }

    fn in_archive(&self, id: &str) -> bool {
        self.archived
            .is_none_or(|archived| self.marked.contains(id) == archived)
    }

    fn wanted(&self, id: &str) -> bool {
        use crate::local::turn_analytics::sanitize_conversation_id;
        self.wanted_conversations
            .is_none_or(|ids| ids.contains(sanitize_conversation_id(id).as_str()))
    }

    fn includes(&self, runtime: &str, id: &str) -> bool {
        self.in_scope(runtime) && self.in_archive(id) && self.wanted(id)
    }

    fn needed(&self, runtime: &RuntimeInstance, id: &str) -> bool {
        self.links
            .get(id)
            .copied()
            .unwrap_or_else(|| self.includes(&runtime.id, id))
    }

    /// Whether the query reads this runtime's history at all.
    pub(in crate::local) fn reads_history(&self, runtime: &RuntimeInstance) -> bool {
        let prefix = format!("{}:", runtime.id);
        let explicit_active_candidates = self
            .marked
            .iter()
            .chain(self.links.keys())
            .copied()
            .any(|id| id.starts_with(&prefix) && self.needed(runtime, id));
        (self.in_scope(&runtime.id) && self.archived != Some(true)) || explicit_active_candidates
    }

    pub(in crate::local) fn reads_archive(&self, runtime: &RuntimeInstance) -> bool {
        self.archived != Some(false) && self.in_scope(&runtime.id) && archives_natively(runtime)
    }

    /// The indexed conversations of a runtime that still lack the summary of a stage.
    pub(in crate::local) fn unread_ids(
        &self,
        core: &CoreRuntime,
        runtime: &RuntimeInstance,
        stage: HistoryReadStage,
    ) -> Vec<String> {
        if stage == HistoryReadStage::LinkedSegment && self.links.is_empty() {
            return Vec::new();
        }
        core.cached_index_entries(runtime)
            .map(|entries| {
                entries
                    .iter()
                    .filter(|entry| {
                        !matches!(entry.state, browsing::EntryState::Read(_))
                            && self.needed(runtime, &entry.id)
                            && (stage == HistoryReadStage::LinkedSegment)
                                == self.links.contains_key(entry.id.as_str())
                    })
                    .map(|entry| entry.id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl CoreRuntime {
    pub(in crate::local) fn conversation_search_scope(&self) -> HistoryScope<'_> {
        self.history_scope(
            Some(self.shows_archived()),
            self.conversation_browser_preferences.runtime_id.as_deref(),
            None,
        )
    }

    fn history_scope<'a>(
        &'a self,
        archived: Option<bool>,
        selected_runtime: Option<&'a str>,
        wanted_conversations: Option<&'a BTreeSet<&'a str>>,
    ) -> HistoryScope<'a> {
        let mut scope = HistoryScope {
            archived,
            selected_runtime,
            wanted_conversations,
            marked: self.locally_archived_ids(),
            links: BTreeMap::new(),
            projected_links: Vec::new(),
        };
        for link in &self.conversation_links {
            let Some(origin) = link.segments.iter().find(|segment| !segment.deleted) else {
                continue;
            };
            let wanted = scope.includes(&origin.runtime_instance_id, &link.id);
            let tail = link
                .segments
                .iter()
                .rfind(|segment| !segment.deleted)
                .unwrap_or(origin);
            if wanted {
                scope.projected_links.push((link.id.as_str(), origin, tail));
            }
            for segment in link.segments.iter().filter(|segment| !segment.deleted) {
                scope.links.insert(
                    segment.native_conversation_id.as_str(),
                    wanted && (segment == origin || segment == tail),
                );
            }
        }
        scope
    }

    #[cfg(test)]
    pub(crate) fn search_conversations(
        &self,
        text: String,
    ) -> Result<ConversationSearch, RuntimeError> {
        let text = Some(text.trim())
            .filter(|text| !text.is_empty())
            .ok_or_else(|| RuntimeError::invalid("搜索文字不能为空"))?;
        let archived = self.shows_archived();
        let (sources, evidence) = self.read_history_scope(&self.conversation_search_scope(), true);
        Ok(self.search_page(ListedEntries::new(sources), evidence, text, archived))
    }

    fn search_page(
        &self,
        sources: ListedEntries,
        evidence: SearchEvidence,
        text: &str,
        archived: bool,
    ) -> ConversationSearch {
        let page = self.browse_entries(sources.without_provisional(), Some(text), false, true);
        let scope = if archived {
            SearchScope::Archived
        } else {
            SearchScope::Active
        };
        ConversationSearch {
            conversations: page.conversations,
            groups: page.groups,
            coverage: evidence.coverage(scope),
        }
    }

    /// Searches what the list already holds. The history worker has read the rest.
    pub(crate) fn search_installed(
        &self,
        text: &str,
        observations: &[HistoryFailure],
    ) -> Result<ConversationSearch, RuntimeError> {
        let text = Some(text.trim())
            .filter(|text| !text.is_empty())
            .ok_or_else(|| RuntimeError::invalid("搜索文字不能为空"))?;
        let archived = self.shows_archived();
        let scope = self.conversation_search_scope();
        let (sources, evidence) = self.assemble_history(&scope, None, observations);
        Ok(self.search_page(sources, evidence, text, archived))
    }

    pub(in crate::local) fn query_history(
        &self,
        archived: Option<bool>,
        selected_runtime: Option<&str>,
        reuse_scan: bool,
        wanted_conversations: Option<&BTreeSet<&str>>,
    ) -> (Vec<ListedSource>, SearchEvidence) {
        if !reuse_scan {
            self.refresh_project_origins();
        }
        let scope = self.history_scope(archived, selected_runtime, wanted_conversations);
        self.read_history_scope(&scope, reuse_scan)
    }

    fn read_history_scope(
        &self,
        scope: &HistoryScope<'_>,
        reuse_scan: bool,
    ) -> (Vec<ListedSource>, SearchEvidence) {
        for runtime in self.runtime_instances.iter().filter(|runtime| {
            self.runtime_execution_enabled(runtime) && scope.reads_history(runtime)
        }) {
            if !(reuse_scan && self.history_scanned(runtime)) {
                let _ = self.index_history(runtime);
            }
            for stage in [HistoryReadStage::Summary, HistoryReadStage::LinkedSegment] {
                let _ =
                    self.read_indexed_for(runtime, &scope.unread_ids(self, runtime, stage), stage);
            }
        }
        if scope.archived != Some(false) {
            if reuse_scan {
                if self.archive_refresh_required.replace(false) {
                    self.archived_listing.borrow_mut().clear();
                }
                self.archived_listing
                    .borrow_mut()
                    .retain(|_, archive| archive.source.is_current(self));
                let missing = self.natively_archived_where(|runtime| {
                    scope.in_scope(&runtime.id)
                        && !self.archived_listing.borrow().contains_key(&runtime.id)
                });
                self.archived_listing.borrow_mut().extend(missing);
            } else {
                let archives = self.natively_archived_where(|runtime| scope.in_scope(&runtime.id));
                let (sources, evidence) =
                    self.assemble_history(scope, Some(archives), &self.history_failures.borrow());
                return (sources.iter().cloned().collect(), evidence);
            }
        }
        let (sources, evidence) = self.installed_history(scope);
        (sources.iter().cloned().collect(), evidence)
    }

    /// Projects the installed index, summaries and archives of a scope, together
    /// with what is missing from them.
    pub(in crate::local) fn installed_history(
        &self,
        scope: &HistoryScope<'_>,
    ) -> (ListedEntries, SearchEvidence) {
        self.assemble_history(scope, None, &self.history_failures.borrow())
    }

    fn assemble_history(
        &self,
        scope: &HistoryScope<'_>,
        read_archives: Option<BTreeMap<String, browsing::HistoryArchive>>,
        observations: &[HistoryFailure],
    ) -> (ListedEntries, SearchEvidence) {
        let mut evidence = SearchEvidence::default();
        let mut archives = BTreeMap::new();
        if scope.archived != Some(false) {
            archives = read_archives.unwrap_or_else(|| {
                self.archived_listing
                    .borrow()
                    .iter()
                    .filter(|(id, archive)| scope.in_scope(id) && archive.source.is_current(self))
                    .map(|(id, listing)| (id.clone(), listing.clone()))
                    .collect()
            });
        }
        for runtime in self
            .runtime_instances
            .iter()
            .filter(|runtime| self.runtime_execution_enabled(runtime))
        {
            let history = scope.reads_history(runtime);
            let archive = scope.reads_archive(runtime);
            if !history && !archive {
                continue;
            }
            // Blocked reads do not start a worker. Report the shared outage
            // once, even when several harnesses use the same environment.
            if let Some(outage) = self.cage_history_outage(&runtime.id) {
                if !evidence.failures.contains(&outage) {
                    evidence.failures.push(outage.clone());
                }
                continue;
            }
            if history {
                if !self.history_scanned(runtime) {
                    evidence.observe(observations, &runtime.id, HistoryReadStage::Index, None);
                }
                let unread = scope.unread_ids(self, runtime, HistoryReadStage::Summary);
                evidence.observe(
                    observations,
                    &runtime.id,
                    HistoryReadStage::Summary,
                    Some(unread.into_iter().collect()),
                );
            }
            if archive && !archives.contains_key(&runtime.id) {
                evidence.observe(observations, &runtime.id, HistoryReadStage::Archive, None);
            }
        }
        if archives.is_empty() && scope.projected_links.is_empty() {
            return (self.installed_active_entries(), evidence);
        }
        let mut sources = self.cached_sources_with_archives(&archives);
        let mut unread = BTreeMap::new();
        let mut verified = |segment: &ConversationSegmentReference| {
            self.search_segment(scope, segment, &archives, &mut unread)
                .unwrap_or_else(|error| {
                    evidence.failures.push(error.history_failure(
                        segment.runtime_instance_id.clone(),
                        HistoryReadStage::LinkedSegment,
                        Some(segment.native_conversation_id.clone()),
                    ));
                    None
                })
        };
        for (id, origin, tail) in &scope.projected_links {
            let head = verified(origin);
            let end = if origin == tail {
                head.clone()
            } else {
                verified(tail)
            };
            if let Some(source) = sources.iter_mut().find(|source| source.summary.id == *id) {
                if let Some(head) = head {
                    let index = self
                        .conversation_link(id)
                        .and_then(|link| link.segments.iter().position(|segment| segment == *tail))
                        .unwrap_or_default();
                    source.summary = head.project_link(id, end.as_ref(), index, false);
                    source.provisional = false;
                } else {
                    source.provisional = true;
                }
            }
        }
        for (runtime, ids) in unread {
            evidence.observe(
                observations,
                &runtime,
                HistoryReadStage::LinkedSegment,
                Some(ids),
            );
        }
        (ListedEntries::new(sources), evidence)
    }

    /// A linked endpoint is pending only while its directory or an indexed
    /// summary can still arrive. A saved link alone cannot schedule a read.
    fn search_segment(
        &self,
        scope: &HistoryScope<'_>,
        segment: &ConversationSegmentReference,
        archives: &BTreeMap<String, browsing::HistoryArchive>,
        unread: &mut BTreeMap<String, BTreeSet<String>>,
    ) -> Result<Option<browsing::SharedSummary>, RuntimeError> {
        let runtime = self.segment_runtime(segment)?;
        let id = &segment.native_conversation_id;
        let archive = archives.get(&runtime.id);
        let summary = archive
            .and_then(|listing| listing.summaries.iter().find(|row| row.id == *id))
            .cloned()
            .or_else(|| self.listed_summary(runtime, id));
        if summary.is_some() {
            return Ok(summary);
        }
        // The source-level observation already reports a pending or failed
        // enumeration. Do not turn its missing rows into another pending job.
        if self.cage_history_blocked(&runtime.id)
            || !self.history_scanned(runtime)
            || (scope.reads_archive(runtime) && archive.is_none())
        {
            return Ok(None);
        }
        if self.cached_index_entries(runtime).is_some_and(|entries| {
            entries
                .iter()
                .any(|entry| entry.id == *id && matches!(entry.state, browsing::EntryState::Unread))
        }) {
            unread
                .entry(runtime.id.clone())
                .or_default()
                .insert(id.clone());
            return Ok(None);
        }
        Err(crate::Failure::new(
            crate::FailureClass::NotFound,
            format!("代理「{}」的会话目录中没有找到关联片段", runtime.name),
        )
        .with_code("history_linked_segment_unlisted")
        .into())
    }
}
