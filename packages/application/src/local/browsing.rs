use super::*;
use crate::conversation::{
    ConversationActions, ConversationSnapshot, Message, MessageBlock, NativeReadState,
};
use std::collections::{BTreeSet, HashMap};
use velune_application_api::{Failure, HistoryReadStage};

mod cage_health;
mod index;
pub(super) use cage_health::cage_outage;
mod summary_store;
pub(super) use index::{IndexedSummaryUpdates, summary_diagnostics};
pub(super) use summary_store::{SummaryRequest, SummaryStore};
mod snapshots;

mod history_read;
mod identity;

pub(super) use history_read::{HistoryRead, HistorySnapshot, LoadedHistory, history_read_changed};
pub(super) use identity::diagnostic_session_identity;
#[cfg(test)]
use identity::identity_digest;
use velune_agent_runtime::creation::{DataRetention, Retained};

pub(super) fn history_failure(
    runtime: &RuntimeInstance,
    error: velune_agent_runtime::history::HistoryError,
) -> RuntimeError {
    let family = velune_agent_runtime::version::variant(runtime.type_id).family_id;
    if !cage_outage(error.code()) {
        tracing::warn!(target: "velune_application", event = "runtime_history_read_failed", phase = error.phase(), code = error.code(), runtime_family = family, runtime_id=%runtime.id, runtime_name=%runtime.name, runtime_type_id=%runtime.type_id, binary=?runtime.settings.get("binary"), node_binary=?runtime.settings.get("nodeBinary"), agent_dir=?runtime.settings.get("agentDir"), detail=%error);
    }
    RuntimeError::from(error)
}

pub(super) fn runtime_context(runtime: &RuntimeInstance) -> String {
    format!(
        "运行时 {}（id={}，type={}）；binary={}；nodeBinary={}；agentDir={}；sessionDir={}",
        runtime.name,
        runtime.id,
        runtime.type_id,
        runtime
            .settings
            .get("binary")
            .map(String::as_str)
            .unwrap_or("未配置"),
        runtime
            .settings
            .get("nodeBinary")
            .map(String::as_str)
            .unwrap_or("未配置"),
        runtime
            .settings
            .get("agentDir")
            .map(String::as_str)
            .unwrap_or("未配置"),
        runtime
            .settings
            .get("sessionDir")
            .map(String::as_str)
            .unwrap_or("默认"),
    )
}
pub(super) struct HistoryListing {
    pub(super) pins: Arc<BTreeSet<String>>,
    source: runtime_source::RuntimeSourceKey,
    coverage: HistoryIndexCoverage,
    entries: Vec<IndexedConversation>,
    positions: Option<HashMap<String, usize>>,
    claude_stamp: Option<Arc<super::list_refresh::ClaudeStamp>>,
}

impl HistoryListing {
    pub(super) fn has_native_pin(&self, id: &str) -> bool {
        let entry = match &self.positions {
            Some(positions) => positions.get(id).map(|at| &self.entries[*at]),
            None => self.entries.iter().find(|entry| entry.id == id),
        };
        entry.is_some_and(|entry| entry.hint.native_pin.is_some())
    }

    pub(super) fn install_pin(&mut self, id: &str, pinned: bool) {
        if pinned {
            Arc::make_mut(&mut self.pins).insert(id.to_owned());
        } else {
            Arc::make_mut(&mut self.pins).remove(id);
        }
    }

    pub(super) fn selected_entries<'a>(
        &'a self,
        marked: Option<&'a std::collections::HashSet<&str>>,
    ) -> impl Iterator<Item = &'a IndexedConversation> {
        let marked_positions = marked
            .zip(self.positions.as_ref())
            .map(|(marked, positions)| {
                let mut selected: Vec<_> = marked
                    .iter()
                    .filter_map(|id| positions.get(*id).copied())
                    .collect();
                selected.sort_unstable();
                selected
            });
        let iterate = marked_positions.is_none();
        marked_positions
            .into_iter()
            .flatten()
            .map(|at| &self.entries[at])
            .chain(
                self.entries
                    .iter()
                    .take(if iterate { self.entries.len() } else { 0 })
                    .filter(move |entry| {
                        marked.is_none_or(|marked| marked.contains(entry.id.as_str()))
                    }),
            )
    }
}

