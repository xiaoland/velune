use super::*;

pub(in crate::local) struct IndexedSummaryUpdates(HashMap<String, IndexedSummaryUpdate>);

struct IndexedSummaryUpdate {
    expected: Option<String>,
    summary: Option<SharedSummary>,
    identity: Option<String>,
}

impl HistoryListing {
    fn append(&mut self, entry: IndexedConversation) {
        if let Some(positions) = &mut self.positions {
            positions.insert(entry.id.clone(), self.entries.len());
        }
        self.entries.push(entry);
    }
}

fn carry_indexed_summaries(
    entries: &mut [IndexedConversation],
    previous: Vec<IndexedConversation>,
    positions: Option<&HashMap<String, usize>>,
) {
    let retain = |entry: &mut IndexedConversation, prior: &IndexedConversation| {
        if entry.identity == prior.identity
            && matches!(entry.state, EntryState::Unread)
            && let EntryState::Read(summary) = &prior.state
        {
            entry.state = EntryState::Read(summary.clone());
        }
    };
    if previous.is_empty() {
        return;
    }
    if let Some(positions) = positions {
        for prior in &previous {
            if let Some(&at) = positions.get(&prior.id) {
                retain(&mut entries[at], prior);
            }
        }
    } else {
        let mut by_id: Option<HashMap<&str, &IndexedConversation>> = None;
        for (at, entry) in entries.iter_mut().enumerate() {
            if !matches!(entry.state, EntryState::Unread) {
                continue;
            }
            let prior = previous
                .get(at)
                .filter(|prior| prior.id == entry.id)
                .or_else(|| {
                    by_id
                        .get_or_insert_with(|| {
                            previous
                                .iter()
                                .map(|prior| (prior.id.as_str(), prior))
                                .collect()
                        })
                        .get(entry.id.as_str())
                        .copied()
                });
            if let Some(prior) = prior {
                retain(entry, prior);
            }
        }
    }
}

impl IndexedSummaries {
    pub(in crate::local) fn into_updates(mut self, ids: &[String]) -> IndexedSummaryUpdates {
        IndexedSummaryUpdates(
            ids.iter()
                .map(|id| {
                    let update = IndexedSummaryUpdate {
                        expected: self.expected.remove(id),
                        summary: self.summaries.remove(id),
                        identity: self.identities.remove(id),
                    };
                    (id.clone(), update)
                })
                .collect(),
        )
    }
}

pub(in crate::local) fn summary_diagnostics(
    runtime: &RuntimeInstance,
    stage: HistoryReadStage,
    ids: &[String],
    read: Result<&IndexedSummaries, &RuntimeError>,
) -> Vec<crate::HistoryFailure> {
    if let Some(error) = match read {
        Err(error) => Some(error),
        Ok(summaries) => summaries.page_error.as_ref(),
    }
    .filter(|error| cage_outage(&Failure::from(*error).code))
    {
        return vec![error.history_failure(runtime.id.clone(), stage, None)];
    }
    ids.iter()
        .filter_map(|id| {
            Some(match read {
                Err(error) => error.history_failure(runtime.id.clone(), stage, Some(id.clone())),
                Ok(summaries) if summaries.summaries.contains_key(id) => return None,
                Ok(summaries) if let Some(error) = &summaries.page_error => {
                    error.history_failure(runtime.id.clone(), stage, Some(id.clone()))
                }
                Ok(_) => {
                    let failure = Failure::invalid("历史来源未返回所请求的会话摘要")
                        .with_code("history_summary_missing");
                    RuntimeError::from(failure).history_failure(
                        runtime.id.clone(),
                        stage,
                        Some(id.clone()),
                    )
                }
            })
        })
        .collect()
}

impl CoreRuntime {
    pub(in crate::local) fn forget_indexed_conversation(&self, runtime_id: &str, id: &str) {
        if let Some(listing) = self.history_listings.borrow_mut().get_mut(runtime_id) {
            Arc::make_mut(&mut listing.pins).remove(id);
            listing.entries.retain(|entry| entry.id != id);
            listing.positions = None;
        }
        self.advance_history_index_generation();
    }

