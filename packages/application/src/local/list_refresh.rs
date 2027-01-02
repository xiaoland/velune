use super::browsing::{
    ConversationHint, EntryState, IndexedConversation, IndexedSummaryUpdates, SharedSummary,
    SummaryReader, history_failure, shared_summaries,
};
use super::runtime_execution::ExecutionPreparation;
use super::runtime_source::{Reader, RuntimeSourceKey};
use super::*;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use velune_agent_runtime::creation::Retained;
use velune_agent_runtime::native::codex_projects::{self, ActiveListIndex};
use velune_agent_runtime::projects::ProjectListing;
use velune_application_api::HistoryReadStage;

mod claude_stamp;
mod index;
mod lookup;
#[cfg(test)]
pub(crate) use index::SLOW_LOOKUP;
pub(crate) use lookup::LookupStep;
mod ownership;
mod preview;
mod progress;
mod window_read;

pub(super) use claude_stamp::ClaudeStamp;
pub(crate) use progress::{ListReadDemand, WindowProgress};
use window_read::WindowRead;
pub(crate) use window_read::{ListWindowRead, LoadedListWindow};

/// What a list read serves: the page of the current view, or a search over it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ListWant {
    Page,
    Window,
    Search,
}

// Search reads across the directory and shares the bridge's per-call timeout.
// Its batch bound is independent of how many results the client displays.
const SEARCH_SUMMARY_BATCH_SIZE: usize = 4096;

pub(crate) struct ListRefresh {
    requests: Vec<HistoryIndexRead>,
    telemetry: Option<Arc<velune_telemetry::ClientTelemetry>>,
    known_resources: BTreeSet<runtime_execution::RemoteResourcesKey>,
}

pub(crate) struct CodexIndexWarmup(Vec<HistoryIndexRead>);

pub(super) struct CodexActiveIndex {
    source: RuntimeSourceKey,
    index: Arc<ActiveListIndex>,
}

struct HistoryIndexRead {
    runtime: RuntimeInstance,
    /// Reads the runtime's native archive instead of its index.
    archived: bool,
    source: Option<RuntimeSourceKey>,
    preparation: Result<ExecutionPreparation, RuntimeError>,
    codex_active_index: Option<Arc<ActiveListIndex>>,
    claude_stamp: Option<Arc<ClaudeStamp>>,
    preview: Option<preview::ClaudePreview>,
    store: Option<browsing::SummaryStore>,
}

pub(crate) struct LoadedHistoryIndex {
    runtime: RuntimeInstance,
    archived: bool,
    source: Option<RuntimeSourceKey>,
    prepared_resources: Option<runtime_execution::RemoteResourcesKey>,
    acp_capabilities: Option<crate::AcpCapabilities>,
    index: Result<NativeIndex, RuntimeError>,
}

const ACP_AUTHENTICATION_BACKOFF: std::time::Duration = std::time::Duration::from_secs(60);

pub(crate) struct AcpListBackoff {
    source: RuntimeSourceKey,
    detail: String,
    until: std::time::Instant,
}

enum NativeIndex {
    Preview(Vec<IndexedConversation>),
    Entries(Vec<IndexedConversation>),
    FileEntries(
        Vec<IndexedConversation>,
        Option<Arc<ClaudeStamp>>,
        HashMap<String, usize>,
    ),
    Unchanged,
    Summaries(Retained<Vec<ConversationSummary>>),
    Projects(Result<(Retained<ProjectListing>, BTreeSet<String>), RuntimeError>),
}

impl ListRefresh {
    pub(crate) fn is_empty(&self) -> bool {
        self.requests.is_empty()
    }

    /// The sources this read covers: runtime id and whether it is the native archive.
    pub(crate) fn scans(&self) -> BTreeSet<(String, bool)> {
        self.requests
            .iter()
            .map(|request| (request.runtime.id.clone(), request.archived))
            .collect()
    }