#[derive(PartialEq, Eq)]
enum HistoryIndexCoverage {
    Enumerated,
    KnownEntries,
}

#[derive(Clone)]
pub(super) struct SharedSummary {
    source: Arc<Retained<ConversationSummary>>,
    receipt: Option<Arc<Retained<NativeReadState>>>,
    logical: Option<Arc<ConversationSummary>>,
    pub(super) unlisted_alias: bool,
}
impl SharedSummary {
    pub(super) fn retained(summary: Retained<ConversationSummary>) -> Self {
        let (mut summary, retention) = summary.into_parts();
        let receipt = summary
            .native_read_state
            .take()
            .map(|state| Arc::new(Retained::from_parts(state, DataRetention::default())));
        Self {
            source: Arc::new(Retained::from_parts(summary, retention)),
            receipt,
            logical: None,
            unlisted_alias: false,
        }
    }

    pub(super) fn read_state(&self) -> Option<&NativeReadState> {
        self.receipt.as_deref().map(Retained::as_ref)
    }

    pub(super) fn projected(&self) -> ConversationSummary {
        let mut summary = self.deref_metadata().clone();
        summary.native_read_state = self.read_state().cloned();
        summary
    }

    pub(super) fn filling_created_at(mut self, created_at_unix_ms: i64) -> Self {
        if self.deref_metadata().created_at_unix_ms.is_none() {
            let mut logical = self.deref_metadata().clone();
            logical.created_at_unix_ms = Some(created_at_unix_ms);
            self.logical = Some(Arc::new(logical));
        }
        self
    }

    pub(super) fn project_link(
        mut self,
        id: &str,
        tail: Option<&Self>,
        segment_index: usize,
        unlisted_alias: bool,
    ) -> Self {
        let mut logical = self.deref_metadata().clone();
        logical.id = id.to_owned();
        logical.updated_at_unix_ms = tail.and_then(|summary| summary.updated_at_unix_ms);
        logical.native_activity = tail.and_then(|summary| summary.native_activity.clone());
        logical.content_version = tail
            .and_then(|summary| summary.content_version.clone())
            .map(|version| super::continuation::display_content_version(segment_index, version));
        self.logical = Some(Arc::new(logical));
        self.receipt = tail.and_then(|summary| summary.receipt.clone());
        self.unlisted_alias = unlisted_alias;
        self
    }

    fn deref_metadata(&self) -> &ConversationSummary {
        self.logical
            .as_deref()
            .unwrap_or_else(|| self.source.as_ref().as_ref())
    }

    pub(super) fn into_retained(self) -> Result<Retained<ConversationSummary>, RuntimeError> {
        let owned = match Arc::try_unwrap(self.source) {
            Ok(summary) => Ok(summary),
            Err(summary) => summary
                .try_clone()
                .map_err(|error| RuntimeError::context("history summary credit", error)),
        }?;
        let (mut summary, mut retention) = owned.into_parts();
        if let Some(logical) = self.logical {
            summary = Arc::unwrap_or_clone(logical);
        }
        if let Some(receipt) = self.receipt {
            let (receipt, charge) = receipt.share_read_state().into_parts();
            summary.native_read_state = Some(receipt);
            retention = retention.merge(charge);
        }
        Ok(Retained::from_parts(summary, retention))
    }

