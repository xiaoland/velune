use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceExchangeMode {
    HostDirect,
    HostMount,
    RemoteDirectory,
    GitClone,
    CopyAndSyncBack,
    OverlayFork,
    CloudManaged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceProvisionMode {
    HostMount,
    CreateDirectory,
    GitClone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceRemoveEffect {
    UnbindKeepHostFiles,
    DeleteRuntimeFiles,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeWorkspaceCapabilities {
    pub can_list: bool,
    pub provision_modes: Vec<WorkspaceProvisionMode>,
    pub can_edit: bool,
    pub can_remove: bool,
    pub remove_effect: WorkspaceRemoveEffect,
    pub can_refresh: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeWorkspaceRoot {
    pub runtime_path: String,
    pub host_path: Option<String>,
    pub source_device_id: Option<String>,
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeWorkspace {
    pub id: String,
    pub name: String,
    pub roots: Vec<RuntimeWorkspaceRoot>,
    pub exchange_mode: WorkspaceExchangeMode,
    pub can_remove: bool,
    pub remove_effect: WorkspaceRemoveEffect,
    pub can_refresh: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorkspaceProvisionRequest {
    HostMount {
        name: Option<String>,
        host_paths: Vec<String>,
        existing_workspace_id: Option<String>,
    },
    CreateDirectory {
        name: Option<String>,
        runtime_path: String,
    },
    Recover {
        recovery: WorkspaceRecovery,
    },
    GitClone {
        name: Option<String>,
        repo_url: String,
        target_path: String,
        git_ref: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorkspaceProvisionOutcome {
    Provisioned {
        workspace: RuntimeWorkspace,
    },
    Pending {
        recovery: WorkspaceRecovery,
        failure: crate::Failure,
    },
    ApprovalRequired {
        detail: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceRecovery {
    pub workspace: RuntimeWorkspace,
    pub basis: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeWorkspaceCatalog {
    pub runtime_id: String,
    pub capabilities: RuntimeWorkspaceCapabilities,
    pub workspaces: Vec<RuntimeWorkspace>,
}