    pub(crate) fn load(
        self,
        indexed: impl Fn(LoadedHistoryIndex) -> Option<ListWindowRead> + Sync,
        summarized: impl Fn(LoadedListWindow) + Sync,
    ) {
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        let span = tracing::Span::current();
        let started = std::time::Instant::now();
        let count = self.requests.len();
        std::thread::scope(|scope| {
            let telemetry = &self.telemetry;
            let known_resources = &self.known_resources;
            for request in self.requests {
                let (dispatch, span) = (dispatch.clone(), span.clone());
                let (indexed, summarized) = (&indexed, &summarized);
                scope.spawn(move || {
                    tracing::dispatcher::with_default(&dispatch, || span.in_scope(|| {
                        let source_started = std::time::Instant::now();
                        if let Some(preview) = request.read_preview() {
                            indexed(preview);
                        }
                        let index = request.load(telemetry.as_ref(), known_resources);
                        let elapsed_ms = source_started.elapsed().as_millis() as u64;
                        tracing::info!(target: "velune_application", event = "conversation_list_source",
                            runtime_id = %index.runtime.id, runtime_type_id = %index.runtime.type_id, elapsed_ms);
                        if let Some(window) = indexed(index) {
                            summarized(window.load());
                        }
                    }));
                });
            }
        });
        tracing::info!(target: "velune_application", event = "conversation_list_index",
            runtime_count = count, refresh_ms = started.elapsed().as_millis() as u64);
    }
}

impl CodexIndexWarmup {
    pub(crate) fn run(self) {
        let started = std::time::Instant::now();
        let sources = self.0.len();
        let known_resources = BTreeSet::new();
        let mut failures = 0;
        for request in self.0 {
            if request.warm(&known_resources).is_err() {
                failures += 1;
            }
        }
        tracing::info!(target: "velune_application", event = "codex_active_index_warmup",
            sources, failures, elapsed_ms = started.elapsed().as_millis() as u64);
    }
}

impl CoreRuntime {
    pub(crate) fn prepare_codex_index_warmup(&self) -> Option<CodexIndexWarmup> {
        let requests = self
            .runtime_instances
            .iter()
            .filter(|runtime| {
                self.runtime_execution_enabled(runtime) && runtime.type_id == RuntimeKind::Codex166
            })
            .map(|runtime| self.prepare_history_index(runtime).with_local_index(self))
            .filter(|request| request.codex_active_index.is_some())
            .collect::<Vec<_>>();
        (!requests.is_empty()).then_some(CodexIndexWarmup(requests))
    }

    /// The native reads a list request needs, for the history worker. An archived
    /// view reads the archives and the indexes that hold archived or linked
    /// conversations. A search reads only what it has not read yet.
    pub(crate) fn prepare_list_refresh(&mut self, want: ListWant) -> ListRefresh {
        self.prepare_list_refresh_for(want, None)
    }

    pub(crate) fn prepare_list_refresh_for(
        &mut self,
        want: ListWant,
        changed: Option<&BTreeSet<String>>,
    ) -> ListRefresh {
        let archived = self.shows_archived();
        if want == ListWant::Page && !archived && changed.is_none() {
            self.retry_detached_turns_on_refresh();
        }
        let archive_refresh = self.archive_refresh_required.replace(false);
        if archive_refresh && want != ListWant::Page {
            self.archived_listing.borrow_mut().retain(|id, archive| {
                self.cage_history_blocked(id) && archive.source.is_current(self)
            });
        }
        let mut requests = Vec::new();
        match want {
            ListWant::Page => {
                let indexed = archived.then(|| self.archive_view_runtimes());
                for runtime in self.runtime_instances.iter().filter(|runtime| {
                    self.runtime_execution_enabled(runtime)
                        && !self.cage_history_blocked(&runtime.id)
                        && (archive_refresh || changed.is_none_or(|ids| ids.contains(&runtime.id)))
                }) {
                    if indexed
                        .as_ref()
                        .is_none_or(|indexed| indexed.contains(runtime.id.as_str()))
                    {
                        requests.push(self.prepare_history_index(runtime).with_local_index(self));
                    }
                    if archived && organization::archives_natively(runtime) {
                        requests.push(self.prepare_archive_read(runtime));
                    }
                }
            }
            ListWant::Window => {
                if archived && archive_refresh {
                    requests.extend(
                        self.runtime_instances
                            .iter()
                            .filter(|runtime| {
                                self.runtime_execution_enabled(runtime)
                                    && !self.cage_history_blocked(&runtime.id)
                                    && organization::archives_natively(runtime)
                            })
                            .map(|runtime| self.prepare_archive_read(runtime)),
                    );
                }
            }
            ListWant::Search => {
                let scope = self.conversation_search_scope();
                for runtime in self.runtime_instances.iter().filter(|runtime| {
                    self.runtime_execution_enabled(runtime)
                        && !self.cage_history_blocked(&runtime.id)
                }) {
                    if scope.reads_history(runtime) && !self.history_scanned(runtime) {
                        requests.push(self.prepare_history_index(runtime).with_local_index(self));
                    }
                    if scope.reads_archive(runtime)
                        && !self
                            .archived_listing
                            .borrow()
                            .get(&runtime.id)
                            .is_some_and(|archive| archive.source.is_current(self))
                    {
                        requests.push(self.prepare_archive_read(runtime));
                    }
                }
            }
        }
        if archived || want == ListWant::Search {
            for request in &mut requests {
                request.prepare_preview(self);
            }
        }
        ListRefresh {
            requests,
            telemetry: self.telemetry.clone(),
            known_resources: self.prepared_remote_resources.borrow().clone(),
        }
    }