    fn keep_read_state(&mut self, receipt: &Arc<Retained<NativeReadState>>) {
        if read_state_matches(&self.id, self.read_state(), receipt) {
            self.receipt = Some(receipt.clone());
        }
    }
}
/// Names one allocation of a listed summary without keeping its data alive.
pub(super) struct SummaryIdentity {
    source: std::sync::Weak<Retained<ConversationSummary>>,
    receipt: Option<std::sync::Weak<Retained<NativeReadState>>>,
}
impl SummaryIdentity {
    pub(super) fn matches(&self, summary: &SharedSummary) -> bool {
        summary.logical.is_none()
            && !summary.unlisted_alias
            && std::sync::Weak::as_ptr(&self.source) == Arc::as_ptr(&summary.source)
            && match (&self.receipt, &summary.receipt) {
                (None, None) => true,
                (Some(known), Some(current)) => {
                    std::sync::Weak::as_ptr(known) == Arc::as_ptr(current)
                }
                _ => false,
            }
    }
}
impl SharedSummary {
    /// The identity of a summary listed as is. Linked and aliased summaries are
    /// projected afresh by each listing, so they have none.
    pub(super) fn identity(&self) -> Option<SummaryIdentity> {
        (self.logical.is_none() && !self.unlisted_alias).then(|| SummaryIdentity {
            source: Arc::downgrade(&self.source),
            receipt: self.receipt.as_ref().map(Arc::downgrade),
        })
    }
}
impl std::ops::Deref for SharedSummary {
    type Target = ConversationSummary;
    fn deref(&self) -> &Self::Target {
        self.deref_metadata()
    }
}
impl AsRef<ConversationSummary> for SharedSummary {
    fn as_ref(&self) -> &ConversationSummary {
        self
    }
}
impl From<ConversationSummary> for SharedSummary {
    fn from(summary: ConversationSummary) -> Self {
        Self::retained(Retained::from_parts(summary, DataRetention::default()))
    }
}

fn read_state_matches(
    id: &str,
    previous: Option<&NativeReadState>,
    receipt: &NativeReadState,
) -> bool {
    previous != Some(receipt)
        && (id == receipt.conversation_id
            || previous.is_some_and(|state| state.conversation_id == receipt.conversation_id))
}
pub(super) fn retained_values<T>(mut values: Retained<Vec<T>>) -> Vec<Retained<T>> {
    let mut entries = Vec::with_capacity(values.len());
    while !values.is_empty() {
        let (entry, rest) =
            values.split_map(|mut values| (values.pop().expect("nonempty"), values));
        entries.push(entry);
        values = rest;
    }
    entries.reverse();
    entries
}
pub(super) fn shared_summaries(
    summaries: Retained<Vec<ConversationSummary>>,
) -> Vec<SharedSummary> {
    retained_values(summaries)
        .into_iter()
        .map(SharedSummary::retained)
        .collect()
}

#[derive(Clone)]
pub(super) struct CachedSource {
    pub(super) source: runtime_source::RuntimeSourceKey,
    pub(super) value: organization::ListedSource,
}

#[derive(Clone)]
pub(crate) struct HistoryArchive {
    pub(super) source: runtime_source::RuntimeSourceKey,
    pub(super) summaries: Vec<SharedSummary>,
}
#[derive(Clone)]
pub(super) struct IndexedConversation {
    pub(super) id: String,
    pub(super) identity: String,
    pub(super) hint: ConversationHint,
    pub(super) state: EntryState,
}
#[derive(Clone, Default)]
pub(super) struct ConversationHint {
    pub(super) native_pin: Option<bool>,
    pub(super) parent_conversation_id: Option<String>,
    pub(super) fork_parent_id: Option<String>,
    pub(super) session_id: Option<String>,
    pub(super) file_path: Option<PathBuf>,
    pub(super) cwd: Option<String>,
    pub(super) activity_unix_ms: Option<i64>,
    pub(super) created_unix_ms: Option<i64>,
    /// Origin evidence available without reading the conversation.
    pub(super) initiator: Option<velune_conversation::ConversationInitiator>,
}
#[derive(Clone)]
pub(super) enum EntryState {
    Unread,
    Read(SharedSummary),
}
fn pi_history_summary(
    runtime_id: &str,
    id: String,
    session: history::PiSessionSummary,
    references: &BTreeMap<String, String>,
) -> ConversationSummary {
    let reference = |path: String| {
        references
            .get(&path)
            .cloned()
            .unwrap_or_else(|| format!("{runtime_id}:{path}"))
    };
    ConversationSummary {
        initiator: session
            .first_message
            .as_deref()
            .and_then(velune_conversation::ConversationInitiator::from_first_user_text),
        native_read_state: None,
        native_activity: None,
        content_version: session.content_version,
        can_rename: false,
        can_delete: false,
        id,
        title: velune_conversation::conversation_title(
            session.name.as_deref(),
            session.first_message.as_deref(),
        ),
        updated_at_unix_ms: session.modified_unix_ms,
        created_at_unix_ms: session.created_unix_ms,
        runtime_id: runtime_id.to_owned(),
        cwd: session.cwd,
        parent_conversation_id: session.parent_path.map(reference),
        fork_parent_id: session.fork_parent_path.map(reference),
    }
}

