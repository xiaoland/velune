use super::*;
use std::sync::Arc;
use velune_agent_runtime::creation::{DataRetention, Retained};
use velune_agent_runtime::projects::{
    CohubProjectAccount, CohubSpaceRuntime, NativeProject, NativeProjectKind, ProjectListing,
};

/// Legacy persisted project keys that name a directory on a non-local host. Only the
/// one-time library migration and peer import read them.
pub(super) fn scoped_folder(location: &str, folder: &str) -> String {
    format!(
        "host-folder:{}",
        serde_json::to_string(&(location, folder)).expect("strings")
    )
}

pub(super) fn scoped_folder_parts(project: &str) -> Option<(String, String)> {
    serde_json::from_str(project.strip_prefix("host-folder:")?).ok()
}

pub(super) struct NativeProjects {
    source: runtime_source::RuntimeSourceKey,
    kind: RuntimeKind,
    cohub_account: Option<CohubProjectAccount>,
    projects: Vec<Arc<Retained<NativeProject>>>,
    active_assignments: BTreeMap<String, String>,
    archived_assignments: BTreeMap<String, String>,
    active_retention: DataRetention,
    archived_retention: DataRetention,
}

impl NativeProjects {
    /// Whether the catalog's source is current, and whether it matches its runtime.
    pub(super) fn currency(&self, core: &CoreRuntime) -> (bool, bool) {
        (
            self.source.is_current(core),
            core.runtime_instances
                .iter()
                .find(|instance| {
                    instance.id == self.source.runtime_id()
                        && core.runtime_execution_enabled(instance)
                })
                .is_some_and(|instance| self.source.matches(core, instance)),
        )
    }

    fn new(source: runtime_source::RuntimeSourceKey) -> Self {
        Self {
            kind: source.kind(),
            source,
            cohub_account: None,
            projects: Vec::new(),
            active_assignments: BTreeMap::new(),
            archived_assignments: BTreeMap::new(),
            active_retention: DataRetention::default(),
            archived_retention: DataRetention::default(),
        }
    }
}

pub(super) fn native_key(kind: RuntimeKind, runtime: &str, project: &str) -> String {
    let prefix = match kind {
        RuntimeKind::Cohub => "cohub-space:",
        _ => "codex-project:",
    };
    format!(
        "{prefix}{}",
        serde_json::to_string(&(runtime, project)).expect("string tuple")
    )
}