    /// The archived view also needs the runtimes that establish migrated project membership.
    pub(super) fn archive_view_runtimes(&self) -> BTreeSet<&str> {
        fn runtime_of(id: &str) -> Option<&str> {
            id.split_once(':').map(|(runtime, _)| runtime)
        }
        if self.conversation_links.is_empty() {
            return self
                .archived_conversation_ids()
                .filter_map(runtime_of)
                .collect();
        }
        let marked = self.archived_conversation_ids().collect();
        let segments = self.link_segment_ids(Some(&marked));
        marked
            .into_iter()
            .chain(segments)
            .filter_map(runtime_of)
            .collect()
    }

    pub(super) fn browser_history_pending(&self) -> bool {
        let archived = self.shows_archived();
        let runtimes = archived.then(|| self.archive_view_runtimes());
        let failures = self.history_failures.borrow();
        let archives = self.archived_listing.borrow();
        let pending = |runtime: &RuntimeInstance, stage| {
            !failures
                .iter()
                .any(|failure| failure.runtime_id == runtime.id && failure.stage == stage)
        };
        self.runtime_instances
            .iter()
            .filter(|runtime| {
                self.runtime_execution_enabled(runtime) && !self.cage_history_blocked(&runtime.id)
            })
            .any(|runtime| {
                (runtimes
                    .as_ref()
                    .is_none_or(|runtimes| runtimes.contains(runtime.id.as_str()))
                    && !self.history_scanned(runtime)
                    && pending(runtime, crate::HistoryReadStage::Index))
                    || (archived
                        && organization::archives_natively(runtime)
                        && !archives.contains_key(&runtime.id)
                        && pending(runtime, crate::HistoryReadStage::Archive))
            })
    }

