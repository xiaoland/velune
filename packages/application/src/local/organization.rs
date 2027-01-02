use super::*;
use crate::config::{ConversationGroupKey, ConversationMarks};
use crate::{
    ConversationGroup, ConversationGroupSignals, ConversationProject, ConversationSearch,
    ListedConversation,
};
use std::collections::{BTreeSet, HashMap};

mod lookup;
mod mutations;
pub(crate) use mutations::OrganizationStep;
mod projection;
pub(crate) use projection::SearchProjection;
mod projection_cache;
mod search;
mod unread_hold;
mod window;

pub(in crate::local) use mutations::ArchiveBasis;
pub(super) use projection_cache::{MarksIndex, ProjectionCache};
pub(in crate::local) use search::archives_natively;
pub(super) use unread_hold::UnreadHolds;
pub(super) use window::BrowserWindow;

#[derive(Default)]
pub(super) struct ReadGroupRetention {
    open: Option<String>,
    preferences: Option<crate::config::ConversationBrowserPreferences>,
    groups: BTreeSet<ConversationGroupKey>,
}

impl ReadGroupRetention {
    fn prepare(
        &mut self,
        open: Option<String>,
        preferences: &crate::config::ConversationBrowserPreferences,
    ) {
        if self.open != open || self.preferences.as_ref() != Some(preferences) {
            self.groups.clear();
            self.preferences = Some(preferences.clone());
            self.open = open;
        }
    }

    fn capture(&mut self, groups: impl IntoIterator<Item = ConversationGroupKey>) {
        self.groups = groups.into_iter().collect();
    }

    fn groups(&self) -> &BTreeSet<ConversationGroupKey> {
        &self.groups
    }
}

#[derive(Clone)]
pub(super) struct ListedSource {
    pub(super) summary: browsing::SharedSummary,
    pub(super) archived_natively: bool,
    pub(super) provisional: bool,
}

/// The sources of the last listing, found by conversation id through an index that
/// is built when somebody first asks, because most listings are never asked.
#[derive(Clone, Default)]
pub(super) struct ListedEntries(Arc<ListedEntriesData>);

#[derive(Clone, Default)]
struct ListedEntriesData {
    sources: Vec<ListedSource>,
    index: std::sync::OnceLock<HashMap<String, usize>>,
    has_provisional: bool,
    has_children: bool,
    published: std::sync::OnceLock<ListedEntries>,
}

impl std::ops::Deref for ListedEntries {
    type Target = [ListedSource];

    fn deref(&self) -> &Self::Target {
        &self.0.sources
    }
}

impl ListedEntries {
    pub(super) fn new(sources: Vec<ListedSource>) -> Self {
        #[cfg(test)]
        crate::local::LISTED_REBUILT
            .fetch_add(sources.len() as u64, std::sync::atomic::Ordering::Relaxed);
        let has_provisional = sources.iter().any(|source| source.provisional);
        let has_children = sources
            .iter()
            .any(|source| source.summary.parent_conversation_id.is_some());
        Self(Arc::new(ListedEntriesData {
            sources,
            has_provisional,
            has_children,
            index: Default::default(),
            published: Default::default(),
        }))
    }

    /// Position of the last source of each id.
    fn index(&self) -> &HashMap<String, usize> {
        self.0.index.get_or_init(|| {
            self.0
                .sources
                .iter()
                .enumerate()
                .map(|(position, source)| (source.summary.id.clone(), position))
                .collect()
        })
    }

    pub(super) fn get(&self, id: &str) -> Option<&ListedSource> {
        self.index()
            .get(id)
            .map(|position| &self.0.sources[*position])
    }

    #[cfg(test)]
    pub(super) fn contains_key(&self, id: &str) -> bool {
        self.index().contains_key(id)
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.index().len()
    }

    pub(super) fn has_provisional(&self) -> bool {
        self.0.has_provisional
    }

    fn has_children(&self) -> bool {
        self.0.has_children
    }

