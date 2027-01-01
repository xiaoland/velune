use crate::{RuntimeEnvironmentKind, RuntimeWorkspaceRoot, StringMap, WorkspaceExchangeMode};
use serde::{Deserialize, Serialize};
use std::{fmt, time::Duration};

pub const RUNTIME_COMMAND_DEFAULT_TIMEOUT_MS: u32 = 60_000;
pub const RUNTIME_COMMAND_MAX_TIMEOUT_MS: u32 = 300_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum RuntimeInstanceLifecycle {
    PersistentHost,
    OnDemandSandbox,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum WorkspaceStorageCapability {
    PersistentHostDisk,
    EphemeralDisk,
    BlockSnapshot,
    VersionedFilesystem,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeLifecycleDescriptor {
    pub runtime_id: String,
    pub instance_lifecycle: RuntimeInstanceLifecycle,
    pub storage_capability: WorkspaceStorageCapability,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceProjection {
    pub projection_id: String,
    pub runtime_id: String,
    pub runtime_name: String,
    pub runtime_kind: Option<RuntimeEnvironmentKind>,
    pub runtime_available: bool,
    pub instance_lifecycle: RuntimeInstanceLifecycle,
    pub storage_capability: WorkspaceStorageCapability,
    pub runtime_workspace_id: String,
    pub roots: Vec<RuntimeWorkspaceRoot>,
    pub exchange_mode: WorkspaceExchangeMode,
    pub branch: Option<String>,
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalWorkspace {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub default_branch: Option<String>,
    pub repository_url: Option<String>,
    pub projections: Vec<WorkspaceProjection>,
    pub created_at_unix_ms: i64,
    pub updated_at_unix_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalWorkspaceInput {
    pub id: Option<String>,
    pub name: String,
    pub description: Option<String>,
    pub default_branch: Option<String>,
    pub repository_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceCatalog {
    pub workspaces: Vec<LogicalWorkspace>,
    pub runtime_descriptors: Vec<RuntimeLifecycleDescriptor>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceCommandRequest {
    pub workspace_id: Option<String>,
    pub runtime_id: String,
    pub runtime_path: Option<String>,
    pub argv: Vec<String>,
    pub environment: StringMap,
    pub timeout_ms: Option<u32>,
    pub stdin: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceCommandResult {
    pub runtime_id: String,
    pub workspace_id: Option<String>,
    pub resolved_cwd: String,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub duration_ms: u64,
    pub timed_out: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[allow(
    clippy::large_enum_variant,
    reason = "The attached workspace and projection are returned as binding records"
)]
pub enum WorkspaceProjectionOutcome {
    Attached {
        workspace: LogicalWorkspace,
        projection: WorkspaceProjection,
    },
    ProvisionedPending {
        recovery: crate::WorkspaceRecovery,
        failure: crate::Failure,
    },
    ApprovalRequired {
        detail: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceDetachmentEffect {
    KeptRuntimeWorkspace,
    BookmarkRemoved,
    NativeRemoved,
    AlreadyAbsent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceDetachmentRecovery {
    pub projection: WorkspaceProjection,
    pub basis: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorkspaceDetachmentReceipt {
    Committed {
        workspace: LogicalWorkspace,
        effect: WorkspaceDetachmentEffect,
    },
    Pending {
        recovery: WorkspaceDetachmentRecovery,
        effect: WorkspaceDetachmentEffect,
        failure: crate::Failure,
    },
}

impl WorkspaceCommandRequest {
    pub fn timeout(&self) -> Duration {
        Duration::from_millis(u64::from(
            self.timeout_ms
                .unwrap_or(RUNTIME_COMMAND_DEFAULT_TIMEOUT_MS)
                .clamp(1, RUNTIME_COMMAND_MAX_TIMEOUT_MS),
        ))
    }
}

impl fmt::Debug for WorkspaceCommandRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WorkspaceCommandRequest")
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for WorkspaceCommandResult {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WorkspaceCommandResult")
            .finish_non_exhaustive()
    }
}
