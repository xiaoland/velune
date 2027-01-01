use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, uniffi::Record,
)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSite {
    pub host_id: String,
    pub filesystem: String,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, uniffi::Record,
)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSessionAddress {
    pub host_id: String,
    pub runtime_id: String,
    pub conversation_id: String,
}

/// A stable identity plus the position observed by the client before a drag.
/// Missing positions are rows still following the automatic sort.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationOrderItem {
    pub session: ProjectSessionAddress,
    pub previous_position: Option<u32>,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, uniffi::Record,
)]
#[serde(rename_all = "camelCase")]
pub struct NativeProjectLocation {
    pub host_id: String,
    pub runtime_id: String,
    pub account_id: String,
    pub space_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ProjectLocation {
    Directory {
        site: ProjectSite,
        path: String,
        canonical_path: String,
    },
    Native {
        space: NativeProjectLocation,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProjectClue {
    pub adapter: String,
    pub key: String,
    /// The namespace of a clue that is only meaningful on one filesystem.
    pub site: Option<ProjectSite>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct UserProject {
    pub id: String,
    pub name: String,
    pub former_names: Vec<String>,
    /// Earlier compatible locations are preferred for a new session.
    pub locations: Vec<ProjectLocation>,
    pub match_clues: bool,
    pub clues: Vec<ProjectClue>,
    pub last_used_unix_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ProjectOverride {
    Assign { project_id: String },
    Unassigned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSessionOverride {
    pub session: ProjectSessionAddress,
    pub selection: ProjectOverride,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProjectLibrary {
    pub revision: u64,
    pub projects: Vec<UserProject>,
    pub overrides: Vec<ProjectSessionOverride>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ProjectLocationInput {
    Directory {
        runtime_id: String,
        path: String,
    },
    CohubSpace {
        runtime_id: String,
        space_id: String,
    },
    EnvironmentDirectory {
        environment_id: String,
        path: String,
    },
    EnvironmentSpace {
        environment_id: String,
        space_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmedProjectLocation {
    pub location: ProjectLocation,
    pub clues: Vec<ProjectClue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ProjectLibraryEdit {
    Create {
        name: String,
        location: Option<ConfirmedProjectLocation>,
        match_clues: bool,
    },
    AdoptSuggestion {
        name: String,
        clue: ProjectClue,
        /// Empty to adopt the current observed locations for this suggestion.
        locations: Vec<ConfirmedProjectLocation>,
    },
    Edit {
        project_id: String,
        name: String,
        locations: Vec<ConfirmedProjectLocation>,
        match_clues: bool,
    },
    Delete {
        project_id: String,
    },
    Move {
        session: ProjectSessionAddress,
        selection: Option<ProjectOverride>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ProjectLibraryOperation {
    Read,
    ReadSuggestions,
    Edit {
        revision: u64,
        edit: ProjectLibraryEdit,
    },
    ConfirmLocation {
        input: ProjectLocationInput,
    },
    BrowseFolders {
        environment_id: String,
        path: Option<String>,
    },
    ReadChanges,
    MergeChanges {
        state: String,
    },
    /// Only rearrange the supplied rows, preserving hidden and unloaded neighbours.
    /// An empty order explicitly returns this group to automatic sorting.
    SetConversationOrder {
        group: crate::ConversationGroupKey,
        ordered: Vec<ConversationOrderItem>,
    },
    MoveSessions {
        revision: u64,
        sessions: Vec<ProjectSessionAddress>,
        selection: Option<ProjectOverride>,
    },
    ResolveLocation {
        project_id: String,
        runtime_id: String,
        revision: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ProjectLibraryResult {
    Library {
        library: ProjectLibrary,
        selected_project_id: Option<String>,
    },
    Suggestions {
        suggestions: Vec<ProjectSuggestion>,
    },
    ConfirmedLocation {
        location: ConfirmedProjectLocation,
    },
    Folders {
        path: String,
        parent: Option<String>,
        children: Vec<String>,
    },
    Changes {
        state: String,
        changed: bool,
    },
    LaunchLocation {
        location: ProjectLaunchLocation,
    },
}

impl ProjectLibrary {
    pub fn projects_by_recency(&self) -> Vec<&UserProject> {
        let mut projects: Vec<_> = self.projects.iter().collect();
        projects.sort_by(|left, right| {
            right
                .last_used_unix_ms
                .cmp(&left.last_used_unix_ms)
                .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
                .then_with(|| left.id.cmp(&right.id))
        });
        projects
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedProjectLocation {
    pub location: ProjectLocation,
    pub clues: Vec<ProjectClue>,
    pub checkout_root: Option<String>,
    pub worktree_label: Option<String>,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ProjectMembershipReason {
    Manual,
    Directory { site: ProjectSite, path: String },
    NativeSpace { space_id: String },
    SameSource { adapter: String, key: String },
    Ambiguous,
    NoMatch,
    UnknownLocation,
    UnassignedByUser,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMembership {
    pub project_id: Option<String>,
    pub reason: ProjectMembershipReason,
}

impl ProjectMembership {
    fn new(project_id: Option<&str>, reason: ProjectMembershipReason) -> Self {
        Self {
            project_id: project_id.map(str::to_owned),
            reason,
        }
    }
}

#[derive(Default)]
struct Roots {
    value: Option<(Option<String>, String)>,
    children: BTreeMap<String, Roots>,
}

/// The host has already resolved symlinks and filesystem-specific path rules.
/// Reject unresolved parent components rather than changing their meaning.
fn path_components(path: &str) -> Option<impl Iterator<Item = &str>> {
    if !path.starts_with('/') || path.contains('\0') {
        return None;
    }
    let parts = path.split('/').filter(|part| !matches!(*part, "" | "."));
    if parts.clone().any(|part| part == "..") {
        return None;
    }
    Some(parts)
}

impl Roots {
    fn insert(&mut self, path: &str, id: &str) -> Result<(), ProjectLibraryError> {
        let parts = path_components(path).ok_or(ProjectLibraryError::InvalidDirectory)?;
        let mut current = self;
        for part in parts {
            current = current.children.entry(part.to_owned()).or_default();
        }
        let (owner, _) = current
            .value
            .get_or_insert_with(|| (Some(id.to_owned()), path.to_owned()));
        if owner.as_deref() != Some(id) {
            *owner = None;
        }
        Ok(())
    }

    fn deepest(&self, path: &str) -> Option<&(Option<String>, String)> {
        let mut current = self;
        let mut found = current.value.as_ref();
        for part in path_components(path)? {
            let Some(next) = current.children.get(part) else {
                break;
            };
            current = next;
            found = current.value.as_ref().or(found);
        }
        found
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectLibraryError {
    InvalidProject,
    DuplicateId,
    InvalidDirectory,
    InvalidNativeLocation,
    InvalidClue,
    InvalidOverride,
}

pub struct ProjectMembershipIndex {
    roots: BTreeMap<ProjectSite, Roots>,
    spaces: BTreeMap<NativeProjectLocation, Option<String>>,
    clues: BTreeMap<ProjectClue, Option<String>>,
    overrides: BTreeMap<ProjectSessionAddress, ProjectOverride>,
}

impl ProjectMembershipIndex {
    pub fn new(library: &ProjectLibrary) -> Result<Self, ProjectLibraryError> {
        let mut index = Self {
            roots: BTreeMap::new(),
            spaces: BTreeMap::new(),
            clues: BTreeMap::new(),
            overrides: BTreeMap::new(),
        };
        let mut ids = BTreeSet::new();
        for project in &library.projects {
            if project.id.trim().is_empty() || project.name.trim().is_empty() {
                return Err(ProjectLibraryError::InvalidProject);
            }
            if !ids.insert(project.id.as_str()) {
                return Err(ProjectLibraryError::DuplicateId);
            }
            for location in &project.locations {
                match location {
                    ProjectLocation::Directory {
                        site,
                        path,
                        canonical_path,
                        ..
                    } => {
                        if site.host_id.is_empty()
                            || site.filesystem.is_empty()
                            || !path.starts_with('/')
                            || path.contains('\0')
                        {
                            return Err(ProjectLibraryError::InvalidDirectory);
                        }
                        index
                            .roots
                            .entry(site.clone())
                            .or_default()
                            .insert(canonical_path, &project.id)?;
                    }
                    ProjectLocation::Native { space } => {
                        if [
                            &space.host_id,
                            &space.runtime_id,
                            &space.account_id,
                            &space.space_id,
                        ]
                        .iter()
                        .any(|value| value.trim().is_empty() || value.contains('\0'))
                        {
                            return Err(ProjectLibraryError::InvalidNativeLocation);
                        }
                        let owner = index
                            .spaces
                            .entry(space.clone())
                            .or_insert_with(|| Some(project.id.clone()));
                        if owner.as_deref() != Some(&project.id) {
                            *owner = None;
                        }
                    }
                }
            }
            if project.match_clues {
                for clue in &project.clues {
                    if clue.adapter.is_empty() || clue.key.is_empty() || clue.key.contains('\0') {
                        return Err(ProjectLibraryError::InvalidClue);
                    }
                    let id = index
                        .clues
                        .entry(clue.clone())
                        .or_insert_with(|| Some(project.id.clone()));
                    if id.as_deref() != Some(&project.id) {
                        *id = None;
                    }
                }
            }
        }
        for entry in &library.overrides {
            if [
                &entry.session.host_id,
                &entry.session.runtime_id,
                &entry.session.conversation_id,
            ]
            .iter()
            .any(|value| value.trim().is_empty() || value.contains('\0'))
            {
                return Err(ProjectLibraryError::InvalidOverride);
            }
            if let ProjectOverride::Assign { project_id } = &entry.selection
                && !ids.contains(project_id.as_str())
            {
                return Err(ProjectLibraryError::InvalidOverride);
            }
            if index
                .overrides
                .insert(entry.session.clone(), entry.selection.clone())
                .is_some()
            {
                return Err(ProjectLibraryError::InvalidOverride);
            }
        }
        Ok(index)
    }

    pub fn resolve(
        &self,
        session: &ProjectSessionAddress,
        observation: Option<&ObservedProjectLocation>,
    ) -> ProjectMembership {
        use ProjectMembershipReason as Reason;
        if let Some(selection) = self.overrides.get(session) {
            return match selection {
                ProjectOverride::Assign { project_id } => {
                    ProjectMembership::new(Some(project_id), Reason::Manual)
                }
                ProjectOverride::Unassigned => {
                    ProjectMembership::new(None, Reason::UnassignedByUser)
                }
            };
        }
        let Some(observation) = observation else {
            return ProjectMembership::new(None, Reason::UnknownLocation);
        };
        match &observation.location {
            ProjectLocation::Directory {
                site,
                canonical_path,
                ..
            } => {
                if site.host_id != session.host_id {
                    return ProjectMembership::new(None, Reason::UnknownLocation);
                }
                if let Some((id, path)) = self
                    .roots
                    .get(site)
                    .and_then(|roots| roots.deepest(canonical_path))
                {
                    let Some(id) = id else {
                        return ProjectMembership::new(None, Reason::Ambiguous);
                    };
                    return ProjectMembership::new(
                        Some(id),
                        Reason::Directory {
                            site: site.clone(),
                            path: path.clone(),
                        },
                    );
                }
            }
            ProjectLocation::Native { space } => {
                if space.host_id != session.host_id || space.runtime_id != session.runtime_id {
                    return ProjectMembership::new(None, Reason::UnknownLocation);
                }
                if let Some(id) = self.spaces.get(space) {
                    let Some(id) = id else {
                        return ProjectMembership::new(None, Reason::Ambiguous);
                    };
                    return ProjectMembership::new(
                        Some(id),
                        Reason::NativeSpace {
                            space_id: space.space_id.clone(),
                        },
                    );
                }
            }
        }
        let mut matched: Option<(&str, &ProjectClue)> = None;
        for clue in &observation.clues {
            match self.clues.get(clue) {
                None => continue,
                Some(Some(id)) if matched.is_none_or(|(prior, _)| prior == id.as_str()) => {
                    matched.get_or_insert((id, clue));
                }
                Some(_) => return ProjectMembership::new(None, Reason::Ambiguous),
            }
        }
        match matched {
            Some((project, clue)) => ProjectMembership::new(
                Some(project),
                Reason::SameSource {
                    adapter: clue.adapter.clone(),
                    key: clue.key.clone(),
                },
            ),
            None => ProjectMembership::new(None, Reason::NoMatch),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ProjectLaunchLocation {
    Directory { path: String },
    NativeSpace { space_id: String },
    MissingLocation,
}

pub fn project_launch_location(
    project: &UserProject,
    site: &ProjectSite,
    runtime_id: &str,
    native_account_id: Option<&str>,
) -> ProjectLaunchLocation {
    for location in &project.locations {
        match location {
            ProjectLocation::Directory {
                site: root, path, ..
            } if native_account_id.is_none() && root == site => {
                return ProjectLaunchLocation::Directory { path: path.clone() };
            }
            ProjectLocation::Native { space }
                if space.host_id == site.host_id
                    && space.runtime_id == runtime_id
                    && Some(space.account_id.as_str()) == native_account_id =>
            {
                return ProjectLaunchLocation::NativeSpace {
                    space_id: space.space_id.clone(),
                };
            }
            _ => {}
        }
    }
    ProjectLaunchLocation::MissingLocation
}

mod suggestions;
#[cfg(test)]
mod tests;
pub use suggestions::*;