    pub(super) fn same_sources(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(super) fn without_provisional(&self) -> Self {
        if self.has_provisional() {
            self.0
                .published
                .get_or_init(|| {
                    Self::new(
                        self.iter()
                            .filter(|source| !source.provisional)
                            .cloned()
                            .collect(),
                    )
                })
                .clone()
        } else {
            self.clone()
        }
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &ListedSource> {
        self.index()
            .values()
            .map(|position| &self.0.sources[*position])
    }

    pub(super) fn values_mut(&mut self) -> impl Iterator<Item = &mut ListedSource> {
        let data = Arc::make_mut(&mut self.0);
        data.published.take();
        data.sources.iter_mut()
    }

    #[cfg(test)]
    pub(super) fn insert(&mut self, id: String, source: ListedSource) {
        let position = self.index().get(&id).copied();
        let data = Arc::make_mut(&mut self.0);
        match position {
            Some(position) => data.sources[position] = source,
            None => data.sources.push(source),
        }
        data.index.take();
        data.published.take();
        data.has_provisional = data.sources.iter().any(|source| source.provisional);
    }

    #[cfg(test)]
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

#[derive(Clone, Default)]
pub(super) struct ListedProjection {
    pub(super) entries: ListedEntries,
    pub(super) sources: Vec<runtime_source::RuntimeSourceKey>,
    pub(super) history_generation: u64,
}

pub(super) struct Page {
    pub(super) conversations: Vec<ListedConversation>,
    pub(super) groups: Vec<ConversationGroup>,
    pub(super) preferences: crate::config::ConversationBrowserPreferences,
    pub(super) runtime_ids: Vec<String>,
    pub(super) projects: Vec<ConversationProject>,
    pub(super) working_directory_projects: HashMap<String, Vec<crate::WorkingDirectoryProject>>,
}

pub(crate) fn unix_ms_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

const REMOTE_HOME_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const UNKNOWN_HOME_RETRY: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Default)]
pub(super) struct RemoteHomeRead {
    answer: std::sync::OnceLock<(std::time::Instant, Option<PathBuf>)>,
}

impl RemoteHomeRead {
    pub(super) fn resolve(
        &self,
        target: &velune_agent_runtime::execution::ExecutionTarget,
    ) -> Option<PathBuf> {
        self.answer
            .get_or_init(|| {
                let mut command = velune_process::command("printenv");
                command.arg("HOME");
                let result = target.probe_output_with_settings(
                    command,
                    None,
                    None,
                    &Default::default(),
                    &velune_agent_runtime::probe::ProbeBudget::new(REMOTE_HOME_TIMEOUT),
                );
                let home = result
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .map(|home| PathBuf::from(home.trim_end_matches(['\r', '\n'])))
                    .filter(|home| target.validate_path(home).is_ok());
                (std::time::Instant::now(), home)
            })
            .1
            .clone()
    }

    fn expired(&self) -> bool {
        self.answer.get().is_some_and(|(finished, home)| {
            home.is_none() && finished.elapsed() >= UNKNOWN_HOME_RETRY
        })
    }
}

impl CoreRuntime {
    pub(super) fn listed_sources(&self) -> std::cell::Ref<'_, ListedEntries> {
        let stale = self
            .last_listed
            .borrow()
            .sources
            .iter()
            .any(|source| !source.is_current(self));
        if stale {
            *self.last_listed.borrow_mut() = ListedProjection::default();
        }
        std::cell::Ref::map(self.last_listed.borrow(), |projection| &projection.entries)
    }

    pub(crate) fn shows_archived(&self) -> bool {
        self.browser_window.is_archived()
    }

    pub(super) fn natively_archived(&self) -> BTreeMap<String, browsing::HistoryArchive> {
        self.natively_archived_where(|_| true)
    }

    fn natively_archived_where(
        &self,
        included: impl Fn(&RuntimeInstance) -> bool,
    ) -> BTreeMap<String, browsing::HistoryArchive> {
        use velune_application_api::HistoryReadStage;
        let mut archived = BTreeMap::new();
        for runtime in self.runtime_instances.iter().filter(|runtime| {
            self.runtime_execution_enabled(runtime)
                && archives_natively(runtime)
                && included(runtime)
        }) {
            if self.cage_history_blocked(&runtime.id) {
                if let Some(archive) = self.archived_listing.borrow().get(&runtime.id)
                    && archive.source.is_current(self)
                {
                    archived.insert(runtime.id.clone(), archive.clone());
                }
                continue;
            }
            let source = self.list_source_key(runtime);
            match source.and_then(|source| {
                let summaries = if runtime.type_id == RuntimeKind::Cohub {
                    self.read_cohub_projects(runtime, true)?
                } else {
                    self.history_config(runtime).and_then(|config| {
                        if config.kind == velune_agent_runtime::version::RuntimeKind::Codex166 {
                            self.read_codex_projects(runtime, true)
                        } else {
                            Ok(browsing::shared_summaries(history::list_archived(
                                &config,
                                &runtime.id,
                            )?))
                        }
                    })?
                };
                Ok((source, summaries))
            }) {
                Ok((source, summaries)) if source.is_current(self) => {
                    self.observe_history_read(runtime, HistoryReadStage::Archive, None);
                    archived.insert(
                        runtime.id.clone(),
                        browsing::HistoryArchive { source, summaries },
                    );
                }
                Ok(_) => {
                    let failure = crate::Failure::new(
                        crate::FailureClass::Unavailable,
                        "运行时历史来源已改变，请刷新后重试",
                    )
                    .with_code("history_source_changed");
                    self.observe_history_read(
                        runtime,
                        HistoryReadStage::Archive,
                        Some(&failure.into()),
                    );
                }
                Err(error) => {
                    self.observe_history_read(runtime, HistoryReadStage::Archive, Some(&error));
                    if self.cage_history_blocked(&runtime.id)
                        && let Some(archive) = self.archived_listing.borrow().get(&runtime.id)
                        && archive.source.is_current(self)
                    {
                        archived.insert(runtime.id.clone(), archive.clone());
                    }
                }
            }
        }
        archived
    }