    pub(crate) fn prepare_list_window(
        &self,
        source: Option<&str>,
        want: ListWant,
        progress: &mut WindowProgress,
        waiter: usize,
        group: Option<&crate::config::ConversationGroupKey>,
        keep_loaded: bool,
    ) -> ListWindowRead {
        let mut window = ListWindowRead {
            reads: Vec::new(),
            known_resources: self.prepared_remote_resources.borrow().clone(),
        };
        let mut wanted = BTreeMap::<(String, HistoryReadStage), Vec<String>>::new();
        match want {
            ListWant::Page | ListWant::Window => {
                // One ungrouped page is selected across sources. Reading a page
                // per arriving source can multiply work by the runtime count.
                if source.is_some()
                    && self.conversation_browser_preferences.grouping
                        == crate::config::ConversationBrowserGrouping::None
                {
                    return window;
                }
                if want == ListWant::Page {
                    self.reset_browser_allocation();
                }
                wanted = self.provisional_window_rows(
                    source,
                    keep_loaded || progress.round > 0 || want == ListWant::Window,
                    group,
                );
            }
            ListWant::Search => {
                let scope = self.conversation_search_scope();
                for runtime in self.runtime_instances.iter().filter(|runtime| {
                    self.runtime_execution_enabled(runtime) && scope.reads_history(runtime)
                }) {
                    for stage in [HistoryReadStage::Summary, HistoryReadStage::LinkedSegment] {
                        let ids = scope.unread_ids(self, runtime, stage);
                        if !ids.is_empty() {
                            wanted.insert((runtime.id.clone(), stage), ids);
                        }
                    }
                }
            }
        }
        for ((runtime, stage), ids) in &wanted {
            if source.is_none_or(|source| source == runtime) && !ids.is_empty() {
                progress.plan(waiter, runtime, *stage, ids);
            }
        }
        let batch_size = if want == ListWant::Search {
            SEARCH_SUMMARY_BATCH_SIZE
        } else {
            self.conversation_browser_limits.page as usize
        };
        for ((runtime_id, stage), mut ids) in wanted {
            if source.is_some_and(|source| source != runtime_id) || ids.is_empty() {
                continue;
            }
            progress.skip_failed(stage, &mut ids);
            if ids.is_empty() || self.cage_history_blocked(&runtime_id) {
                continue;
            }
            let Ok(runtime) = self
                .resolve_runtime_address(&runtime_id)
                .configured_instance()
            else {
                continue;
            };
            let (source, reader) = match self.summary_reader(runtime) {
                Ok(Some(reader)) => reader,
                Ok(None) => continue,
                Err(error) => {
                    progress.record(super::browsing::summary_diagnostics(
                        runtime,
                        stage,
                        &ids,
                        Err(&error),
                    ));
                    self.observe_summary_read(runtime, stage, &ids, Err(&error));
                    continue;
                }
            };
            let preparation = self.history_preparation(runtime, source.reader());
            window.reads.push(WindowRead {
                request: self.summary_request(runtime, &source, &ids, batch_size),
                runtime: runtime.clone(),
                source,
                stage,
                preparation,
                reader,
                ids,
            });
        }
        window
    }

    /// The rows of the first window that still lack their summary.
    fn provisional_window_rows(
        &self,
        source: Option<&str>,
        keep_read_rows: bool,
        group: Option<&crate::config::ConversationGroupKey>,
    ) -> BTreeMap<(String, HistoryReadStage), Vec<String>> {
        let archived = self.shows_archived();
        let marked = self.conversation_links.is_empty().then(|| {
            self.archived_conversation_ids()
                .collect::<std::collections::HashSet<_>>()
        });
        let open = std::iter::once(&self.session)
            .chain(&self.parked)
            .filter_map(|session| session.conversation_id())
            .collect::<BTreeSet<_>>();
        let has_unread = self.runtime_instances.iter().any(|runtime| {
            self.runtime_execution_enabled(runtime)
                && (!self.conversation_links.is_empty()
                    || source.is_none_or(|source| source == runtime.id))
                && self.cached_history_listing(runtime).is_some_and(|listing| {
                    listing
                        .selected_entries(if archived { marked.as_ref() } else { None })
                        .any(|entry| {
                            matches!(entry.state, browsing::EntryState::Unread)
                                && marked.as_ref().is_none_or(|ids| {
                                    ids.contains(entry.id.as_str()) == archived
                                        || (!archived && open.contains(entry.id.as_str()))
                                })
                        })
                })
        });
        if !has_unread && self.conversation_links.is_empty() {
            return BTreeMap::new();
        }
        let sources = self.installed_browse_entries();
        let sources = match source {
            Some(runtime)
                if sources
                    .iter()
                    .any(|row| row.provisional && row.summary.runtime_id != runtime) =>
            {
                organization::ListedEntries::new(
                    sources
                        .iter()
                        .filter(|row| !row.provisional || row.summary.runtime_id == runtime)
                        .cloned()
                        .collect(),
                )
            }
            _ => sources,
        };
        let page = self.browse_entries(sources, None, true, keep_read_rows);
        let mut wanted = BTreeMap::new();
        for (runtime, ids) in self.provisional_rows_in_group(&page, group) {
            wanted.insert((runtime, HistoryReadStage::Summary), ids);
        }
        if !self.conversation_links.is_empty() {
            let shown = group.map(|group| {
                page.conversations
                    .iter()
                    .filter(|row| row.group.as_ref() == Some(group))
                    .map(|row| row.conversation.id.as_str())
                    .collect()
            });
            let archived = self
                .shows_archived()
                .then(|| self.archived_conversation_ids().collect());
            let segments = self.link_segment_ids(shown.as_ref().or(archived.as_ref()));
            for (runtime, ids) in self.unread_link_segments(&segments) {
                wanted.insert((runtime, HistoryReadStage::LinkedSegment), ids);
            }
        }
        wanted
    }