    pub(super) fn replace_history_index(
        &self,
        source: runtime_source::RuntimeSourceKey,
        entries: Vec<IndexedConversation>,
        claude_stamp: Option<Arc<super::super::list_refresh::ClaudeStamp>>,
        positions: Option<HashMap<String, usize>>,
    ) -> Result<(), RuntimeError> {
        self.replace_index(
            source,
            entries,
            claude_stamp,
            positions,
            HistoryIndexCoverage::Enumerated,
        )
    }

    pub(in crate::local) fn install_preview_index(
        &self,
        source: runtime_source::RuntimeSourceKey,
        entries: Vec<IndexedConversation>,
    ) -> Result<(), RuntimeError> {
        self.replace_index(
            source,
            entries,
            None,
            None,
            HistoryIndexCoverage::KnownEntries,
        )
    }

    fn replace_index(
        &self,
        source: runtime_source::RuntimeSourceKey,
        mut entries: Vec<IndexedConversation>,
        claude_stamp: Option<Arc<super::super::list_refresh::ClaudeStamp>>,
        positions: Option<HashMap<String, usize>>,
        coverage: HistoryIndexCoverage,
    ) -> Result<(), RuntimeError> {
        if !source.is_current(self) {
            return Err(RuntimeError::invalid("运行时历史来源已改变，请刷新后重试"));
        }
        let previous = self
            .history_listings
            .borrow_mut()
            .remove(source.runtime_id())
            .filter(|listing| listing.source == source)
            .map(|listing| listing.entries)
            .unwrap_or_default();
        {
            let mut failures = self.history_failures.borrow_mut();
            let source_summary_failure = |failure: &crate::HistoryFailure| {
                failure.runtime_id == source.runtime_id()
                    && failure.stage == HistoryReadStage::Summary
            };
            if failures.iter().any(source_summary_failure) {
                let fallback = positions.is_none().then(|| {
                    entries
                        .iter()
                        .map(|entry| entry.id.as_str())
                        .collect::<BTreeSet<_>>()
                });
                failures.retain(|failure| {
                    !source_summary_failure(failure)
                        || failure
                            .conversation_id
                            .as_deref()
                            .is_none_or(|id| match &positions {
                                Some(positions) => positions.contains_key(id),
                                None => fallback.as_ref().is_some_and(|ids| ids.contains(id)),
                            })
                });
            }
        }
        carry_indexed_summaries(&mut entries, previous, positions.as_ref());
        let location_source =
            crate::local::project_library::SessionLocationSource::from_history(&source);
        if location_source.is_some() {
            for entry in &entries {
                if let EntryState::Read(summary) = &entry.state {
                    self.observe_session_location(location_source.as_ref(), summary);
                }
            }
        }
        self.history_listings.borrow_mut().insert(
            source.runtime_id().to_owned(),
            HistoryListing {
                pins: Arc::new(
                    entries
                        .iter()
                        .filter(|entry| entry.hint.native_pin == Some(true))
                        .map(|entry| entry.id.clone())
                        .collect(),
                ),
                source,
                coverage,
                entries,
                positions,
                claude_stamp,
            },
        );
        self.advance_history_index_generation();
        Ok(())
    }