fn load_history_summary(
    reader: &runtime_source::Reader,
    runtime_id: &str,
    native_id: &str,
) -> Result<Retained<ConversationSummary>, RuntimeError> {
    use runtime_source::Reader;
    let id = format!("{runtime_id}:{native_id}");
    let summary = match reader {
        Reader::Pi(_) => unreachable!("Pi cold read already includes its summary"),
        Reader::Native(_) => {
            unreachable!("native cold reads already include the requested summary")
        }
        Reader::Cohub(config) => {
            velune_agent_runtime::cohub::read_session(config, runtime_id, native_id)
                .map_err(|error| RuntimeError::native_history("Cohub 会话摘要读取", error))?
                .map(|read| Some(read.summary))
        }
        Reader::Acp(config) => {
            let mut session = velune_agent_runtime::acp::Client::connect(config.clone())
                .map_err(|error| RuntimeError::context("ACP 初始化", error))?;
            let listed = session
                .list_sessions(None, runtime_id)
                .map_err(|error| RuntimeError::context("ACP 会话列表", error));
            let closed = session
                .shutdown()
                .map_err(|error| RuntimeError::context("ACP 关闭", error));
            let summaries = listed?;
            closed?;
            summaries.map(|summaries| summaries.into_iter().find(|summary| summary.id == id))
        }
    };
    summary.try_map(|summary| {
        summary.ok_or_else(|| RuntimeError::invalid("此会话不在所选代理的历史目录中"))
    })
}

fn reads_lazily(runtime: &RuntimeInstance) -> bool {
    matches!(
        runtime.type_id,
        RuntimeKind::Pi | RuntimeKind::ClaudeCode | RuntimeKind::DeepSeek
    )
}

pub(super) enum SummaryReader {
    Pi(Box<PiConfig>),
    Native(Box<history::HistoryConfig>),
}

#[derive(Default)]
pub(super) struct IndexedSummaries {
    // A later page can fail after some revisions were restored or read successfully.
    pub(super) page_error: Option<RuntimeError>,
    expected: HashMap<String, String>,
    cursors: HashMap<String, history::AppendCursor>,
    summaries: HashMap<String, SharedSummary>,
    identities: HashMap<String, String>,
}

impl SummaryReader {
    pub(super) fn use_prepared_resources(
        &mut self,
        prepared: Option<&runtime_execution::RemoteResourcesKey>,
    ) {
        let Some(prepared) = prepared else { return };
        let directory = prepared.directory();
        match self {
            Self::Pi(config) => {
                config.sdk_helper = Some(
                    config
                        .execution
                        .join_path(directory, Path::new("pi_sessions.mjs")),
                );
            }
            Self::Native(config) => config.resources_directory = directory.to_owned(),
        }
    }