impl CoreRuntime {
    /// Every write to the native project catalogs goes through here, so the cached
    /// listing rows know when what they derived from them has changed.
    pub(super) fn native_projects_mut(
        &self,
    ) -> std::cell::RefMut<'_, BTreeMap<String, NativeProjects>> {
        self.native_projects_revision
            .set(self.native_projects_revision.get().wrapping_add(1));
        self.native_projects.borrow_mut()
    }

    pub(super) fn creation_project(
        &self,
        runtime: &RuntimeInstance,
        key: &str,
    ) -> Result<Arc<Retained<NativeProject>>, RuntimeError> {
        if !matches!(runtime.type_id, RuntimeKind::Codex166 | RuntimeKind::Cohub) {
            return Err(RuntimeError::invalid(
                "此代理不支持选择原生项目；请重新选择项目或工作目录",
            ));
        }
        let Some((owner, project)) = self.native_project(key) else {
            return Err(RuntimeError::invalid("所选项目已不可用，请刷新并重新选择"));
        };
        if owner != runtime.id {
            return Err(RuntimeError::invalid(
                "所选项目属于另一代理，请重新选择项目或工作目录",
            ));
        }
        if project.kind.requires_local_roots() {
            if project.roots.is_empty() {
                return Err(RuntimeError::invalid("所选项目没有工作区文件夹"));
            }
            for root in &project.roots {
                self.validate_runtime_cwd(runtime, Path::new(&root.path))?;
            }
        }
        Ok(project.clone())
    }

    pub(super) fn read_codex_projects(
        &self,
        runtime: &RuntimeInstance,
        archived: bool,
    ) -> Result<Vec<browsing::SharedSummary>, RuntimeError> {
        let source = self.runtime_source_key(runtime)?;
        let listing = velune_agent_runtime::native::codex_projects::list_projects(
            &self.history_config(runtime)?,
            &runtime.id,
            archived,
        )
        .map_err(|error| RuntimeError::native_history("Codex 归档读取失败", error))?;
        self.store_native_projects(source, listing, archived)
    }

    pub(super) fn read_cohub_projects(
        &self,
        runtime: &RuntimeInstance,
        archived: bool,
    ) -> Result<Vec<browsing::SharedSummary>, RuntimeError> {
        let source = self.runtime_source_key(runtime)?;
        let config = self.ensure_cohub_prepared(runtime)?;
        let listing = velune_agent_runtime::cohub::list_projects(&config, &runtime.id, archived)
            .map_err(|error| RuntimeError::native_history("Cohub Spaces 读取失败", error))?;
        self.store_native_projects(source, listing, archived)
    }

    pub(super) fn store_native_projects(
        &self,
        source: runtime_source::RuntimeSourceKey,
        listing: Retained<ProjectListing>,
        archived: bool,
    ) -> Result<Vec<browsing::SharedSummary>, RuntimeError> {
        if !source.is_current(self) {
            return Err(RuntimeError::invalid("代理的项目来源已改变，请刷新后重试"));
        }
        let (projects, rest) = listing.split_map(|listing| {
            (
                listing.projects,
                (
                    listing.cohub_account,
                    (
                        listing.assignments,
                        (listing.conversations, listing.active_conversation_ids),
                    ),
                ),
            )
        });
        let (account, rest) = rest.split_map(|parts| parts);
        let (assignments, rest) = rest.split_map(|parts| parts);
        let (conversations, active_ids) = rest.split_map(|parts| parts);
        let (assignments, assignment_retention) = assignments.into_parts();
        let conversations = browsing::shared_summaries(conversations);
        let (active_ids, _) = active_ids.into_parts();
        let mut catalogs = self.native_projects_mut();
        let catalog = catalogs
            .entry(source.runtime_id().to_owned())
            .or_insert_with(|| NativeProjects::new(source.clone()));
        if catalog.source != source {
            *catalog = NativeProjects::new(source);
        }
        let (account, _) = account.into_parts();
        if catalog.cohub_account.as_ref().map(|value| &value.id)
            != account.as_ref().map(|value| &value.id)
        {
            catalog.active_assignments.clear();
            catalog.archived_assignments.clear();
            catalog.active_retention = DataRetention::default();
            catalog.archived_retention = DataRetention::default();
        }
        catalog.cohub_account = account;
        catalog.projects = browsing::retained_values(projects)
            .into_iter()
            .map(Arc::new)
            .collect();
        if archived {
            for summary in &conversations {
                catalog.active_assignments.remove(&summary.id);
            }
            catalog.archived_assignments = assignments;
            catalog.archived_retention = assignment_retention;
        } else {
            for summary in &conversations {
                catalog.archived_assignments.remove(&summary.id);
            }
            catalog.active_assignments = assignments;
            catalog.active_retention = assignment_retention;
            if catalog.kind == RuntimeKind::Cohub {
                self.elsewhere.note_cohub_project_activity(
                    catalog.source.runtime_id(),
                    conversations.iter().map(|conversation| &conversation.id),
                    active_ids,
                );
            }
        }
        self.advance_history_index_generation();
        Ok(conversations)
    }

    pub(super) fn register_cohub_fork(
        &self,
        source: runtime_source::RuntimeSourceKey,
        space_id: &str,
        summary: &ConversationSummary,
    ) -> Result<(), RuntimeError> {
        let runtime = self
            .resolve_runtime_address(source.runtime_id())
            .configured_instance()?;
        self.remember_indexed_summary(source.clone(), summary.clone().into())?;
        let mut catalogs = self.native_projects_mut();
        let catalog = catalogs
            .entry(runtime.id.clone())
            .or_insert_with(|| NativeProjects::new(source.clone()));
        if catalog.source != source {
            *catalog = NativeProjects::new(source);
        }
        if !catalog
            .projects
            .iter()
            .any(|project| project.id == space_id)
        {
            catalog.projects.push(Arc::new(Retained::from_parts(
                NativeProject {
                    id: space_id.to_owned(),
                    name: space_id.to_owned(),
                    roots: Vec::new(),
                    kind: NativeProjectKind::CohubSpace {
                        slug: None,
                        is_default: false,
                        // The fork supplies the Space ID. Its runtime comes from a Space read.
                        runtime: None,
                    },
                },
                DataRetention::default(),
            )));
        }
        catalog.archived_assignments.remove(&summary.id);
        catalog
            .active_assignments
            .insert(summary.id.clone(), space_id.to_owned());
        Ok(())
    }

    /// Names of every cached native project, for tests that follow catalog invalidation.
    #[cfg(test)]
    pub(super) fn native_project_names(&self) -> Vec<String> {
        self.native_projects
            .borrow()
            .values()
            .flat_map(|catalog| catalog.projects.iter().map(|project| project.name.clone()))
            .collect()
    }

    pub(super) fn cohub_space_key(&self, runtime: &RuntimeInstance, space_id: &str) -> String {
        native_key(RuntimeKind::Cohub, &runtime.id, space_id)
    }

    pub(super) fn cohub_project_account(
        &self,
        runtime: &RuntimeInstance,
        confirmed_space: Option<&str>,
    ) -> Option<String> {
        let catalogs = self.native_projects.borrow();
        let account = catalogs
            .get(&runtime.id)
            .filter(|catalog| catalog.source.matches(self, runtime))?
            .cohub_account
            .as_ref()?;
        if confirmed_space.is_some_and(|space| !account.space_ids.contains(space)) {
            return None;
        }
        Some(account.id.clone())
    }

    pub(super) fn cohub_conversation_location(
        &self,
        runtime: &RuntimeInstance,
        conversation: &str,
    ) -> Option<(String, String)> {
        let catalogs = self.native_projects.borrow();
        let catalog = catalogs
            .get(&runtime.id)
            .filter(|catalog| catalog.source.matches(self, runtime))?;
        let account = catalog.cohub_account.as_ref()?;
        let space = catalog
            .active_assignments
            .get(conversation)
            .or_else(|| catalog.archived_assignments.get(conversation))?;
        Some((account.id.clone(), space.clone()))
    }

    pub(super) fn cohub_spaces(
        &self,
        runtime: &RuntimeInstance,
    ) -> Vec<(String, String, CohubSpaceRuntime)> {
        let catalogs = self.native_projects.borrow();
        catalogs
            .get(&runtime.id)
            .filter(|catalog| catalog.source.matches(self, runtime))
            .into_iter()
            .flat_map(|catalog| &catalog.projects)
            .filter_map(|project| match &project.kind {
                NativeProjectKind::CohubSpace {
                    runtime: Some(runtime),
                    ..
                } => Some((project.id.clone(), project.name.clone(), runtime.clone())),
                _ => None,
            })
            .collect()
    }

    pub(super) fn native_project(
        &self,
        key: &str,
    ) -> Option<(String, Arc<Retained<NativeProject>>)> {
        let catalogs = self.native_projects.borrow();
        self.runtime_instances
            .iter()
            .filter(|runtime| self.runtime_execution_enabled(runtime))
            .find_map(|runtime| {
                let catalog = catalogs
                    .get(&runtime.id)
                    .filter(|catalog| catalog.source.matches(self, runtime))?;
                catalog
                    .projects
                    .iter()
                    .find(|project| native_key(catalog.kind, &runtime.id, &project.id) == key)
                    .map(|project| (runtime.id.clone(), project.clone()))
            })
    }

    pub(crate) fn take_project_origin_changes(&self) -> bool {
        let (directory_changed, completed) = {
            let mut origins = self.worktree_origins.borrow_mut();
            (origins.take_changes(), origins.take_completed())
        };
        let session_changed = match self.project_locations.borrow_mut().publish(self, completed) {
            Ok(changed) => !changed.is_empty(),
            Err(error) => {
                tracing::warn!(target: "velune_application", event = "session_project_location_save_failed", detail = %error);
                false
            }
        };
        directory_changed || session_changed
    }

    pub(crate) fn refresh_project_origins(&self) {
        self.worktree_origins.borrow_mut().begin_batch();
    }
}

#[cfg(all(test, unix))]
mod tests;