    pub(in crate::local) fn remember_indexed_summary(
        &self,
        source: runtime_source::RuntimeSourceKey,
        summary: SharedSummary,
    ) -> Result<(), RuntimeError> {
        if !source.is_current(self) {
            return Err(RuntimeError::invalid("运行时历史来源已改变，请刷新后重试"));
        }
        let location_source =
            crate::local::project_library::SessionLocationSource::from_history(&source);
        self.observe_session_location(location_source.as_ref(), &summary);
        let mut listings = self.history_listings.borrow_mut();
        let runtime_id = source.runtime_id().to_owned();
        let mut listing = listings
            .remove(&runtime_id)
            .filter(|listing| listing.source == source)
            .unwrap_or(HistoryListing {
                pins: Default::default(),
                source,
                coverage: HistoryIndexCoverage::KnownEntries,
                entries: Vec::new(),
                positions: None,
                claude_stamp: None,
            });
        listing.claude_stamp = None;
        let entry = IndexedConversation {
            id: summary.id.clone(),
            identity: String::new(),
            hint: ConversationHint::default(),
            state: EntryState::Read(summary),
        };
        if let Some(previous) = listing
            .entries
            .iter_mut()
            .find(|previous| previous.id == entry.id)
        {
            let mut entry = entry;
            entry.hint.native_pin = previous.hint.native_pin;
            *previous = entry;
        } else {
            listing.append(entry);
        }
        listings.insert(runtime_id, listing);
        self.advance_history_index_generation();
        Ok(())
    }

    pub(in crate::local) fn indexed(&self, runtime: &RuntimeInstance) -> Vec<IndexedConversation> {
        self.cached_index(runtime).unwrap_or_default()
    }

    pub(in crate::local) fn cached_index(
        &self,
        runtime: &RuntimeInstance,
    ) -> Option<Vec<IndexedConversation>> {
        self.cached_index_entries(runtime)
            .map(|entries| entries.to_vec())
    }