    pub(super) fn remote_home_read(
        &self,
        target: &velune_agent_runtime::execution::ExecutionTarget,
    ) -> Arc<RemoteHomeRead> {
        let mut homes = self.remote_homes.borrow_mut();
        let key = target.target_identity_key();
        if let Some(read) = homes.get(&key)
            && !read.expired()
        {
            return read.clone();
        }
        let read = Arc::<RemoteHomeRead>::default();
        let worker_read = read.clone();
        let target = target.clone();
        if std::thread::Builder::new()
            .name("velune-remote-home".into())
            .spawn(move || worker_read.resolve(&target))
            .is_err()
        {
            let _ = read.answer.set((std::time::Instant::now(), None));
        }
        homes.insert(key, read.clone());
        read
    }

    pub(super) fn user_home(&self, runtime: &RuntimeInstance) -> Option<PathBuf> {
        let (target, os_home) = self.runtime_location(runtime).ok()?;
        os_home.or_else(|| {
            if target.is_local() {
                return std::env::home_dir();
            }
            self.remote_home_read(&target).resolve(&target)
        })
    }

    pub(super) fn replace_organization(&mut self, next: crate::config::ConversationOrganization) {
        self.organization = next;
        self.marks_index.take();
    }

    pub(super) fn marks(&self, id: &str) -> Option<&ConversationMarks> {
        let index = self.marks_index.get_or_init(|| {
            let mut index = HashMap::with_capacity(self.organization.conversations.len());
            for (position, marks) in self.organization.conversations.iter().enumerate() {
                index
                    .entry(marks.conversation_id.clone())
                    .or_insert(position);
            }
            index
        });
        index
            .get(id)
            .map(|position| &self.organization.conversations[*position])
    }

    /// Names each read conversation that this listing shows as unread again, and why.
    fn note_superseded_reads(&self, previous: &ListedEntries, next: &ListedEntries) {
        if previous.same_sources(next) {
            return;
        }
        for source in next.iter() {
            let summary = &source.summary;
            let Some(marks) = self.marks(&summary.id) else {
                continue;
            };
            let (Some(seen), Some(listed)) =
                (marks.seen_activity_unix_ms, summary.updated_at_unix_ms)
            else {
                continue;
            };
            let Some(before) = previous.get(&summary.id) else {
                continue;
            };
            let was_read = before
                .summary
                .updated_at_unix_ms
                .is_some_and(|at| at <= seen);
            if marks.marked_unread || summary.read_state().is_some() || !was_read || listed <= seen
            {
                continue;
            }
            tracing::info!(target: "velune_application", event = "conversation_read_superseded",
                conversation_id = %summary.id, runtime_id = %summary.runtime_id, by = "directory_activity",
                seen_activity_unix_ms = seen, listed_activity_unix_ms = listed);
        }
    }

    /// A creation action Velune confirmed outranks what a native record suggests.
    pub(super) fn conversation_initiator(
        &self,
        summary: &ConversationSummary,
    ) -> Option<velune_conversation::ConversationInitiator> {
        self.marks(&summary.id)
            .and_then(|marks| marks.initiator)
            .or(summary.initiator)
    }

    pub(crate) fn record_new_conversation_initiator(
        &mut self,
        initiator: velune_conversation::ConversationInitiator,
    ) -> Result<(), RuntimeError> {
        if let ActiveState::Cohub(session) = &mut self.session.active_state
            && session.record_draft_initiator(initiator)
        {
            return Ok(());
        }
        let id = self
            .session
            .public_id()
            .ok_or_else(|| RuntimeError::invalid("新会话缺少标识"))?
            .to_owned();
        self.record_conversation_initiator(&id, initiator)
    }