    pub(super) fn read(
        &self,
        runtime: &RuntimeInstance,
        ids: &[String],
        seeds: &HashMap<String, history::SummarySeed>,
        hints: &HashMap<String, ConversationHint>,
    ) -> Result<IndexedSummaries, RuntimeError> {
        let prefix = format!("{}:", runtime.id);
        let natives: Vec<String> = ids
            .iter()
            .filter_map(|id| id.strip_prefix(&prefix).map(str::to_owned))
            .collect();
        let paths = ids
            .iter()
            .map(|id| {
                Some((
                    id.strip_prefix(&prefix)?.to_owned(),
                    hints.get(id)?.file_path.clone()?,
                ))
            })
            .collect::<Option<HashMap<_, _>>>()
            .unwrap_or_default();
        Ok(match self {
            Self::Pi(config) => {
                let listing = history::list_pi_page(config, &natives, &paths).map_err(|error| {
                    RuntimeError::native_history(
                        "Pi 历史无法读取；请检查实例路径与 SDK 配置后重试",
                        error,
                    )
                })?;
                let mut references = listing.references(&runtime.id);
                // Page-local uniqueness is not global uniqueness. Use the identities
                // resolved by the full directory, including parents outside the page.
                if !paths.is_empty() {
                    let by_path: HashMap<_, _> = paths
                        .iter()
                        .map(|(key, path)| (path.as_path(), format!("{prefix}{key}")))
                        .collect();
                    for file in &listing.files {
                        let Some(id) = by_path.get(Path::new(&file.path)) else {
                            continue;
                        };
                        let hint = &hints[id];
                        if hint.session_id != file.session_id {
                            return Err(history_read_changed());
                        }
                        references.insert(file.path.clone(), id.clone());
                        for (path, reference) in [
                            (&file.parent_path, &hint.parent_conversation_id),
                            (&file.fork_parent_path, &hint.fork_parent_id),
                        ] {
                            if let (Some(path), Some(reference)) = (path, reference) {
                                references.insert(path.clone(), reference.clone());
                            }
                        }
                    }
                }
                let requested: BTreeSet<_> = ids.iter().map(String::as_str).collect();
                IndexedSummaries {
                    identities: listing
                        .files
                        .iter()
                        .filter(|file| !file.unstable)
                        .map(|file| (references[&file.path].clone(), file.identity(&references)))
                        .collect(),
                    summaries: listing
                        .sessions
                        .into_iter()
                        .filter_map(|session| {
                            let id = references.get(&session.path)?;
                            if !requested.contains(id.as_str()) {
                                return None;
                            }
                            let summary =
                                pi_history_summary(&runtime.id, id.clone(), session, &references);
                            Some((id.clone(), summary.into()))
                        })
                        .collect(),
                    ..Default::default()
                }
            }
            Self::Native(config) => {
                let page = history::summary_page(config, &runtime.id, &natives, seeds, &paths)
                    .map_err(|error| history_failure(runtime, error))?;
                let mut result = IndexedSummaries::default();
                for summary in page.summaries {
                    result.summaries.insert(summary.id.clone(), summary.into());
                }
                for (native, observation) in page.observations {
                    if let Some(revision) = observation.revision {
                        let id = format!("{prefix}{native}");
                        result.identities.insert(id.clone(), revision);
                        if let Some(cursor) = observation.cursor {
                            result.cursors.insert(id, cursor);
                        }
                    }
                }
                result
            }
        })
    }
}
pub(super) fn unknown_runtime_instance(id: &str) -> RuntimeError {
    RuntimeError::classified_invalid(
        format!(
            "找不到所选代理，请刷新代理列表后重新选择（代理地址：{}）",
            id.escape_debug()
        ),
        velune_application_api::FailureClass::NotFound,
    )
}

impl CoreRuntime {
    pub(crate) fn select_runtime(
        &mut self,
        id: String,
    ) -> Result<crate::ConfigurationSnapshot, RuntimeError> {
        let id = id.as_str();
        self.resolve_runtime_address(id).require_available()?;
        if self.next_turn_runtime_id.as_deref() != Some(id) {
            self.next_turn_runtime_id = Some(id.into());
        }
        self.list()
    }
    pub(super) fn install_scanned_index(
        &self,
        scan: super::list_refresh::ScannedHistoryIndex,
    ) -> Result<(), RuntimeError> {
        let (source, entries, stamp, positions) = scan.into_parts();
        self.replace_history_index(source, entries, stamp, positions)
    }

    #[cfg(test)]
    pub(super) fn store_test_history_index(
        &self,
        source: runtime_source::RuntimeSourceKey,
        entries: Vec<IndexedConversation>,
    ) -> Result<(), RuntimeError> {
        self.replace_history_index(source, entries, None, None)
    }

    pub(super) fn read_link_segments(&self, segments: &BTreeSet<&str>) {
        for (runtime_id, ids) in self.unread_link_segments(segments) {
            if let Some(runtime) = self
                .runtime_instances
                .iter()
                .find(|runtime| runtime.id == runtime_id)
            {
                let _ = self.read_indexed_for(runtime, &ids, HistoryReadStage::LinkedSegment);
            }
        }
    }

