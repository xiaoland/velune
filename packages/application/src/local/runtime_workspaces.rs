use super::*;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use velune_agent_runtime::{execution as driver, probe::ProbeBudget};
use velune_application_api as api;

const BOOKMARKS_FILE: &str = "runtime-workspaces.json";
const WORKSPACE_TIMEOUT: Duration = Duration::from_secs(15);
const CLONE_TIMEOUT: Duration = Duration::from_secs(60);

type Workspaces = BTreeMap<String, api::RuntimeWorkspace>;

#[derive(Default)]
pub(super) struct RuntimeWorkspaces {
    bookmarks: BTreeMap<String, Bookmarks>,
    inventory: BTreeMap<String, Workspaces>,
    generation: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BookmarkFile {
    schema_version: u32,
    runtimes: BTreeMap<String, Bookmarks>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Bookmarks {
    target: String,
    workspaces: Workspaces,
}

#[derive(PartialEq, Eq)]
pub(super) struct WorkspaceTargetIdentity {
    key: String,
    uses_bookmarks: bool,
    controller: Option<String>,
}

impl WorkspaceTargetIdentity {
    pub(super) fn for_spec(spec: &crate::config::RuntimeEnvironmentSpec) -> Self {
        let (target, _) = crate::runtime_catalog::environment_target(spec.clone());
        let controller = match &target {
            driver::ExecutionTarget::ClaudeCage(cage) if cage.profile_or_instance.is_none() => {
                cage.cage_binary.as_ref().map(|path| {
                    use sha2::{Digest, Sha256};
                    format!("{:x}", Sha256::digest(path.as_os_str().as_encoded_bytes()))
                })
            }
            _ => None,
        };
        Self {
            key: target.target_identity_key(),
            uses_bookmarks: uses_bookmarks(&target),
            controller,
        }
    }

    pub(super) fn projection_key(&self) -> String {
        match &self.controller {
            Some(controller) => format!("{}:{controller}", self.key),
            None => self.key.clone(),
        }
    }
}

impl RuntimeWorkspaces {
    pub(super) fn open(
        home: &Path,
        runtimes: &[crate::config::AgentRuntime],
    ) -> Result<Self, RuntimeError> {
        let Some(bytes) = crate::persistence_migrations::read_optional(&home.join(BOOKMARKS_FILE))?
        else {
            return Ok(Self::default());
        };
        let file: BookmarkFile = serde_json::from_slice(&bytes)?;
        if file.schema_version != 1 {
            return Err(RuntimeError::invalid(
                "工作区书签版本不受支持，原文件已保留",
            ));
        }
        let mut store = Self {
            bookmarks: file.runtimes,
            ..Self::default()
        };
        let mut bookmarks = store.bookmarks.clone();
        bookmarks.retain(|id, entries| {
            runtimes
                .iter()
                .find(|runtime| runtime.id == *id)
                .is_some_and(|runtime| {
                    let identity = WorkspaceTargetIdentity::for_spec(&runtime.spec);
                    identity.uses_bookmarks && identity.key == entries.target
                })
        });
        store.replace_bookmarks(home, bookmarks)?;
        Ok(store)
    }

    fn replace_bookmarks(
        &mut self,
        home: &Path,
        bookmarks: BTreeMap<String, Bookmarks>,
    ) -> Result<(), RuntimeError> {
        if bookmarks != self.bookmarks {
            crate::repository::commit(
                &home.join(BOOKMARKS_FILE),
                &serde_json::to_vec_pretty(&BookmarkFile {
                    schema_version: 1,
                    runtimes: bookmarks.clone(),
                })?,
            )?;
            self.bookmarks = bookmarks;
            self.changed();
        }
        Ok(())
    }

    fn changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub(super) fn replace_inventory(&mut self, id: &str, workspaces: Workspaces) {
        if workspaces.is_empty() {
            if self.inventory.remove(id).is_some() {
                self.changed();
            }
        } else if self.inventory.get(id) != Some(&workspaces) {
            self.inventory.insert(id.to_owned(), workspaces);
            self.changed();
        }
    }

    pub(super) fn forget(&mut self, home: &Path, id: &str) -> Result<(), RuntimeError> {
        self.inventory.remove(id);
        let mut bookmarks = self.bookmarks.clone();
        bookmarks.remove(id);
        let result = self.replace_bookmarks(home, bookmarks);
        if result.is_err() {
            self.bookmarks.remove(id);
        }
        result
    }

    pub(super) fn known(&self, id: &str) -> impl Iterator<Item = &api::RuntimeWorkspace> {
        self.inventory
            .get(id)
            .into_iter()
            .flat_map(BTreeMap::values)
            .chain(
                self.bookmarks
                    .get(id)
                    .into_iter()
                    .flat_map(|entries| entries.workspaces.values()),
            )
    }
}

impl CoreRuntime {
    pub(crate) fn runtime_workspace_generation(&self) -> u64 {
        self.runtime_workspaces.generation
    }

    pub(super) fn working_workspace_catalog(
        &self,
        id: &str,
        target: &driver::ExecutionTarget,
    ) -> api::RuntimeWorkspaceCatalog {
        let mut capabilities = project_capabilities(target.workspace_capabilities());
        if uses_bookmarks(target) {
            capabilities.can_list = true;
            capabilities.can_remove = true;
            capabilities.remove_effect = api::WorkspaceRemoveEffect::UnbindKeepHostFiles;
        }
        api::RuntimeWorkspaceCatalog {
            runtime_id: id.to_owned(),
            capabilities,
            workspaces: self.runtime_workspaces.known(id).cloned().collect(),
        }
    }

    pub(super) fn apply_workspace_inventory(
        &mut self,
        id: &str,
        workspaces: BTreeMap<String, api::RuntimeWorkspace>,
    ) {
        self.runtime_workspaces.replace_inventory(id, workspaces);
    }

    pub(crate) fn provision_runtime_workspace(
        &mut self,
        id: &str,
        request: api::WorkspaceProvisionRequest,
    ) -> Result<api::WorkspaceProvisionOutcome, RuntimeError> {
        let runtime = self.read_agent_runtime(id)?;
        let owner = self.projection_owner(&runtime);
        let (target, _) = self.authenticated_environment_target(&runtime)?;
        let timeout = match request {
            api::WorkspaceProvisionRequest::GitClone { .. } => CLONE_TIMEOUT,
            _ => WORKSPACE_TIMEOUT,
        };
        if let api::WorkspaceProvisionRequest::Recover { recovery } = &request {
            owner.check_recovery("", 0, id, recovery)?;
        }
        let outcome = provision_workspace_effect(&target, request, &ProbeBudget::new(timeout))?;
        match outcome {
            driver::WorkspaceProvisionOutcome::ApprovalRequired { detail } => {
                Ok(api::WorkspaceProvisionOutcome::ApprovalRequired { detail })
            }
            driver::WorkspaceProvisionOutcome::SavedPendingRead {
                expected_workspace,
                failure,
            } => Ok(api::WorkspaceProvisionOutcome::Pending {
                recovery: owner.recovery("", 0, id, project_workspace(expected_workspace)),
                failure: crate::conversation_stage_failure(
                    "runtime_workspace_inventory",
                    workspace_error(failure),
                ),
            }),
            driver::WorkspaceProvisionOutcome::Provisioned(native) => {
                let workspace = provisioned_workspace(&target, native);
                match self.record_provisioned_workspace(id, &target, &workspace) {
                    Ok(()) => Ok(api::WorkspaceProvisionOutcome::Provisioned { workspace }),
                    Err(error) => Ok(api::WorkspaceProvisionOutcome::Pending {
                        recovery: owner.recovery("", 0, id, workspace),
                        failure: error.into(),
                    }),
                }
            }
        }
    }

    pub(super) fn record_provisioned_workspace(
        &mut self,
        id: &str,
        target: &driver::ExecutionTarget,
        workspace: &api::RuntimeWorkspace,
    ) -> Result<(), RuntimeError> {
        if uses_bookmarks(target) {
            let mut bookmarks = self.runtime_workspaces.bookmarks.clone();
            bookmarks
                .entry(id.to_owned())
                .or_insert_with(|| Bookmarks {
                    target: target.target_identity_key(),
                    workspaces: BTreeMap::new(),
                })
                .workspaces
                .insert(workspace.id.clone(), workspace.clone());
            self.runtime_workspaces
                .replace_bookmarks(&self.options.home_directory, bookmarks)
                .map_err(|error| {
                    workspace_failure(
                        crate::FailureClass::Unavailable,
                        "runtime_workspace_provisioned",
                        format!("工作区已创建，但书签未能保存：{error}"),
                    )
                })?;
        } else {
            let mut inventory = self
                .runtime_workspaces
                .inventory
                .get(id)
                .cloned()
                .unwrap_or_default();
            inventory.insert(workspace.id.clone(), workspace.clone());
            self.runtime_workspaces.replace_inventory(id, inventory);
        }
        Ok(())
    }

    pub(crate) fn remove_runtime_workspace(
        &mut self,
        id: &str,
        workspace_id: &str,
    ) -> Result<(), RuntimeError> {
        let (target, _) = self.authenticated_environment_target(&self.read_agent_runtime(id)?)?;
        if uses_bookmarks(&target) {
            self.remove_workspace_bookmark(id, workspace_id)?;
        } else {
            target
                .remove_workspace(workspace_id, &ProbeBudget::new(WORKSPACE_TIMEOUT))
                .map_err(workspace_error)?;
            self.remove_workspace_inventory_entry(id, workspace_id);
        }
        Ok(())
    }

    pub(super) fn remove_workspace_bookmark(
        &mut self,
        id: &str,
        workspace_id: &str,
    ) -> Result<bool, RuntimeError> {
        let mut bookmarks = self.runtime_workspaces.bookmarks.clone();
        let Some(entries) = bookmarks.get_mut(id) else {
            return Ok(false);
        };
        if entries.workspaces.remove(workspace_id).is_none() {
            return Ok(false);
        }
        if entries.workspaces.is_empty() {
            bookmarks.remove(id);
        }
        self.runtime_workspaces
            .replace_bookmarks(&self.options.home_directory, bookmarks)?;
        Ok(true)
    }

    pub(super) fn has_workspace_bookmark(&self, id: &str, workspace_id: &str) -> bool {
        self.runtime_workspaces
            .bookmarks
            .get(id)
            .is_some_and(|entries| entries.workspaces.contains_key(workspace_id))
    }

    pub(super) fn remove_workspace_inventory_entry(&mut self, id: &str, workspace_id: &str) {
        self.runtime_workspaces.changed();
        if let Some(entries) = self.runtime_workspaces.inventory.get_mut(id) {
            entries.remove(workspace_id);
            if entries.is_empty() {
                self.runtime_workspaces.inventory.remove(id);
            }
        }
    }

    pub(crate) fn refresh_runtime_workspace(
        &mut self,
        id: &str,
        workspace_id: Option<&str>,
    ) -> Result<(), RuntimeError> {
        let (target, _) = self.authenticated_environment_target(&self.read_agent_runtime(id)?)?;
        let budget = ProbeBudget::new(WORKSPACE_TIMEOUT);
        target
            .refresh_workspace(workspace_id, &budget)
            .map_err(workspace_error)?;
        self.runtime_workspaces.changed();
        self.read_workspace_inventory(id, &target, &budget)
    }

    fn read_workspace_inventory(
        &mut self,
        id: &str,
        target: &driver::ExecutionTarget,
        budget: &ProbeBudget,
    ) -> Result<(), RuntimeError> {
        let workspaces = target
            .list_workspaces(budget)
            .map_err(workspace_error)?
            .into_iter()
            .map(|workspace| (workspace.id.clone(), project_workspace(workspace)))
            .collect();
        self.apply_workspace_inventory(id, workspaces);
        Ok(())
    }
}

pub(super) fn uses_bookmarks(target: &driver::ExecutionTarget) -> bool {
    matches!(
        target,
        driver::ExecutionTarget::Ssh(_) | driver::ExecutionTarget::ClaudeCage(_)
    ) && !target.workspace_capabilities().can_list
}

fn workspace_failure(class: crate::FailureClass, code: &str, message: String) -> RuntimeError {
    let mut failure = crate::Failure::new(class, message);
    failure.code = code.to_owned();
    failure.into()
}

pub(super) fn workspace_error(error: driver::Error) -> RuntimeError {
    use crate::FailureClass as Class;
    let class = match error.code() {
        "unsupported_workspace_operation" | "unsupported" => Class::Unsupported,
        "unsupported_host_loopback" => Class::Unsupported,
        "invalid_input" | "invalid_path" => Class::Defect,
        _ => Class::Unavailable,
    };
    workspace_failure(class, error.code(), error.to_string())
}

pub(super) fn provisioned_workspace(
    target: &driver::ExecutionTarget,
    native: driver::RuntimeWorkspace,
) -> api::RuntimeWorkspace {
    let mut workspace = project_workspace(native);
    if uses_bookmarks(target) {
        workspace.can_remove = true;
        workspace.remove_effect = api::WorkspaceRemoveEffect::UnbindKeepHostFiles;
    }
    workspace
}

pub(super) fn provision_workspace_effect(
    target: &driver::ExecutionTarget,
    request: api::WorkspaceProvisionRequest,
    budget: &ProbeBudget,
) -> Result<driver::WorkspaceProvisionOutcome, RuntimeError> {
    let request = driver_request(request);
    match request {
        Ok(request) => target
            .provision_workspace(&request, budget)
            .map_err(workspace_error),
        Err(recovery) => {
            let workspace = recovery.workspace;
            let native = if workspace.exchange_mode == api::WorkspaceExchangeMode::HostMount {
                target
                    .list_workspaces(budget)
                    .map_err(workspace_error)?
                    .into_iter()
                    .find(|known| project_workspace(known.clone()) == workspace)
                    .ok_or_else(|| RuntimeError::invalid("已挂载的工作区发生变化，请重新读取"))?
            } else {
                target
                    .recover_directory_workspace(
                        &workspace.id,
                        &workspace.name,
                        workspace.exchange_mode == api::WorkspaceExchangeMode::GitClone,
                        budget,
                    )
                    .map_err(workspace_error)?
            };
            if provisioned_workspace(target, native.clone()) != workspace {
                return Err(RuntimeError::invalid("已创建的工作区发生变化，请重新读取"));
            }
            Ok(driver::WorkspaceProvisionOutcome::Provisioned(native))
        }
    }
}

fn driver_request(
    request: api::WorkspaceProvisionRequest,
) -> Result<driver::WorkspaceProvisionRequest, api::WorkspaceRecovery> {
    Ok(match request {
        api::WorkspaceProvisionRequest::Recover { recovery } => return Err(recovery),
        api::WorkspaceProvisionRequest::HostMount {
            name,
            host_paths,
            existing_workspace_id,
        } => driver::WorkspaceProvisionRequest::HostMount {
            name,
            host_paths,
            existing_workspace_id,
        },
        api::WorkspaceProvisionRequest::CreateDirectory { name, runtime_path } => {
            driver::WorkspaceProvisionRequest::CreateDirectory { name, runtime_path }
        }
        api::WorkspaceProvisionRequest::GitClone {
            name,
            repo_url,
            target_path,
            git_ref,
        } => driver::WorkspaceProvisionRequest::GitClone {
            name,
            repo_url,
            target_path,
            git_ref,
        },
    })
}

fn project_capabilities(
    capabilities: driver::RuntimeWorkspaceCapabilities,
) -> api::RuntimeWorkspaceCapabilities {
    api::RuntimeWorkspaceCapabilities {
        can_list: capabilities.can_list,
        provision_modes: capabilities
            .provision_modes
            .into_iter()
            .map(|mode| match mode {
                driver::WorkspaceProvisionMode::HostMount => api::WorkspaceProvisionMode::HostMount,
                driver::WorkspaceProvisionMode::CreateDirectory => {
                    api::WorkspaceProvisionMode::CreateDirectory
                }
                driver::WorkspaceProvisionMode::GitClone => api::WorkspaceProvisionMode::GitClone,
            })
            .collect(),
        can_edit: capabilities.can_edit,
        can_remove: capabilities.can_remove,
        can_refresh: capabilities.can_refresh,
        remove_effect: project_remove_effect(capabilities.remove_effect),
    }
}

pub(super) fn project_workspace(workspace: driver::RuntimeWorkspace) -> api::RuntimeWorkspace {
    api::RuntimeWorkspace {
        id: workspace.id,
        name: workspace.name,
        roots: workspace
            .roots
            .into_iter()
            .map(|root| api::RuntimeWorkspaceRoot {
                runtime_path: root.runtime_path,
                host_path: root.host_path,
                source_device_id: root.source_device_id,
                read_only: root.read_only,
            })
            .collect(),
        exchange_mode: match workspace.exchange_mode {
            driver::WorkspaceExchangeMode::HostDirect => api::WorkspaceExchangeMode::HostDirect,
            driver::WorkspaceExchangeMode::HostMount => api::WorkspaceExchangeMode::HostMount,
            driver::WorkspaceExchangeMode::RemoteDirectory => {
                api::WorkspaceExchangeMode::RemoteDirectory
            }
            driver::WorkspaceExchangeMode::GitClone => api::WorkspaceExchangeMode::GitClone,
            driver::WorkspaceExchangeMode::CopyAndSyncBack => {
                api::WorkspaceExchangeMode::CopyAndSyncBack
            }
            driver::WorkspaceExchangeMode::OverlayFork => api::WorkspaceExchangeMode::OverlayFork,
            driver::WorkspaceExchangeMode::CloudManaged => api::WorkspaceExchangeMode::CloudManaged,
        },
        can_remove: workspace.can_remove,
        can_refresh: workspace.can_refresh,
        remove_effect: project_remove_effect(workspace.remove_effect),
    }
}

fn project_remove_effect(effect: driver::WorkspaceRemoveEffect) -> api::WorkspaceRemoveEffect {
    match effect {
        driver::WorkspaceRemoveEffect::UnbindKeepHostFiles => {
            api::WorkspaceRemoveEffect::UnbindKeepHostFiles
        }
        driver::WorkspaceRemoveEffect::DeleteRuntimeFiles => {
            api::WorkspaceRemoveEffect::DeleteRuntimeFiles
        }
        driver::WorkspaceRemoveEffect::Unsupported => api::WorkspaceRemoveEffect::Unsupported,
    }
}
