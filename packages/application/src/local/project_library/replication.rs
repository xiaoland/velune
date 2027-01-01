use super::{UNBOUND_HOST, bind_local, bind_location};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};
use velune_application_api::{
    ConversationGroupKey, NativeProjectLocation, ProjectClue, ProjectLibrary, ProjectLocation,
    ProjectOverride, ProjectSessionAddress, ProjectSessionOverride, ProjectSite, UserProject,
};

type Clock = BTreeMap<String, u64>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Version {
    // Time orders concurrent writes only. A write supersedes everything it has seen.
    unix_ms: i64,
    writer: String,
    clock: Clock,
}

struct Write<'a> {
    unix_ms: i64,
    writer: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Candidate<T> {
    version: Version,
    value: T,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Field<T> {
    // Keep the other concurrent writes: a third device can know about only one of them.
    winner: Candidate<T>,
    concurrent: Vec<Candidate<T>>,
}

impl<T: Ord + Clone> Field<T> {
    fn new(value: T, version: &Version) -> Self {
        Self {
            winner: Candidate {
                version: version.clone(),
                value,
            },
            concurrent: Vec::new(),
        }
    }

    fn value(&self) -> &T {
        &self.winner.value
    }

    fn candidates(&self) -> impl Iterator<Item = &Candidate<T>> {
        std::iter::once(&self.winner).chain(&self.concurrent)
    }

    fn set(&mut self, value: T, write: &Write<'_>) {
        if self.value() == &value {
            return;
        }
        let mut clock = Clock::new();
        for candidate in self.candidates() {
            for (writer, counter) in &candidate.version.clock {
                let stored = clock.entry(writer.clone()).or_default();
                *stored = (*stored).max(*counter);
            }
        }
        let next = clock.entry(write.writer.to_owned()).or_default();
        *next = next.saturating_add(1);
        *self = Self::new(
            value,
            &Version {
                unix_ms: write.unix_ms,
                writer: write.writer.into(),
                clock,
            },
        );
    }

    fn merge(&mut self, incoming: Self) {
        let mut candidates = std::mem::take(&mut self.concurrent);
        candidates.extend(incoming.concurrent);
        candidates.push(std::mem::replace(&mut self.winner, incoming.winner));
        // The incoming winner stays in self as a non-empty fallback while sorting.
        candidates.push(self.winner.clone());
        candidates.sort_unstable();
        candidates.dedup();

        let surviving: Vec<_> = candidates
            .iter()
            .map(|candidate| {
                !candidates.iter().any(|other| {
                    let prior = &candidate.version.clock;
                    let later = &other.version.clock;
                    if prior == later {
                        // Old files can contain different values under the same revision.
                        return other > candidate;
                    }
                    prior.iter().all(|(writer, counter)| {
                        later.get(writer).is_some_and(|next| next >= counter)
                    })
                })
            })
            .collect();
        self.concurrent = candidates
            .into_iter()
            .zip(surviving)
            .filter_map(|(candidate, keep)| keep.then_some(candidate))
            .collect();
        if let Some(winner) = self.concurrent.pop() {
            self.winner = winner;
        }
    }
}

fn merge_fields<K: Ord, T: Ord + Clone>(
    local: &mut BTreeMap<K, Field<T>>,
    incoming: BTreeMap<K, Field<T>>,
) {
    for (key, field) in incoming {
        match local.entry(key) {
            std::collections::btree_map::Entry::Occupied(mut entry) => entry.get_mut().merge(field),
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(field);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum FolderKey {
    Directory(ProjectSite, String),
    Native(NativeProjectLocation),
}

impl FolderKey {
    fn of(location: &ProjectLocation) -> Self {
        match location {
            ProjectLocation::Directory {
                site,
                canonical_path,
                ..
            } => Self::Directory(site.clone(), canonical_path.clone()),
            ProjectLocation::Native { space } => Self::Native(space.clone()),
        }
    }

    fn bind(&mut self, id: &str) {
        match self {
            Self::Directory(site, _) => bind_local(&mut site.host_id, id),
            Self::Native(space) => bind_local(&mut space.host_id, id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Folder {
    position: usize,
    location: ProjectLocation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Project {
    deleted: bool,
    name: Field<String>,
    match_clues: Field<bool>,
    former_names: BTreeSet<String>,
    last_used_unix_ms: Option<i64>,
    #[serde(with = "entries")]
    folders: BTreeMap<FolderKey, Field<Option<Folder>>>,
    #[serde(with = "entries")]
    clues: BTreeMap<ProjectClue, Field<bool>>,
}

impl Project {
    fn new(project: &UserProject, version: &Version) -> Self {
        Self {
            deleted: false,
            name: Field::new(project.name.clone(), version),
            match_clues: Field::new(project.match_clues, version),
            former_names: project.former_names.iter().cloned().collect(),
            last_used_unix_ms: project.last_used_unix_ms,
            folders: project
                .locations
                .iter()
                .enumerate()
                .map(|(position, location)| {
                    (
                        FolderKey::of(location),
                        Field::new(
                            Some(Folder {
                                position,
                                location: location.clone(),
                            }),
                            version,
                        ),
                    )
                })
                .collect(),
            clues: project
                .clues
                .iter()
                .cloned()
                .map(|clue| (clue, Field::new(true, version)))
                .collect(),
        }
    }

    fn update(&mut self, project: &UserProject, write: &Write<'_>) {
        self.name.set(project.name.clone(), write);
        self.match_clues.set(project.match_clues, write);
        self.former_names
            .extend(project.former_names.iter().cloned());
        self.last_used_unix_ms = self.last_used_unix_ms.max(project.last_used_unix_ms);

        let mut next_position = self
            .folders
            .values()
            .filter_map(|field| field.value().as_ref())
            .map(|folder| folder.position)
            .max()
            .map_or(0, |position| position.saturating_add(1));
        let mut locations: BTreeMap<_, _> = project
            .locations
            .iter()
            .map(|location| (FolderKey::of(location), location))
            .collect();
        for (key, field) in &mut self.folders {
            let next = locations.remove(key).map(|location| {
                let position = field.value().as_ref().map_or_else(
                    || {
                        let position = next_position;
                        next_position = next_position.saturating_add(1);
                        position
                    },
                    |folder| folder.position,
                );
                Folder {
                    position,
                    location: location.clone(),
                }
            });
            field.set(next, write);
        }
        // Walk the requested order for new folders so the first compatible folder remains the default.
        let version = write.first_version();
        for location in &project.locations {
            let key = FolderKey::of(location);
            if locations.remove(&key).is_some() {
                let folder = Folder {
                    position: next_position,
                    location: location.clone(),
                };
                self.folders.insert(key, Field::new(Some(folder), &version));
                next_position = next_position.saturating_add(1);
            }
        }

        let mut clues: BTreeSet<_> = project.clues.iter().cloned().collect();
        for (clue, field) in &mut self.clues {
            field.set(clues.remove(clue), write);
        }
        self.clues.extend(
            clues
                .into_iter()
                .map(|clue| (clue, Field::new(true, &version))),
        );
    }

    fn merge(&mut self, incoming: Self) {
        self.deleted |= incoming.deleted;
        self.name.merge(incoming.name);
        self.match_clues.merge(incoming.match_clues);
        self.former_names.extend(incoming.former_names);
        self.last_used_unix_ms = self.last_used_unix_ms.max(incoming.last_used_unix_ms);
        merge_fields(&mut self.folders, incoming.folders);
        merge_fields(&mut self.clues, incoming.clues);
    }

    fn view(&self, id: String) -> UserProject {
        let mut folders: Vec<_> = self
            .folders
            .values()
            .filter_map(|field| field.value().as_ref())
            .collect();
        folders.sort_by_key(|folder| folder.position);
        UserProject {
            id,
            name: self.name.value().clone(),
            former_names: self
                .former_names
                .iter()
                .filter(|name| *name != self.name.value())
                .cloned()
                .collect(),
            locations: folders
                .into_iter()
                .map(|folder| folder.location.clone())
                .collect(),
            match_clues: *self.match_clues.value(),
            clues: self
                .clues
                .iter()
                .filter(|(_, field)| *field.value())
                .map(|(clue, _)| clue.clone())
                .collect(),
            last_used_unix_ms: self.last_used_unix_ms,
        }
    }

    fn bind(&mut self, id: &str) {
        let folders = std::mem::take(&mut self.folders);
        for (mut key, mut field) in folders {
            key.bind(id);
            for candidate in std::iter::once(&mut field.winner).chain(&mut field.concurrent) {
                if let Some(folder) = candidate.value.as_mut() {
                    bind_location(&mut folder.location, id);
                }
            }
            merge_fields(&mut self.folders, BTreeMap::from([(key, field)]));
        }
        let clues = std::mem::take(&mut self.clues);
        for (mut clue, field) in clues {
            if let Some(site) = &mut clue.site {
                bind_local(&mut site.host_id, id);
            }
            merge_fields(&mut self.clues, BTreeMap::from([(clue, field)]));
        }
    }
}

impl Write<'_> {
    fn first_version(&self) -> Version {
        Version {
            clock: Clock::from([(self.writer.into(), 1)]),
            unix_ms: self.unix_ms,
            writer: self.writer.to_owned(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ProjectDocument {
    projects: BTreeMap<String, Project>,
    #[serde(with = "entries")]
    moves: BTreeMap<ProjectSessionAddress, Field<Option<ProjectOverride>>>,
    // One register per group. Clearing keeps an empty register so a reconnect
    // cannot resurrect the old order.
    #[serde(default, with = "entries", skip_serializing_if = "BTreeMap::is_empty")]
    orders: BTreeMap<ConversationGroupKey, Field<Vec<ProjectSessionAddress>>>,
}

impl ProjectDocument {
    pub(super) fn import(library: &ProjectLibrary, origin: String) -> Self {
        let version = Version {
            clock: Clock::from([(origin.clone(), library.revision.saturating_add(1))]),
            unix_ms: library.revision.try_into().unwrap_or(i64::MAX),
            writer: origin,
        };
        Self {
            projects: library
                .projects
                .iter()
                .map(|project| (project.id.clone(), Project::new(project, &version)))
                .collect(),
            orders: BTreeMap::new(),
            moves: library
                .overrides
                .iter()
                .map(|entry| {
                    (
                        entry.session.clone(),
                        Field::new(Some(entry.selection.clone()), &version),
                    )
                })
                .collect(),
        }
    }

    pub(super) fn apply(&mut self, edit: &ProjectLibrary, writer: &str, unix_ms: i64) {
        let write = Write { unix_ms, writer };
        let version = write.first_version();
        let mut projects: BTreeMap<_, _> = edit
            .projects
            .iter()
            .map(|project| (project.id.as_str(), project))
            .collect();
        for (id, record) in &mut self.projects {
            if record.deleted {
                continue;
            }
            if let Some(project) = projects.remove(id.as_str()) {
                record.update(project, &write);
            } else {
                record.deleted = true;
            }
        }
        for (id, project) in projects {
            self.projects
                .entry(id.to_owned())
                .or_insert_with(|| Project::new(project, &version));
        }

        let mut moves: BTreeMap<_, _> = edit
            .overrides
            .iter()
            .map(|entry| (&entry.session, &entry.selection))
            .collect();
        for (session, field) in &mut self.moves {
            let selection = moves.remove(session).cloned();
            // Project deletion hides old assignments. An unrelated edit must not rewrite them.
            let hidden = matches!(field.value(), Some(ProjectOverride::Assign { project_id })
                if self.projects.get(project_id).is_some_and(|project| project.deleted));
            if selection.is_some() || !hidden {
                field.set(selection, &write);
            }
        }
        self.moves
            .extend(moves.into_iter().map(|(session, selection)| {
                (
                    session.clone(),
                    Field::new(Some(selection.clone()), &version),
                )
            }));
    }

    pub(super) fn merge(&mut self, incoming: Self) {
        for (id, entry) in incoming.projects {
            match self.projects.entry(id) {
                std::collections::btree_map::Entry::Occupied(mut local) => {
                    local.get_mut().merge(entry)
                }
                std::collections::btree_map::Entry::Vacant(local) => {
                    local.insert(entry);
                }
            }
        }
        merge_fields(&mut self.moves, incoming.moves);
        merge_fields(&mut self.orders, incoming.orders);
    }

    pub(super) fn orders(
        &self,
    ) -> impl Iterator<Item = (&ConversationGroupKey, &[ProjectSessionAddress])> {
        self.orders
            .iter()
            .map(|(key, value)| (key, value.value().as_slice()))
    }

    pub(super) fn order(&self, key: &ConversationGroupKey) -> &[ProjectSessionAddress] {
        self.orders
            .get(key)
            .map_or(&[], |value| value.value().as_slice())
    }

    pub(super) fn set_order(
        &mut self,
        group: ConversationGroupKey,
        sessions: Vec<ProjectSessionAddress>,
        writer: &str,
        unix_ms: i64,
    ) {
        let write = Write { unix_ms, writer };
        match self.orders.entry(group) {
            std::collections::btree_map::Entry::Occupied(mut field) => {
                field.get_mut().set(sessions, &write)
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(Field::new(sessions, &write.first_version()));
            }
        }
    }

    pub(super) fn view(&self, revision: u64) -> ProjectLibrary {
        ProjectLibrary {
            revision,
            projects: self
                .projects
                .iter()
                .filter(|(_, project)| !project.deleted)
                .map(|(id, project)| project.view(id.clone()))
                .collect(),
            overrides: self
                .moves
                .iter()
                .filter_map(|(session, field)| {
                    let selection = field.value().as_ref()?;
                    if let ProjectOverride::Assign { project_id } = selection
                        && !self
                            .projects
                            .get(project_id)
                            .is_some_and(|project| !project.deleted)
                    {
                        return None;
                    }
                    Some(ProjectSessionOverride {
                        session: session.clone(),
                        selection: selection.clone(),
                    })
                })
                .collect(),
        }
    }

    pub(super) fn bind(&mut self, id: &str) {
        for project in self.projects.values_mut() {
            project.bind(id);
        }
        for field in self.orders.values_mut() {
            for version in std::iter::once(&mut field.winner).chain(&mut field.concurrent) {
                for session in &mut version.value {
                    bind_local(&mut session.host_id, id);
                }
            }
        }
        let moves = std::mem::take(&mut self.moves);
        for (mut address, field) in moves {
            if address.host_id == UNBOUND_HOST {
                address.host_id = id.to_owned();
            }
            merge_fields(&mut self.moves, BTreeMap::from([(address, field)]));
        }
    }
}

mod entries {
    use super::*;

    pub(super) fn serialize<K: Ord + Serialize, T: Serialize, S: serde::Serializer>(
        map: &BTreeMap<K, T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        map.iter().collect::<Vec<_>>().serialize(serializer)
    }

    pub(super) fn deserialize<
        'de,
        K: Ord + DeserializeOwned,
        T: DeserializeOwned,
        D: serde::Deserializer<'de>,
    >(
        deserializer: D,
    ) -> Result<BTreeMap<K, T>, D::Error> {
        let items = Vec::<(K, T)>::deserialize(deserializer)?;
        let count = items.len();
        let items: BTreeMap<_, _> = items.into_iter().collect();
        if items.len() != count {
            return Err(serde::de::Error::custom("duplicate project field"));
        }
        Ok(items)
    }
}