    pub(crate) fn install_list_window(&self, loaded: LoadedListWindow) -> bool {
        let mut complete = true;
        for read in loaded.0 {
            if !read.source.is_current(self) {
                continue;
            }
            complete &= read.diagnostics.is_empty();
            self.install_summary_observations(
                &read.runtime,
                read.stage,
                &read.ids,
                read.diagnostics,
            );
            let Ok(summaries) = read.read else {
                complete = false;
                continue;
            };
            if let Some(key) = read.prepared_resources {
                self.prepared_remote_resources.borrow_mut().insert(key);
            }
            self.install_summary_updates(&read.runtime, &read.source, &read.ids, summaries);
        }
        complete
    }

    pub(crate) fn list_index_generation(&self) -> u64 {
        self.history_index_generation.get()
    }

    /// Takes the archive an installed archive read left, for the views that show it.
    pub(crate) fn take_archive(&self, runtime_id: &str) -> Option<super::browsing::HistoryArchive> {
        self.archived_listing.borrow_mut().remove(runtime_id)
    }

    pub(crate) fn set_archive(
        &self,
        runtime_id: &str,
        archive: Option<super::browsing::HistoryArchive>,
    ) {
        let mut listing = self.archived_listing.borrow_mut();
        match archive {
            Some(archive) => listing.insert(runtime_id.to_owned(), archive),
            None => listing.remove(runtime_id),
        };
    }

    pub(crate) fn install_list_source(
        &self,
        loaded: LoadedHistoryIndex,
    ) -> Result<Option<crate::HistoryFailure>, RuntimeError> {
        let Some(runtime) = self.runtime_instances.iter().find(|runtime| {
            self.runtime_execution_enabled(runtime) && runtime.id == loaded.runtime.id
        }) else {
            return Err(RuntimeError::invalid("运行时历史来源已改变，请刷新后重试"));
        };
        if !loaded.matches(self, runtime) {
            return Err(RuntimeError::invalid("运行时历史来源已改变，请刷新后重试"));
        }
        let stage = if loaded.archived {
            HistoryReadStage::Archive
        } else {
            HistoryReadStage::Index
        };
        if loaded.is_preview() {
            return loaded.install(self).map(|()| None);
        }
        let error = loaded.install(self).err();
        self.observe_history_read(runtime, stage, error.as_ref());
        Ok(error.map(|error| error.history_failure(runtime.id.clone(), stage, None)))
    }

    pub(crate) fn finish_list_sources(&self) {
        let slots: BTreeMap<_, _> = self
            .runtime_instances
            .iter()
            .enumerate()
            .filter(|(_, runtime)| self.runtime_execution_enabled(runtime))
            .map(|(slot, runtime)| (runtime.id.as_str(), slot))
            .collect();
        let mut failures = self.history_failures.borrow_mut();
        failures.retain(|failure| slots.contains_key(failure.runtime_id.as_str()));
        failures.sort_by_key(|failure| slots[failure.runtime_id.as_str()]);
    }

    fn deferred_acp_list(
        &self,
        runtime: &RuntimeInstance,
        source: &RuntimeSourceKey,
    ) -> Option<RuntimeError> {
        let backoff = self.acp_list_backoff.borrow();
        let entry = backoff.get(&runtime.id)?;
        (entry.source == *source && std::time::Instant::now() < entry.until)
            .then(|| acp_composition::acp_authentication_required(&entry.detail, None))
    }