    /// The linked segments, per runtime, that are not read yet or whose last read failed.
    pub(super) fn unread_link_segments(
        &self,
        segments: &BTreeSet<&str>,
    ) -> BTreeMap<String, Vec<String>> {
        let mut unread = BTreeMap::new();
        if segments.is_empty() {
            return unread;
        }
        for runtime in self
            .runtime_instances
            .iter()
            .filter(|runtime| self.runtime_execution_enabled(runtime) && reads_lazily(runtime))
        {
            let failures = self.history_failures.borrow();
            let retry: BTreeSet<_> = failures
                .iter()
                .filter(|issue| {
                    issue.runtime_id == runtime.id && issue.stage == HistoryReadStage::LinkedSegment
                })
                .filter_map(|issue| issue.conversation_id.as_deref())
                .collect();
            let ids: Vec<_> = self
                .cached_index_entries(runtime)
                .map(|entries| {
                    entries
                        .iter()
                        .filter(|entry| segments.contains(entry.id.as_str()))
                        .filter(|entry| {
                            !matches!(entry.state, EntryState::Read(_))
                                || retry.contains(entry.id.as_str())
                        })
                        .map(|entry| entry.id.clone())
                        .collect()
                })
                .unwrap_or_default();
            if !ids.is_empty() {
                unread.insert(runtime.id.clone(), ids);
            }
        }
        unread
    }
    pub(super) fn conversation_summary(
        &self,
        runtime: &RuntimeInstance,
        id: &str,
    ) -> Result<Option<SharedSummary>, RuntimeError> {
        self.index_history(runtime)?;
        let state = self
            .indexed(runtime)
            .into_iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.state);
        if matches!(state, Some(EntryState::Unread)) || (state.is_none() && reads_lazily(runtime)) {
            self.read_indexed(runtime, &[id.to_owned()])?;
        }
        Ok(self.listed_summary(runtime, id))
    }
    pub(super) fn listed_summary(
        &self,
        runtime: &RuntimeInstance,
        id: &str,
    ) -> Option<SharedSummary> {
        let source = self.runtime_source_key(runtime).ok()?;
        if !source.is_current(self) {
            return None;
        }
        self.history_listings
            .borrow()
            .get(&runtime.id)
            .filter(|listing| listing.source == source)
            .and_then(|listing| {
                listing.entries.iter().find_map(|entry| match &entry.state {
                    EntryState::Read(summary) if entry.id == id => Some(summary.clone()),
                    _ => None,
                })
            })
            .or_else(|| {
                self.archived_listing
                    .borrow()
                    .get(&runtime.id)
                    .filter(|archive| archive.source == source)
                    .and_then(|archive| archive.summaries.iter().find(|summary| summary.id == id))
                    .cloned()
            })
            .or_else(|| {
                self.reached
                    .borrow()
                    .get(id)
                    .filter(|cached| cached.source == source)
                    .map(|cached| &cached.value)
                    .filter(|source| source.summary.runtime_id == runtime.id)
                    .map(|source| source.summary.clone())
            })
    }
}

impl CoreRuntime {
    pub(super) fn keep_native_read_state(&mut self, receipt: &Arc<Retained<NativeReadState>>) {
        let needs_update = |summary: &ConversationSummary| {
            read_state_matches(&summary.id, summary.native_read_state.as_ref(), receipt)
        };
        self.advance_history_index_generation();
        self.native_read_generation = self.native_read_generation.wrapping_add(1);
        self.view_read_generation = self.native_read_generation;
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            match &mut session.active_state {
                ActiveState::History(snapshot) if needs_update(&snapshot.conversation) => {
                    snapshot.keep_read_state(receipt.clone());
                    session.invalidate_history_cache_weight();
                }
                ActiveState::Native(native)
                    if native
                        .snapshot()
                        .is_some_and(|snapshot| needs_update(&snapshot.conversation)) =>
                {
                    native.set_read_state(receipt.share_read_state());
                }
                _ => {}
            }
        }
        for source in self.last_listed.borrow_mut().entries.values_mut() {
            source.summary.keep_read_state(receipt);
        }
        for source in self.reached.borrow_mut().values_mut() {
            source.value.summary.keep_read_state(receipt);
        }
        for archive in self.archived_listing.borrow_mut().values_mut() {
            for summary in &mut archive.summaries {
                summary.keep_read_state(receipt);
            }
        }
        for listing in self.history_listings.borrow_mut().values_mut() {
            for entry in &mut listing.entries {
                if let EntryState::Read(summary) = &mut entry.state {
                    summary.keep_read_state(receipt);
                }
            }
        }
    }
}

#[cfg(test)]
mod source_cache_tests;
