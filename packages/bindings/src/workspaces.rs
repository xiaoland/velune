use super::*;

#[derive(uniffi::Record)]
pub struct WorkspaceAttachment {
    pub workspace_id: String,
    pub runtime_id: String,
    pub source: WorkspaceAttachmentSource,
    pub branch: Option<String>,
    pub read_only: bool,
}

#[derive(uniffi::Enum)]
pub enum WorkspaceAttachmentSource {
    Existing { runtime_workspace_id: String },
    Provision { request: WorkspaceProvisionRequest },
}

#[derive(uniffi::Enum)]
pub enum WorkspaceDetachmentAction {
    UnlinkOnly,
    RemoveRuntimeWorkspace,
    ResumeRemoval {
        recovery: WorkspaceDetachmentRecovery,
    },
}

#[uniffi::export]
impl VeluneApplication {
    pub fn list_workspaces(&self) -> Result<WorkspaceCatalog, BindingError> {
        request!(self, "list_workspaces", ListWorkspaces => WorkspaceCatalog)
    }

    pub fn upsert_workspace(
        &self,
        workspace: LogicalWorkspaceInput,
    ) -> Result<LogicalWorkspace, BindingError> {
        request!(self, "upsert_workspace", UpsertWorkspace { workspace } => Workspace)
    }

    pub fn delete_workspace(&self, workspace_id: String) -> Result<(), BindingError> {
        match self.request(
            "bindings.delete_workspace",
            Command::DeleteWorkspace { workspace_id },
        )? {
            Response::Ack => Ok(()),
            _ => Err(BindingError::contract("应用返回了不匹配的具名结果")),
        }
    }

    pub fn attach_workspace_projection(
        &self,
        attachment: WorkspaceAttachment,
    ) -> Result<WorkspaceProjectionOutcome, BindingError> {
        let WorkspaceAttachment {
            workspace_id,
            runtime_id,
            source,
            branch,
            read_only,
        } = attachment;
        let (runtime_workspace_id, provision) = match source {
            WorkspaceAttachmentSource::Existing {
                runtime_workspace_id,
            } => (Some(runtime_workspace_id), None),
            WorkspaceAttachmentSource::Provision { request } => (None, Some(request)),
        };
        request!(self, "attach_workspace_projection",
            AttachWorkspaceProjection { workspace_id, runtime_id, runtime_workspace_id, provision, branch, read_only } => WorkspaceProjection)
    }

    pub fn detach_workspace_projection(
        &self,
        workspace_id: String,
        projection_id: String,
        action: WorkspaceDetachmentAction,
    ) -> Result<WorkspaceDetachmentReceipt, BindingError> {
        let (remove_runtime_workspace, recovery) = match action {
            WorkspaceDetachmentAction::UnlinkOnly => (false, None),
            WorkspaceDetachmentAction::RemoveRuntimeWorkspace => (true, None),
            WorkspaceDetachmentAction::ResumeRemoval { recovery } => (true, Some(recovery)),
        };
        request!(self, "detach_workspace_projection",
            DetachWorkspaceProjection { workspace_id, projection_id, remove_runtime_workspace, recovery } => WorkspaceDetachment)
    }

    pub fn run_runtime_command(
        &self,
        request: WorkspaceCommandRequest,
    ) -> Result<WorkspaceCommandResult, BindingError> {
        request!(self, "run_runtime_command", RunRuntimeCommand { request } => RuntimeCommand)
    }

    pub fn list_runtime_workspaces(
        &self,
        runtime_id: String,
    ) -> Result<RuntimeWorkspaceCatalog, BindingError> {
        request!(
            self,
            "list_runtime_workspaces",
            ListRuntimeWorkspaces { runtime_id } => RuntimeWorkspaceCatalog
        )
    }

    pub fn provision_runtime_workspace(
        &self,
        runtime_id: String,
        request: WorkspaceProvisionRequest,
    ) -> Result<WorkspaceProvisionOutcome, BindingError> {
        request!(
            self,
            "provision_runtime_workspace",
            ProvisionRuntimeWorkspace { runtime_id, request } => RuntimeWorkspaceProvisioned
        )
    }

    pub fn remove_runtime_workspace(
        &self,
        runtime_id: String,
        workspace_id: String,
    ) -> Result<(), BindingError> {
        request!(
            self,
            "remove_runtime_workspace",
            RemoveRuntimeWorkspace { runtime_id, workspace_id }; unit
        )
    }

    pub fn refresh_runtime_workspace(
        &self,
        runtime_id: String,
        workspace_id: Option<String>,
    ) -> Result<(), BindingError> {
        request!(
            self,
            "refresh_runtime_workspace",
            RefreshRuntimeWorkspace { runtime_id, workspace_id }; unit
        )
    }
}