    pub(super) fn record_conversation_initiator(
        &mut self,
        id: &str,
        initiator: velune_conversation::ConversationInitiator,
    ) -> Result<(), RuntimeError> {
        if self
            .marks(id)
            .is_some_and(|marks| marks.initiator == Some(initiator))
        {
            return Ok(());
        }
        let mut next = self.organization.clone();
        if let Some(marks) = next
            .conversations
            .iter_mut()
            .find(|marks| marks.conversation_id == id)
        {
            marks.initiator = Some(initiator);
        } else {
            next.conversations.push(ConversationMarks {
                conversation_id: id.into(),
                initiator: Some(initiator),
                ..Default::default()
            });
        }
        self.store_organization(next)
    }

    pub(super) fn locally_archived_ids(&self) -> BTreeSet<&str> {
        self.archived_conversation_ids().collect()
    }

    pub(super) fn archived_conversation_ids(&self) -> impl Iterator<Item = &str> {
        self.organization
            .conversations
            .iter()
            .filter(|marks| marks.archived_at_unix_ms.is_some())
            .map(|marks| marks.conversation_id.as_str())
    }

    pub(super) fn link_segment_ids(&self, marked: Option<&BTreeSet<&str>>) -> BTreeSet<&str> {
        self.conversation_links
            .iter()
            .filter(|link| marked.is_none_or(|ids| ids.contains(link.id.as_str())))
            .flat_map(|link| &link.segments)
            .map(|segment| segment.native_conversation_id.as_str())
            .collect()
    }

    pub(super) fn native_segment(&self, summary: &ConversationSummary) -> (String, String) {
        let (runtime, id) = self.native_segment_address(summary);
        let native = id
            .strip_prefix(runtime)
            .and_then(|id| id.strip_prefix(':'))
            .unwrap_or(id);
        (runtime.to_owned(), native.to_owned())
    }

    fn native_segment_address<'a>(
        &'a self,
        summary: &'a ConversationSummary,
    ) -> (&'a str, &'a str) {
        let segment = self
            .conversation_links
            .iter()
            .find(|link| link.id == summary.id)
            .and_then(|link| link.segments.last());
        segment.map_or(
            (summary.runtime_id.as_str(), summary.id.as_str()),
            |segment| {
                (
                    segment.runtime_instance_id.as_str(),
                    segment.native_conversation_id.as_str(),
                )
            },
        )
    }

    pub(crate) fn load_more_conversations(
        &mut self,
        group: ConversationGroupKey,
    ) -> Result<crate::ConfigurationSnapshot, RuntimeError> {
        self.add_conversation_page(group)?;
        Ok(self.cached_list())
    }

    pub(crate) fn add_conversation_page(
        &mut self,
        group: ConversationGroupKey,
    ) -> Result<ConversationGroupKey, RuntimeError> {
        let group = match group {
            ConversationGroupKey::Runtime { runtime_id } => {
                let runtime_id = match self.resolve_runtime_address(&runtime_id) {
                    super::runtime_address::RuntimeAddress::Configured(configured) => {
                        configured.instance().id.clone()
                    }
                    super::runtime_address::RuntimeAddress::CohubAgent(agent) => {
                        agent.require_available()?.account.instance().id.clone()
                    }
                    super::runtime_address::RuntimeAddress::Unknown(id) => {
                        return Err(super::browsing::unknown_runtime_instance(id));
                    }
                };
                ConversationGroupKey::Runtime { runtime_id }
            }
            other => other,
        };
        self.browser_window.load_more(group.clone());
        Ok(group)
    }

    pub(crate) fn show_archived(&mut self, archived: bool) {
        self.browser_window.show_archived(archived);
    }

    #[cfg(test)]
    pub(crate) fn show_archived_conversations(
        &mut self,
        archived: bool,
    ) -> Result<crate::ConfigurationSnapshot, RuntimeError> {
        self.show_archived(archived);
        self.list()
    }

    pub(super) fn release_collapsed_browser_capacity(&self, group: &ConversationGroupKey) {
        self.browser_window.release_initial_capacity(group);
    }

    pub(super) fn reset_browser_allocation(&self) {
        self.browser_window.reset_initial_capacity();
    }

    pub(super) fn reset_browser_pages(&mut self) {
        self.browser_window.reset_pages();
    }
}

#[cfg(all(test, unix))]
mod pagination_tests;
