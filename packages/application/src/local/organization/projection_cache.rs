use super::*;
use std::cell::OnceCell;

/// Conversation id to position in `organization.conversations`, built on first use.
/// Taking it marks the organization as replaced, which the listing rows follow.
#[derive(Default)]
pub(in crate::local) struct MarksIndex {
    index: OnceCell<HashMap<String, usize>>,
    revision: u64,
}

impl MarksIndex {
    pub(super) fn get_or_init(
        &self,
        build: impl FnOnce() -> HashMap<String, usize>,
    ) -> &HashMap<String, usize> {
        self.index.get_or_init(build)
    }

    pub(in crate::local) fn take(&mut self) {
        self.index.take();
        self.revision += 1;
    }
}

/// Everything besides a conversation's own summary that its listing row derives from.
/// The rows stay valid while the basis compares equal.
#[derive(PartialEq)]
pub(super) struct ProjectionBasis {
    organization: u64,
    pins: Vec<Arc<BTreeSet<String>>>,
    native_projects: u64,
    native_current: Vec<(String, bool, bool)>,
    links: Vec<crate::config::ConversationLink>,
    runtimes: Vec<(String, RuntimeKind, bool)>,
    /// The authority and revision of the project library the rows were resolved against.
    library: u64,
    /// Advances whenever a session's observed location is stored.
    observations: u64,
}

/// The facts of one listed conversation that depend on the organization, the
/// projects and the places, so that a request does not derive them again.
pub(super) struct ProjectedRow {
    pub(super) title: Box<str>,
    pub(super) initiator: Option<velune_conversation::ConversationInitiator>,
    pub(super) project: Option<String>,
    pub(super) positions: Option<velune_application_api::ConversationPositions>,
    pub(super) pinned: bool,
    pub(super) unread: bool,
    pub(super) archived: bool,
    pub(super) moved: bool,
    /// The linked worktree and its branch, as observed when the session was seen.
    pub(super) worktree_label: Option<Box<str>>,
    pub(super) worktree_branch: Option<Box<str>>,
    summary: Option<browsing::SummaryIdentity>,
    archived_natively: bool,
    /// Lowercase title, project path and name, and working directory.
    haystack: OnceCell<[Option<String>; 4]>,
}

impl ProjectedRow {
    pub(super) fn new(
        source: &ListedSource,
        title: &str,
        initiator: Option<velune_conversation::ConversationInitiator>,
        project: Option<String>,
        worktree: (Option<String>, Option<String>),
        positions: Option<velune_application_api::ConversationPositions>,
        flags: [bool; 4],
    ) -> Self {
        let [pinned, unread, archived, moved] = flags;
        Self {
            title: title.into(),
            initiator,
            project,
            positions,
            pinned,
            unread,
            archived,
            moved,
            worktree_label: worktree.0.map(Into::into),
            worktree_branch: worktree.1.map(Into::into),
            summary: source.summary.identity(),
            archived_natively: source.archived_natively,
            haystack: OnceCell::new(),
        }
    }

    fn describes(&self, source: &ListedSource) -> bool {
        self.archived_natively == source.archived_natively
            && self
                .summary
                .as_ref()
                .is_some_and(|summary| summary.matches(&source.summary))
    }

    /// The lowercase texts a search matches: title, project path, project name and
    /// working directory.
    pub(super) fn haystack(
        &self,
        build: impl FnOnce() -> [Option<String>; 4],
    ) -> &[Option<String>; 4] {
        self.haystack.get_or_init(build)
    }
}

/// Rows of the listed conversations, keyed by id. A row is derived once per summary
/// and projection basis, and a request only derives the rows that are missing.
#[derive(Default)]
pub(in crate::local) struct ProjectionCache {
    basis: Option<ProjectionBasis>,
    prepared: Option<ListedEntries>,
    rows: Vec<ProjectedRow>,
    slots: HashMap<String, usize>,
    /// The slots of the previous request in its order. Listings repeat, so the
    /// slot at a source's position is usually the one, and needs no lookup by id.
    guesses: Vec<usize>,
    next_guesses: Vec<usize>,
}

impl ProjectionCache {
    /// Keeps the rows only while their basis is as it was.
    pub(super) fn validate(&mut self, basis: ProjectionBasis) {
        if self.basis.as_ref() != Some(&basis) {
            self.rows.clear();
            self.prepared = None;
            self.slots.clear();
            self.guesses.clear();
            self.basis = Some(basis);
        }
    }

    /// The slot of the row of `source`, derived by `project` when it is missing or
    /// describes another summary.
    pub(super) fn slot(
        &mut self,
        source: &ListedSource,
        project: impl FnOnce() -> ProjectedRow,
    ) -> usize {
        let position = self.next_guesses.len();
        let slot = self.find_slot(position, source, project);
        self.next_guesses.push(slot);
        slot
    }

    /// Ends a request, so that the next one guesses from its slots.
    /// A short listing, such as the archive view, does not displace the guesses of
    /// the long one.
    pub(super) fn finish_request(&mut self) {
        if self.next_guesses.len() * 2 >= self.guesses.len() {
            self.guesses = std::mem::take(&mut self.next_guesses);
        } else {
            self.next_guesses.clear();
        }
    }

    fn find_slot(
        &mut self,
        position: usize,
        source: &ListedSource,
        project: impl FnOnce() -> ProjectedRow,
    ) -> usize {
        if let Some(&guess) = self.guesses.get(position)
            && self.rows[guess].describes(source)
        {
            return guess;
        }
        match self.slots.get(source.summary.id.as_str()) {
            Some(&slot) if self.rows[slot].describes(source) => slot,
            Some(&slot) => {
                self.rows[slot] = project();
                slot
            }
            None => {
                self.rows.push(project());
                self.slots
                    .insert(source.summary.id.clone(), self.rows.len() - 1);
                self.rows.len() - 1
            }
        }
    }

    pub(super) fn prepared_for(&self, sources: &ListedEntries) -> bool {
        self.prepared
            .as_ref()
            .is_some_and(|prepared| sources.same_sources(prepared))
    }

    pub(super) fn remember_prepared(&mut self, sources: ListedEntries) {
        self.prepared = Some(sources);
    }

    pub(super) fn warm(
        &mut self,
        position: usize,
        source: &ListedSource,
        project: impl FnOnce() -> ProjectedRow,
    ) -> &ProjectedRow {
        let slot = self.find_slot(position, source, project);
        &self.rows[slot]
    }

    pub(super) fn row(&self, slot: usize) -> &ProjectedRow {
        &self.rows[slot]
    }
}

impl CoreRuntime {
    pub(super) fn projection_basis(&self) -> ProjectionBasis {
        ProjectionBasis {
            organization: self.marks_index.revision,
            pins: self
                .history_listings
                .borrow()
                .values()
                .filter(|listing| !listing.pins.is_empty())
                .map(|listing| listing.pins.clone())
                .collect(),
            native_projects: self.native_projects_revision.get(),
            native_current: self
                .native_projects
                .borrow()
                .iter()
                .map(|(id, native)| {
                    let (current, matching) = native.currency(self);
                    (id.clone(), current, matching)
                })
                .collect(),
            links: self.conversation_links.clone(),
            runtimes: self
                .runtime_instances
                .iter()
                .map(|runtime| {
                    (
                        runtime.id.clone(),
                        runtime.type_id,
                        self.runtime_execution_enabled(runtime),
                    )
                })
                .collect(),
            library: self.project_library().revision,
            observations: self.project_locations.borrow().revision(),
        }
    }
}
