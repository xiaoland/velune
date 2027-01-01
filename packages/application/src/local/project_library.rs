use super::{Path, PathBuf, RuntimeError};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::BTreeMap;
use velune_application_api::{
    ObservedProjectLocation, ProjectLibrary, ProjectMembershipIndex, ProjectOverride,
    ProjectSessionAddress, ProjectSessionOverride, UserProject,
};

mod migration;
pub(super) use migration::migrate_explicit_projects;
mod cross_device_import;
pub(super) use cross_device_import::import_cross_device_projects;
mod session_locations;
pub(super) use session_locations::SessionLocations;
mod runtime;
pub(super) use runtime::{SessionLocationSource, open_local_projects};
mod operations;
mod order;
use order::OrderIndex;
mod replication;
use replication::ProjectDocument;

const SCHEMA_VERSION: u32 = 2;
pub(super) const UNBOUND_HOST: &str = "local";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProjectImport {
    pub(super) former_keys: BTreeMap<String, String>,
    pub(super) unresolved: Vec<UnresolvedProjectImport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UnresolvedProjectImport {
    pub(super) target: String,
    pub(super) conversation_id: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogFile {
    schema_version: u32,
    device_host_id: String,
    writer_id: String,
    revision: u64,
    document: ProjectDocument,
    import: ProjectImport,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyCatalog {
    schema_version: u32,
    authority_host_id: String,
    device_host_id: Option<String>,
    library: ProjectLibrary,
    import: ProjectImport,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredCatalog {
    Current(CatalogFile),
    Legacy(LegacyCatalog),
}

impl CatalogFile {
    fn import(
        host: String,
        origin: String,
        library: ProjectLibrary,
        import: ProjectImport,
    ) -> Result<Self, RuntimeError> {
        membership_index(&library)?;
        Ok(Self {
            schema_version: SCHEMA_VERSION,
            device_host_id: host,
            writer_id: new_project_id()?,
            revision: library.revision,
            document: ProjectDocument::import(&library, origin),
            import,
        })
    }
}

pub(super) struct ProjectStore {
    path: PathBuf,
    catalog: CatalogFile,
    library: ProjectLibrary,
    index: ProjectMembershipIndex,
    order: OrderIndex,
}

impl ProjectStore {
    pub(super) fn open(
        home: &Path,
        host_id: &str,
        migrate: impl FnOnce() -> Result<(ProjectLibrary, ProjectImport), RuntimeError>,
    ) -> Result<Self, RuntimeError> {
        let path = home.join("project-library.json");
        let (catalog, persist) = match load::<StoredCatalog>(&path)? {
            Some(StoredCatalog::Current(catalog)) if catalog.schema_version == SCHEMA_VERSION => {
                (catalog, false)
            }
            Some(StoredCatalog::Legacy(old)) if old.schema_version == 1 => {
                let device = old
                    .device_host_id
                    .unwrap_or_else(|| old.authority_host_id.clone());
                (
                    CatalogFile::import(device, old.authority_host_id, old.library, old.import)?,
                    true,
                )
            }
            Some(_) => return Err(RuntimeError::invalid("项目资料库版本不受支持")),
            None => {
                let (library, import) = migrate()?;
                (
                    CatalogFile::import(host_id.to_owned(), host_id.to_owned(), library, import)?,
                    true,
                )
            }
        };
        let library = catalog.document.view(catalog.revision);
        let index = membership_index(&library)?;
        let order = OrderIndex::build(&catalog)?;
        if persist {
            save(&path, &catalog)?;
        }
        Ok(Self {
            path,
            catalog,
            library,
            index,
            order,
        })
    }

    pub(super) fn snapshot(&self) -> &ProjectLibrary {
        &self.library
    }

    pub(super) fn device_host_id(&self) -> &str {
        &self.catalog.device_host_id
    }

    pub(super) fn index(&self) -> &ProjectMembershipIndex {
        &self.index
    }

    pub(super) fn bind(&mut self, host_id: &str) -> Result<bool, RuntimeError> {
        if self.device_host_id() == host_id {
            return Ok(false);
        }
        let mut catalog = self.catalog.clone();
        if self.device_host_id() == UNBOUND_HOST {
            catalog.document.bind(host_id);
        }
        catalog.device_host_id = host_id.to_owned();
        self.commit(catalog)?;
        Ok(true)
    }

    pub(super) fn export(&self) -> Result<String, RuntimeError> {
        Ok(serde_json::to_string(&self.catalog.document)?)
    }

    pub(super) fn merge(&mut self, state: &str) -> Result<bool, RuntimeError> {
        let incoming: ProjectDocument = serde_json::from_str(state)?;
        let mut catalog = self.catalog.clone();
        catalog.document.merge(incoming);
        if catalog.document == self.catalog.document {
            return Ok(false);
        }
        self.commit(catalog)?;
        Ok(true)
    }

    pub(super) fn update(
        &mut self,
        expected_revision: u64,
        edit: impl FnOnce(&mut ProjectLibrary) -> Result<(), RuntimeError>,
    ) -> Result<bool, RuntimeError> {
        if self.library.revision != expected_revision {
            return Err(RuntimeError::classified_invalid(
                "项目资料库已更新，请刷新后重试".into(),
                velune_application_api::FailureClass::Stale,
            ));
        }
        let mut library = self.library.clone();
        edit(&mut library)?;
        if library == self.library {
            return Ok(false);
        }
        // Validate the edit before projecting from the document, which filters deleted assignments.
        membership_index(&library)?;
        let mut catalog = self.catalog.clone();
        catalog
            .document
            .apply(&library, &catalog.writer_id, super::unix_ms_now());
        self.commit(catalog)?;
        Ok(true)
    }

    fn commit(&mut self, mut catalog: CatalogFile) -> Result<(), RuntimeError> {
        catalog.revision = self
            .library
            .revision
            .checked_add(1)
            .ok_or_else(|| RuntimeError::invalid("项目资料库修订号已超出范围"))?;
        let library = catalog.document.view(catalog.revision);
        let index = membership_index(&library)?;
        let order = OrderIndex::build(&catalog)?;
        save(&self.path, &catalog)?;
        self.order = order;
        self.catalog = catalog;
        self.library = library;
        self.index = index;
        Ok(())
    }
}

fn bind_location(location: &mut velune_application_api::ProjectLocation, host_id: &str) {
    use velune_application_api::ProjectLocation;
    match location {
        ProjectLocation::Directory { site, .. } => bind_local(&mut site.host_id, host_id),
        ProjectLocation::Native { space } => bind_local(&mut space.host_id, host_id),
    }
}

fn bind_local(value: &mut String, host_id: &str) {
    if value == UNBOUND_HOST {
        *value = host_id.to_owned();
    }
}

pub(super) fn set_project_override(
    library: &mut ProjectLibrary,
    session: ProjectSessionAddress,
    selection: Option<ProjectOverride>,
) {
    library.overrides.retain(|entry| entry.session != session);
    if let Some(selection) = selection {
        library
            .overrides
            .push(ProjectSessionOverride { session, selection });
    }
}

/// Installs a library before the application opens, for fixtures that need known project ids.
#[cfg(test)]
pub(super) fn write_test_library(home: &Path, library: ProjectLibrary) {
    let host = UNBOUND_HOST.to_owned();
    let catalog =
        CatalogFile::import(host.clone(), host, library, ProjectImport::default()).unwrap();
    save(&home.join("project-library.json"), &catalog).unwrap();
}

fn new_project_id() -> Result<String, RuntimeError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| RuntimeError::invalid("无法生成项目标识"))?;
    Ok(format!(
        "project-{}",
        bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ))
}

pub(super) fn new_project(name: String) -> Result<UserProject, RuntimeError> {
    Ok(UserProject {
        id: new_project_id()?,
        name,
        former_names: Vec::new(),
        locations: Vec::new(),
        match_clues: false,
        clues: Vec::new(),
        last_used_unix_ms: None,
    })
}

pub(super) fn membership_index(
    library: &ProjectLibrary,
) -> Result<ProjectMembershipIndex, RuntimeError> {
    ProjectMembershipIndex::new(library).map_err(|error| {
        RuntimeError::invalid_message(format!("项目资料库包含无效或重复的记录（{error:?}）"))
    })
}

pub(super) struct ProjectObservations {
    db: Connection,
    records: BTreeMap<ProjectSessionAddress, ObservedProjectLocation>,
}

impl ProjectObservations {
    pub(super) fn open(home: &Path) -> Result<Self, RuntimeError> {
        let db = Connection::open(home.join("project-session-locations-v1.sqlite3"))
            .map_err(observation_error)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS session_location (
                 host TEXT NOT NULL,
                 runtime TEXT NOT NULL,
                 conversation TEXT NOT NULL,
                 facts TEXT NOT NULL,
                 PRIMARY KEY (host, runtime, conversation)
             ) WITHOUT ROWID;",
        )
        .map_err(observation_error)?;
        let records = {
            let mut query = db
                .prepare("SELECT host, runtime, conversation, facts FROM session_location")
                .map_err(observation_error)?;
            let mut rows = query.query([]).map_err(observation_error)?;
            let mut records = BTreeMap::new();
            while let Some(row) = rows.next().map_err(observation_error)? {
                let address = ProjectSessionAddress {
                    host_id: row.get(0).map_err(observation_error)?,
                    runtime_id: row.get(1).map_err(observation_error)?,
                    conversation_id: row.get(2).map_err(observation_error)?,
                };
                let facts: String = row.get(3).map_err(observation_error)?;
                records.insert(address, serde_json::from_str(&facts)?);
            }
            records
        };
        Ok(Self { db, records })
    }

    pub(super) fn get(&self, address: &ProjectSessionAddress) -> Option<&ObservedProjectLocation> {
        self.records.get(address)
    }

    pub(super) fn bind(&mut self, host_id: &str) -> Result<(), RuntimeError> {
        if host_id == UNBOUND_HOST
            || !self
                .records
                .keys()
                .any(|session| session.host_id == UNBOUND_HOST)
        {
            return Ok(());
        }
        let updates = self
            .records
            .iter()
            .filter_map(|(session, facts)| {
                if session.host_id != UNBOUND_HOST {
                    return None;
                }
                let mut address = session.clone();
                bind_local(&mut address.host_id, host_id);
                if self.records.contains_key(&address) {
                    return None;
                }
                let mut facts = facts.clone();
                bind_location(&mut facts.location, host_id);
                for clue in &mut facts.clues {
                    if let Some(site) = &mut clue.site {
                        bind_local(&mut site.host_id, host_id);
                    }
                }
                Some((address, facts))
            })
            .collect::<BTreeMap<_, _>>();
        let transaction = self.db.transaction().map_err(observation_error)?;
        write_observations(&transaction, &updates)?;
        transaction
            .execute("DELETE FROM session_location WHERE host=?1", [UNBOUND_HOST])
            .map_err(observation_error)?;
        transaction.commit().map_err(observation_error)?;
        self.records
            .retain(|session, _| session.host_id != UNBOUND_HOST);
        self.records.extend(updates);
        Ok(())
    }

    pub(super) fn install(
        &mut self,
        observations: impl IntoIterator<Item = (ProjectSessionAddress, ObservedProjectLocation)>,
    ) -> Result<Vec<ProjectSessionAddress>, RuntimeError> {
        let changes: BTreeMap<_, _> = observations
            .into_iter()
            .filter(|(session, facts)| self.records.get(session) != Some(facts))
            .collect();
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        let transaction = self.db.transaction().map_err(observation_error)?;
        write_observations(&transaction, &changes)?;
        transaction.commit().map_err(observation_error)?;
        let affected = changes.keys().cloned().collect();
        self.records.extend(changes);
        Ok(affected)
    }
}

fn write_observations(
    db: &Connection,
    changes: &BTreeMap<ProjectSessionAddress, ObservedProjectLocation>,
) -> Result<(), RuntimeError> {
    let mut statement = db
        .prepare(
            "INSERT INTO session_location (host, runtime, conversation, facts)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (host, runtime, conversation) DO UPDATE SET facts=excluded.facts",
        )
        .map_err(observation_error)?;
    for (session, facts) in changes {
        statement
            .execute(params![
                session.host_id,
                session.runtime_id,
                session.conversation_id,
                serde_json::to_string(facts)?,
            ])
            .map_err(observation_error)?;
    }
    Ok(())
}

fn observation_error(error: rusqlite::Error) -> RuntimeError {
    RuntimeError::context("无法读取或保存会话的项目位置", error)
}

fn load<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, RuntimeError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn save<T: Serialize>(path: &Path, value: &T) -> Result<(), RuntimeError> {
    crate::repository::commit(path, &serde_json::to_vec(value)?)
}

#[cfg(test)]
mod tests;