    fn note_acp_list(
        &self,
        runtime_id: &str,
        source: &RuntimeSourceKey,
        failure: Option<&RuntimeError>,
    ) {
        let mut backoff = self.acp_list_backoff.borrow_mut();
        match failure {
            None => {
                backoff.remove(runtime_id);
            }
            Some(error) if acp_composition::is_acp_authentication_required(error) => {
                let now = std::time::Instant::now();
                if backoff
                    .get(runtime_id)
                    .is_none_or(|entry| entry.source != *source || now >= entry.until)
                {
                    backoff.insert(
                        runtime_id.to_owned(),
                        AcpListBackoff {
                            source: source.clone(),
                            detail: error.to_string(),
                            until: now + ACP_AUTHENTICATION_BACKOFF,
                        },
                    );
                }
            }
            Some(_) => {}
        }
    }

    pub(super) fn forget_acp_list_backoff(&self, runtime_id: &str) {
        self.acp_list_backoff.borrow_mut().remove(runtime_id);
    }

    pub(super) fn advance_history_index_generation(&self) {
        self.history_index_generation
            .set(self.history_index_generation.get().wrapping_add(1));
        self.installed_entries.borrow_mut().take();
    }

    pub(super) fn index_history(&self, runtime: &RuntimeInstance) -> Result<(), RuntimeError> {
        let known_resources = self.prepared_remote_resources.borrow().clone();
        let result = self
            .prepare_history_index(runtime)
            .with_local_index(self)
            .load(self.telemetry.as_ref(), &known_resources)
            .install(self);
        self.observe_history_read(runtime, HistoryReadStage::Index, result.as_ref().err());
        result
    }

    pub(super) fn history_ids_for_trajectory(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<Vec<String>, RuntimeError> {
        let ids = if let Some(ids) = self.scanned_history_ids(runtime) {
            ids
        } else {
            let index = self
                .prepare_history_index(runtime)
                .load(
                    self.telemetry.as_ref(),
                    &self.prepared_remote_resources.borrow(),
                )
                .index?;
            match index {
                NativeIndex::Entries(entries) | NativeIndex::FileEntries(entries, _, _) => {
                    entries.into_iter().map(|entry| entry.id).collect()
                }
                NativeIndex::Preview(_) | NativeIndex::Unchanged => {
                    unreachable!("this read always scans")
                }
                NativeIndex::Summaries(summaries) => summaries
                    .into_parts()
                    .0
                    .into_iter()
                    .map(|summary| summary.id)
                    .collect(),
                NativeIndex::Projects(listing) => listing?
                    .0
                    .into_parts()
                    .0
                    .conversations
                    .into_iter()
                    .map(|summary| summary.id)
                    .collect(),
            }
        };
        Ok(ids)
    }

    fn prepare_history_index(&self, runtime: &RuntimeInstance) -> HistoryIndexRead {
        let (source, preparation) = match self.list_source_key(runtime) {
            Ok(source) => {
                let preparation = match source.reader() {
                    Reader::Acp(_) => match self.deferred_acp_list(runtime, &source) {
                        Some(failure) => Err(failure),
                        None => self.runtime_preparation(runtime),
                    },
                    reader => self.history_preparation(runtime, reader),
                };
                (Some(source), preparation)
            }
            Err(error) => (None, Err(error)),
        };
        HistoryIndexRead {
            runtime: runtime.clone(),
            archived: false,
            store: source
                .as_ref()
                .and_then(|s| browsing::SummaryStore::for_source(&self.options.home_directory, s)),
            source,
            preparation,
            codex_active_index: None,
            claude_stamp: None,
            preview: None,
        }
    }

    fn prepare_archive_read(&self, runtime: &RuntimeInstance) -> HistoryIndexRead {
        HistoryIndexRead {
            archived: true,
            ..self.prepare_history_index(runtime)
        }
    }
}

pub(super) struct ScannedHistoryIndex {
    source: RuntimeSourceKey,
    entries: Vec<IndexedConversation>,
    claude_stamp: Option<Arc<ClaudeStamp>>,
    positions: Option<HashMap<String, usize>>,
}

#[cfg(test)]
mod diagnostics_tests;
