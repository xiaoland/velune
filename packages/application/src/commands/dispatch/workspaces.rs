use super::*;
use command_groups::Workspaces;

impl Application {
    pub(super) fn dispatch_workspaces(&mut self, command: Workspaces) -> Result<Response, Error> {
        Ok(match command {
            Workspaces::ProbeAgentRuntimeDraftWithCredential { .. }
            | Workspaces::InspectCloudflareDeployEnvironment
            | Workspaces::ListCloudflareSandboxes { .. }
            | Workspaces::DeployCloudflareSandbox { .. } => {
                return Err(Failure::invalid("Cloudflare 命令需要后台执行").into());
            }
            Workspaces::ListWorkspaces => Response::WorkspaceCatalog(
                self.allowed_during_login(|core| core.list_workspaces().map_err(Into::into))?,
            ),
            Workspaces::UpsertWorkspace { workspace } => Response::Workspace(
                self.standard(|core| core.upsert_workspace(workspace).map_err(Into::into))?,
            ),
            Workspaces::DeleteWorkspace { workspace_id } => {
                self.standard(|core| core.delete_workspace(&workspace_id).map_err(Into::into))?;
                Response::Ack
            }
            Workspaces::AttachWorkspaceProjection { .. }
            | Workspaces::DetachWorkspaceProjection { .. }
            | Workspaces::RunRuntimeCommand { .. }
            | Workspaces::ListRuntimeWorkspaces { .. } => {
                return Err(Failure::invalid("工作区命令需要后台执行").into());
            }
            Workspaces::ProvisionRuntimeWorkspace {
                runtime_id,
                request,
            } => Response::RuntimeWorkspaceProvisioned(
                self.standard(|core| core.provision_runtime_workspace(&runtime_id, request))?,
            ),
            Workspaces::RemoveRuntimeWorkspace {
                runtime_id,
                workspace_id,
            } => {
                self.standard(|core| core.remove_runtime_workspace(&runtime_id, &workspace_id))?;
                Response::RemoveRuntimeWorkspace
            }
            Workspaces::RefreshRuntimeWorkspace {
                runtime_id,
                workspace_id,
            } => {
                self.standard(|core| {
                    core.refresh_runtime_workspace(&runtime_id, workspace_id.as_deref())
                })?;
                Response::RefreshRuntimeWorkspace
            }
        })
    }
}