    pub(in crate::local) fn cached_index_entries(
        &self,
        runtime: &RuntimeInstance,
    ) -> Option<std::cell::Ref<'_, [IndexedConversation]>> {
        self.cached_history_listing(runtime)
            .map(|listing| std::cell::Ref::map(listing, |listing| listing.entries.as_slice()))
    }

    pub(in crate::local) fn cached_history_listing(
        &self,
        runtime: &RuntimeInstance,
    ) -> Option<std::cell::Ref<'_, HistoryListing>> {
        std::cell::Ref::filter_map(self.history_listings.borrow(), |listings| {
            listings
                .get(&runtime.id)
                .filter(|listing| listing.source.matches(self, runtime))
        })
        .ok()
    }

    pub(in crate::local) fn claude_index_stamp(
        &self,
        source: &runtime_source::RuntimeSourceKey,
    ) -> Option<Arc<super::super::list_refresh::ClaudeStamp>> {
        let listings = self.history_listings.borrow();
        let listing = listings.get(source.runtime_id())?;
        (listing.source == *source && listing.coverage == HistoryIndexCoverage::Enumerated)
            .then(|| listing.claude_stamp.clone())
            .flatten()
    }

    pub(in crate::local) fn history_scanned(&self, runtime: &RuntimeInstance) -> bool {
        self.history_listings
            .borrow()
            .get(&runtime.id)
            .is_some_and(|listing| {
                listing.source.matches(self, runtime)
                    && listing.coverage == HistoryIndexCoverage::Enumerated
            })
    }

    pub(in crate::local) fn scanned_history_ids(
        &self,
        runtime: &RuntimeInstance,
    ) -> Option<Vec<String>> {
        let listings = self.history_listings.borrow();
        let listing = listings.get(&runtime.id)?;
        (listing.source.matches(self, runtime)
            && listing.coverage == HistoryIndexCoverage::Enumerated)
            .then(|| {
                listing
                    .entries
                    .iter()
                    .map(|entry| entry.id.clone())
                    .collect()
            })
    }

    pub(in crate::local) fn invalidate_scanned_coverage(
        &self,
        source: &runtime_source::RuntimeSourceKey,
    ) {
        let mut listings = self.history_listings.borrow_mut();
        if let Some(listing) = listings.get_mut(source.runtime_id())
            && listing.source == *source
            && listing.coverage == HistoryIndexCoverage::Enumerated
        {
            listing.coverage = HistoryIndexCoverage::KnownEntries;
            self.advance_history_index_generation();
        }
    }

    pub(in crate::local) fn indexed_directory_coverage(&self) -> (bool, Vec<crate::HistoryGap>) {
        use crate::HistoryGap;

        let listings = self.history_listings.borrow();
        let failures = self.history_failures.borrow();
        let selected = self.conversation_browser_preferences.runtime_id.as_deref();
        let mut has_complete_source = false;
        let gaps = self
            .runtime_instances
            .iter()
            .filter(|runtime| {
                self.runtime_execution_enabled(runtime)
                    && selected.is_none_or(|id| id == runtime.id)
            })
            .filter_map(|runtime| {
                if let Some(listing) = listings.get(&runtime.id).filter(|listing| {
                    listing.source.matches(self, runtime)
                        && listing.coverage == HistoryIndexCoverage::Enumerated
                }) {
                    if listing
                        .entries
                        .iter()
                        .all(|row| matches!(row.state, EntryState::Read(_)))
                    {
                        has_complete_source = true;
                        return None;
                    }
                    return Some(
                        failures
                            .iter()
                            .find(|failure| {
                                failure.runtime_id == runtime.id
                                    && failure.stage == HistoryReadStage::Summary
                            })
                            .map_or_else(
                                || HistoryGap::SummariesPending {
                                    runtime_id: runtime.id.clone(),
                                },
                                |failure| HistoryGap::HistoryUnavailable {
                                    diagnostic: Box::new(failure.clone()),
                                },
                            ),
                    );
                }
                Some(
                    failures
                        .iter()
                        .find(|failure| {
                            failure.runtime_id == runtime.id
                                && failure.stage == HistoryReadStage::Index
                        })
                        .map_or_else(
                            || HistoryGap::ScanPending {
                                runtime_id: runtime.id.clone(),
                            },
                            |failure| HistoryGap::HistoryUnavailable {
                                diagnostic: Box::new(failure.clone()),
                            },
                        ),
                )
            })
            .collect();
        (has_complete_source, gaps)
    }

    pub(crate) fn list_scan_settled(&self) -> bool {
        let listings = self.history_listings.borrow();
        let failures = self.history_failures.borrow();
        self.runtime_instances
            .iter()
            .filter(|runtime| self.runtime_execution_enabled(runtime))
            .all(|runtime| {
                listings.get(&runtime.id).is_some_and(|listing| {
                    listing.source.matches(self, runtime)
                        && listing.coverage == HistoryIndexCoverage::Enumerated
                }) || failures.iter().any(|failure| {
                    failure.runtime_id == runtime.id && failure.stage == HistoryReadStage::Index
                })
            })
    }

    pub(in crate::local) fn indexed_pi_path(
        &self,
        runtime: &RuntimeInstance,
        id: &str,
    ) -> Option<PathBuf> {
        self.history_listings
            .borrow()
            .get(&runtime.id)
            .filter(|listing| listing.source.matches(self, runtime))?
            .entries
            .iter()
            .find(|entry| entry.id == id)?
            .hint
            .file_path
            .clone()
    }

    pub(in crate::local) fn read_indexed(
        &self,
        runtime: &RuntimeInstance,
        ids: &[String],
    ) -> Result<(), RuntimeError> {
        self.read_indexed_for(runtime, ids, HistoryReadStage::Summary)
    }

    pub(in crate::local) fn read_indexed_for(
        &self,
        runtime: &RuntimeInstance,
        ids: &[String],
        stage: HistoryReadStage,
    ) -> Result<(), RuntimeError> {
        if !reads_lazily(runtime) || ids.is_empty() || self.cage_history_blocked(&runtime.id) {
            return Ok(());
        }
        let read = (|| {
            let reader = if runtime.type_id == RuntimeKind::Pi {
                SummaryReader::Pi(Box::new(self.pi_history_config(runtime)?))
            } else {
                SummaryReader::Native(Box::new(self.history_config(runtime)?))
            };
            let source = self.runtime_source_key(runtime)?;
            let request = self.summary_request(
                runtime,
                &source,
                ids,
                self.conversation_browser_limits.page as usize,
            );
            Ok((source, request.read(&reader, runtime, ids)?))
        })();
        self.observe_summary_read(
            runtime,
            stage,
            ids,
            read.as_ref().map(|(_, summaries)| summaries),
        );
        let (source, mut summaries) = read?;
        let error = summaries.page_error.take();
        self.install_indexed_summaries(runtime, &source, ids, summaries);
        error.map_or(Ok(()), Err)
    }

    /// A missing summary never removes a directory entry. Do not retry a
    /// failing ID while filling this window, but let the next user read try it.
    pub(in crate::local) fn skip_failed_summaries(
        &self,
        runtime: &str,
        stage: HistoryReadStage,
        ids: &mut Vec<String>,
    ) {
        if self.cage_history_blocked(runtime) {
            ids.clear();
            return;
        }
        let failures = self.history_failures.borrow();
        if failures.is_empty() {
            return;
        }
        let failed: std::collections::HashSet<_> = failures
            .iter()
            .filter(|f| f.runtime_id == runtime && f.stage == stage)
            .filter_map(|f| f.conversation_id.as_deref())
            .collect();
        ids.retain(|id| !failed.contains(id.as_str()));
    }

    pub(in crate::local) fn observe_summary_read(
        &self,
        runtime: &RuntimeInstance,
        stage: HistoryReadStage,
        ids: &[String],
        read: Result<&IndexedSummaries, &RuntimeError>,
    ) {
        self.install_summary_observations(
            runtime,
            stage,
            ids,
            summary_diagnostics(runtime, stage, ids, read),
        );
    }

    pub(in crate::local) fn install_summary_observations(
        &self,
        runtime: &RuntimeInstance,
        stage: HistoryReadStage,
        ids: &[String],
        diagnostics: Vec<crate::HistoryFailure>,
    ) {
        if let Some(observation) = diagnostics
            .iter()
            .find(|observation| cage_outage(&observation.failure.code))
        {
            self.install_cage_outage(observation.clone());
            return;
        }
        let mut failures = self.history_failures.borrow_mut();
        let same_stage = |failure: &crate::HistoryFailure| {
            failure.runtime_id == runtime.id
                && failure.stage == stage
                && failure.conversation_id.is_some()
        };
        if failures.iter().any(same_stage) {
            let ids: std::collections::HashSet<_> = ids.iter().map(String::as_str).collect();
            failures.retain(|failure| {
                !same_stage(failure)
                    || !failure
                        .conversation_id
                        .as_deref()
                        .is_some_and(|id| ids.contains(id))
            });
        }
        failures.extend(diagnostics);
    }

    pub(in crate::local) fn observe_history_read(
        &self,
        runtime: &RuntimeInstance,
        stage: HistoryReadStage,
        error: Option<&RuntimeError>,
    ) {
        let observation = error.map(|error| error.history_failure(runtime.id.clone(), stage, None));
        if let Some(observation) = observation
            .as_ref()
            .filter(|failure| cage_outage(&failure.failure.code))
        {
            self.install_cage_outage(observation.clone());
            return;
        }
        let mut failures = self.history_failures.borrow_mut();
        failures.retain(|failure| {
            failure.runtime_id != runtime.id
                || failure.stage != stage
                || (observation.is_some() && cage_outage(&failure.failure.code))
        });
        if let Some(observation) = observation {
            tracing::warn!(target: "velune_application", event = "runtime_history_read_failed",
                runtime_id = %runtime.id, phase = %observation.failure.phase, code = %observation.failure.code,
                error.type = observation.failure.class().as_str());
            failures.push(observation);
        }
    }

    pub(in crate::local) fn summary_reader(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<Option<(runtime_source::RuntimeSourceKey, SummaryReader)>, RuntimeError> {
        if !reads_lazily(runtime) {
            return Ok(None);
        }
        let source = self.runtime_source_key(runtime)?;
        let reader = match source.reader() {
            runtime_source::Reader::Pi(config) => SummaryReader::Pi(config.clone()),
            runtime_source::Reader::Native(config) => {
                SummaryReader::Native(Box::new(config.clone()))
            }
            _ => unreachable!("only file indexes have lazy summaries"),
        };
        Ok(Some((source, reader)))
    }

    pub(in crate::local) fn install_indexed_summaries(
        &self,
        runtime: &RuntimeInstance,
        source: &runtime_source::RuntimeSourceKey,
        ids: &[String],
        read: IndexedSummaries,
    ) {
        self.install_summary_updates(runtime, source, ids, read.into_updates(ids));
    }

    pub(in crate::local) fn install_summary_updates(
        &self,
        runtime: &RuntimeInstance,
        source: &runtime_source::RuntimeSourceKey,
        ids: &[String],
        IndexedSummaryUpdates(mut updates): IndexedSummaryUpdates,
    ) {
        let mut listings = self.history_listings.borrow_mut();
        let Some(listing) = listings
            .get_mut(&runtime.id)
            .filter(|listing| listing.source == *source && source.matches(self, runtime))
        else {
            return;
        };
        self.installed_entries.borrow_mut().take();
        let location_source =
            crate::local::project_library::SessionLocationSource::from_history(source);
        let apply =
            |entry: &mut IndexedConversation,
             update: IndexedSummaryUpdate,
             stamp: &mut Option<Arc<super::super::list_refresh::ClaudeStamp>>| {
                if update
                    .expected
                    .as_ref()
                    .is_some_and(|expected| *expected != entry.identity)
                {
                    return;
                }
                if let Some(identity) = update.identity {
                    entry.identity = identity;
                }
                if update.summary.is_none() {
                    *stamp = None;
                }
                if let Some(summary) = &update.summary {
                    self.observe_session_location(location_source.as_ref(), summary);
                }
                entry.state = update.summary.map_or(EntryState::Unread, EntryState::Read);
            };
        if let Some(positions) = &listing.positions {
            for id in ids {
                if let Some(&at) = positions.get(id)
                    && let Some(update) = updates.remove(id)
                {
                    apply(&mut listing.entries[at], update, &mut listing.claude_stamp);
                }
            }
        } else {
            for entry in &mut listing.entries {
                if let Some(update) = updates.remove(&entry.id) {
                    apply(entry, update, &mut listing.claude_stamp);
                    if updates.is_empty() {
                        return;
                    }
                }
            }
        }
        for id in ids {
            if let Some(update) = updates.remove(id)
                && update.expected.is_none()
                && let Some(summary) = update.summary
            {
                self.observe_session_location(location_source.as_ref(), &summary);
                listing.claude_stamp = None;
                listing.append(IndexedConversation {
                    id: id.clone(),
                    identity: String::new(),
                    hint: ConversationHint::default(),
                    state: EntryState::Read(summary),
                });
            }
        }
    }

    pub(in crate::local) fn forget_index(&self, runtime: &RuntimeInstance) {
        let current = self
            .resolve_runtime_address(&runtime.id)
            .configured_instance()
            .ok()
            .filter(|current| self.runtime_execution_enabled(current))
            .and_then(|current| self.runtime_source_key(current).ok());
        if current.is_none()
            || self
                .runtime_source_key(runtime)
                .is_ok_and(|source| Some(source) == current)
        {
            self.discard_runtime_source_caches(&runtime.id);
        }
    }

    pub(in crate::local) fn discard_runtime_source_caches(&self, runtime_id: &str) {
        self.advance_history_index_generation();
        *self.last_listed.borrow_mut() = organization::ListedProjection::default();
        self.history_listings.borrow_mut().remove(runtime_id);
        self.codex_active_indexes.borrow_mut().remove(runtime_id);
        self.native_projects_mut().remove(runtime_id);
        self.reached
            .borrow_mut()
            .retain(|_, cached| cached.source.runtime_id() != runtime_id);
        self.archived_listing.borrow_mut().remove(runtime_id);
    }

    pub(in crate::local) fn forget_history_failure(&self, runtime_id: &str) {
        self.history_failures
            .borrow_mut()
            .retain(|failure| failure.runtime_id != runtime_id);
    }
}
