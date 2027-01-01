use super::{Error, ExecutionTarget, ProbeBudget, Result, absolute, bootstrap, health};
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceExchangeMode {
    HostDirect,
    HostMount,
    RemoteDirectory,
    GitClone,
    CopyAndSyncBack,
    OverlayFork,
    CloudManaged,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceProvisionMode {
    HostMount,
    CreateDirectory,
    GitClone,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceRemoveEffect {
    UnbindKeepHostFiles,
    DeleteRuntimeFiles,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeWorkspaceCapabilities {
    pub can_list: bool,
    pub provision_modes: Vec<WorkspaceProvisionMode>,
    pub can_edit: bool,
    pub can_remove: bool,
    pub remove_effect: WorkspaceRemoveEffect,
    pub can_refresh: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeWorkspaceRoot {
    pub runtime_path: String,
    pub host_path: Option<String>,
    pub source_device_id: Option<String>,
    pub read_only: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeWorkspace {
    pub id: String,
    pub name: String,
    pub roots: Vec<RuntimeWorkspaceRoot>,
    pub exchange_mode: WorkspaceExchangeMode,
    pub can_remove: bool,
    pub remove_effect: WorkspaceRemoveEffect,
    pub can_refresh: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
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
    GitClone {
        name: Option<String>,
        repo_url: String,
        target_path: String,
        git_ref: Option<String>,
    },
}
impl WorkspaceProvisionRequest {
    fn mode(&self) -> WorkspaceProvisionMode {
        match self {
            Self::HostMount { .. } => WorkspaceProvisionMode::HostMount,
            Self::CreateDirectory { .. } => WorkspaceProvisionMode::CreateDirectory,
            Self::GitClone { .. } => WorkspaceProvisionMode::GitClone,
        }
    }
}
#[derive(Debug)]
pub enum WorkspaceProvisionOutcome {
    Provisioned(RuntimeWorkspace),
    SavedPendingRead {
        expected_workspace: RuntimeWorkspace,
        failure: Error,
    },
    ApprovalRequired {
        detail: String,
    },
}

fn failure(code: &'static str, detail: &str) -> Error {
    Error::Execution {
        code,
        detail: detail.into(),
    }
}
fn unsupported() -> Error {
    failure(
        "unsupported_workspace_operation",
        "运行环境不支持此工作区操作",
    )
}
fn invalid_reply() -> Error {
    failure("invalid_response", "工作区接口返回无效结果")
}
fn root(path: &str, host: bool) -> RuntimeWorkspaceRoot {
    RuntimeWorkspaceRoot {
        runtime_path: path.into(),
        host_path: host.then(|| path.into()),
        source_device_id: None,
        read_only: false,
    }
}

impl ExecutionTarget {
    fn workspace_cli(&self) -> Option<&Path> {
        match self {
            Self::ClaudeCageLocal(cage) => Some(&cage.binary),
            Self::ClaudeCage(cage) if cage.profile_or_instance.is_none() => {
                cage.cage_binary.as_deref()
            }
            _ => None,
        }
    }

    pub fn workspace_capabilities(&self) -> RuntimeWorkspaceCapabilities {
        use WorkspaceProvisionMode::*;
        use WorkspaceRemoveEffect::*;
        let mount = self.workspace_cli().is_some();
        RuntimeWorkspaceCapabilities {
            can_list: mount || matches!(self, Self::CloudflareSandbox(_)),
            provision_modes: if mount {
                vec![HostMount]
            } else if self.is_local() {
                vec![CreateDirectory]
            } else {
                vec![CreateDirectory, GitClone]
            },
            can_edit: mount,
            can_remove: mount,
            can_refresh: mount,
            remove_effect: if mount || matches!(self, Self::Ssh(_)) {
                UnbindKeepHostFiles
            } else {
                Unsupported
            },
        }
    }

    fn directory_workspace(
        &self,
        path: &str,
        name: Option<&str>,
        exchange_mode: WorkspaceExchangeMode,
    ) -> RuntimeWorkspace {
        let basename = if self.is_local() {
            Path::new(path).file_name().and_then(|s| s.to_str())
        } else {
            path.trim_end_matches('/')
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
        };
        RuntimeWorkspace {
            id: path.into(),
            name: name.or(basename).unwrap_or(path).into(),
            roots: vec![root(path, self.is_local())],
            exchange_mode,
            can_remove: false,
            remove_effect: self.workspace_capabilities().remove_effect,
            can_refresh: false,
        }
    }

    pub fn recover_directory_workspace(
        &self,
        path: &str,
        name: &str,
        cloned: bool,
        budget: &ProbeBudget,
    ) -> Result<RuntimeWorkspace> {
        let mode = if cloned {
            (
                WorkspaceProvisionMode::GitClone,
                WorkspaceExchangeMode::GitClone,
            )
        } else {
            let exchange = match self {
                Self::Local => WorkspaceExchangeMode::HostDirect,
                Self::CloudflareSandbox(_) => WorkspaceExchangeMode::CloudManaged,
                _ => WorkspaceExchangeMode::RemoteDirectory,
            };
            (WorkspaceProvisionMode::CreateDirectory, exchange)
        };
        if !self
            .workspace_capabilities()
            .provision_modes
            .contains(&mode.0)
        {
            return Err(unsupported());
        }
        if !self.is_directory_with_budget(Path::new(path), budget)? {
            return Err(failure("invalid_path", "已创建的工作区目录不存在"));
        }
        Ok(self.directory_workspace(path, Some(name), mode.1))
    }

    pub fn list_workspaces(&self, budget: &ProbeBudget) -> Result<Vec<RuntimeWorkspace>> {
        if let Some(binary) = self.workspace_cli() {
            absolute(binary)?;
            let projects = health::cage_call::<Value>(
                binary,
                &["request", "GET", "/api/mobile/cli/projects"],
                budget,
            )
            .and_then(|data| cage_projects(&data["body"]["projects"]));
            return projects.or_else(|error| {
                if budget.finished() {
                    return Err(error);
                }
                let data: Value = health::cage_call(binary, &["call", "status"], budget)?;
                cage_projects(data.get("project_groups").unwrap_or(&data["projects"]))
            });
        }
        if matches!(self, Self::CloudflareSandbox(_)) {
            return Ok(self
                .child_directories(Path::new("/workspace"), budget)?
                .into_iter()
                .map(|name| {
                    self.directory_workspace(
                        &format!("/workspace/{name}"),
                        Some(&name),
                        WorkspaceExchangeMode::CloudManaged,
                    )
                })
                .collect());
        }
        Ok(Vec::new())
    }

    pub fn child_directories(&self, directory: &Path, budget: &ProbeBudget) -> Result<Vec<String>> {
        self.validate_path(directory)?;
        let mut command = self.python_helper("list_directories.py", LIST_DIRECTORIES);
        command.command.arg(directory);
        let bytes = self.probe_output(command, None, None, budget)?;
        let names: Vec<String> = serde_json::from_slice(&bytes).map_err(|_| invalid_reply())?;
        if names
            .iter()
            .any(|name| matches!(name.as_str(), "" | "." | "..") || name.contains(['/', '\0']))
        {
            return Err(invalid_reply());
        }
        Ok(names)
    }

    pub fn provision_workspace(
        &self,
        request: &WorkspaceProvisionRequest,
        budget: &ProbeBudget,
    ) -> Result<WorkspaceProvisionOutcome> {
        if !self
            .workspace_capabilities()
            .provision_modes
            .contains(&request.mode())
        {
            return Err(unsupported());
        }
        if budget.cancelled() {
            return Err(failure("cancelled", "工作区操作已取消"));
        }
        if budget.expired() {
            return Err(failure("timeout", "工作区操作已超时"));
        }
        let workspace = match request {
            WorkspaceProvisionRequest::HostMount {
                name,
                host_paths,
                existing_workspace_id,
            } => {
                let first = host_paths
                    .first()
                    .ok_or_else(|| failure("invalid_input", "工作区需要至少一个宿主目录"))?;
                for path in host_paths {
                    absolute(Path::new(path))?;
                }
                let name = name
                    .as_deref()
                    .or_else(|| Path::new(first).file_name()?.to_str())
                    .unwrap_or(first);
                let mut input = json!({"name": name, "folders": host_paths});
                if let Some(id) = existing_workspace_id {
                    absolute(Path::new(id))?;
                    if !host_paths.contains(id)
                        && !host_paths.iter().any(|path| {
                            Path::new(path)
                                .canonicalize()
                                .is_ok_and(|path| path == Path::new(id))
                        })
                    {
                        return Err(failure("invalid_input", "编辑工作区时须保留其默认目录"));
                    }
                    input["workspace"] = json!(id);
                }
                let saved = match self.cage_mutation("project.save", input, budget)? {
                    CageMutationOutcome::Completed { data } => data,
                    CageMutationOutcome::ApprovalRequired { detail } => {
                        return Ok(WorkspaceProvisionOutcome::ApprovalRequired { detail });
                    }
                };
                let id = existing_workspace_id
                    .as_deref()
                    .or(saved["workspace"].as_str())
                    .unwrap_or(first);
                let listed = self.list_workspaces(budget).and_then(|workspaces| {
                    workspaces.into_iter().find(|w| w.id == id).ok_or_else(|| {
                        failure(
                            "workspace_unconfirmed",
                            "Cage 已保存，但未能在列表中确认工作区",
                        )
                    })
                });
                match listed {
                    Ok(workspace) => workspace,
                    Err(failure) => {
                        let folders: Vec<String> = serde_json::from_value(saved["folders"].clone())
                            .ok()
                            .filter(|paths: &Vec<String>| !paths.is_empty())
                            .unwrap_or_else(|| host_paths.clone());
                        return Ok(WorkspaceProvisionOutcome::SavedPendingRead {
                            expected_workspace: mounted_workspace(id.into(), name.into(), &folders),
                            failure,
                        });
                    }
                }
            }
            WorkspaceProvisionRequest::CreateDirectory { name, runtime_path } => {
                self.create_dir_all_with_budget(Path::new(runtime_path), budget)?;
                let mode = match self {
                    Self::Local => WorkspaceExchangeMode::HostDirect,
                    Self::CloudflareSandbox(_) => WorkspaceExchangeMode::CloudManaged,
                    _ => WorkspaceExchangeMode::RemoteDirectory,
                };
                self.directory_workspace(runtime_path, name.as_deref(), mode)
            }
            WorkspaceProvisionRequest::GitClone {
                name,
                repo_url,
                target_path,
                git_ref,
            } => {
                self.validate_path(Path::new(target_path))?;
                validate_repository(repo_url)?;
                let mut command = velune_process::command("git");
                command.arg("clone").env("GIT_TERMINAL_PROMPT", "0");
                if let Some(branch) = git_ref {
                    if !safe_token(branch) {
                        return Err(failure("invalid_input", "Git 引用无效"));
                    }
                    command.args(["--branch", branch]);
                }
                command.args(["--", repo_url, target_path]);
                let budget = budget.limited_to(Duration::from_secs(60));
                if let Self::CloudflareSandbox(cloud) = self {
                    cloud.exec(command, &Default::default(), None, &budget)?;
                } else {
                    let mut request =
                        bootstrap::launch_request(&command, &Default::default(), false, false)?;
                    request["timeout_ms"] = json!(budget.remaining().as_millis().max(1) as u64);
                    self.remote_request_with_budget(&request, &budget)?;
                }
                self.directory_workspace(
                    target_path,
                    name.as_deref(),
                    WorkspaceExchangeMode::GitClone,
                )
            }
        };
        Ok(WorkspaceProvisionOutcome::Provisioned(workspace))
    }

    pub fn remove_workspace(&self, workspace_id: &str, budget: &ProbeBudget) -> Result<()> {
        self.workspace_cli().ok_or_else(unsupported)?;
        absolute(Path::new(workspace_id))?;
        require_completed(self.cage_mutation(
            "project.remove",
            json!({"workspace":workspace_id}),
            budget,
        )?)
    }

    pub fn refresh_workspace(
        &self,
        _workspace_id: Option<&str>,
        budget: &ProbeBudget,
    ) -> Result<()> {
        require_completed(self.cage_mutation("project.refresh", json!({}), budget)?)
    }

    fn cage_mutation(
        &self,
        operation: &str,
        input: Value,
        budget: &ProbeBudget,
    ) -> Result<CageMutationOutcome> {
        let binary = self.workspace_cli().ok_or_else(unsupported)?;
        absolute(binary)?;
        let catalog: health::CageCapabilities =
            health::cage_call(binary, &["capabilities"], budget)?;
        if !catalog.declares(operation, true) {
            return Err(unsupported());
        }
        let mut command = velune_process::command(binary);
        command.args(["agent", "call", operation, "--input", "-"]);
        let output = crate::native::rpc::process_output_status(
            command,
            Some(input.to_string().into_bytes()),
            Some(128 * 1024),
            0,
            budget,
        )
        .map_err(|e| failure(e.code(), "Cage 工作区操作未完成"))?;
        let reply = serde_json::from_slice::<Value>(&output.stdout).ok();
        let approval = || CageMutationOutcome::ApprovalRequired {
            detail: "请在 Cage 完成工作区授权后重试".into(),
        };
        if output.status.code() == Some(3) {
            return Ok(approval());
        }
        let reply = reply
            .filter(|r| r["protocol"] == 1)
            .ok_or_else(invalid_reply)?;
        if reply["status"] == "user_action_required"
            || !reply["approval"].is_null()
            || !reply["data"]["approval"].is_null()
        {
            return Ok(approval());
        }
        if !output.status.success() || reply["status"] != "completed" {
            return Err(failure("process_exit", "Cage 未确认工作区操作完成"));
        }
        Ok(CageMutationOutcome::Completed {
            data: reply["data"].clone(),
        })
    }
}

enum CageMutationOutcome {
    Completed { data: Value },
    ApprovalRequired { detail: String },
}

fn require_completed(outcome: CageMutationOutcome) -> Result<()> {
    match outcome {
        CageMutationOutcome::Completed { .. } => Ok(()),
        CageMutationOutcome::ApprovalRequired { detail } => {
            Err(failure("user_action_required", &detail))
        }
    }
}

fn safe_token(token: &str) -> bool {
    !token.is_empty()
        && !token.starts_with('-')
        && !token.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn validate_repository(repo: &str) -> Result<()> {
    let valid = if let Some(scp) = repo.strip_prefix("git@") {
        scp.split_once(':').is_some_and(|(host, path)| {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
                && !path.is_empty()
                && !path.starts_with(':')
        })
    } else {
        ["http://", "https://", "ssh://"]
            .iter()
            .any(|prefix| repo.starts_with(prefix))
            && url::Url::parse(repo).is_ok_and(|url| url.host_str().is_some())
    };
    if valid && safe_token(repo) {
        Ok(())
    } else {
        Err(failure("invalid_input", "Git 仓库地址无效"))
    }
}

fn mounted_workspace(id: String, name: String, folders: &[String]) -> RuntimeWorkspace {
    RuntimeWorkspace {
        id,
        name,
        roots: folders.iter().map(|path| root(path, true)).collect(),
        exchange_mode: WorkspaceExchangeMode::HostMount,
        can_remove: true,
        remove_effect: WorkspaceRemoveEffect::UnbindKeepHostFiles,
        can_refresh: true,
    }
}

fn cage_projects(value: &Value) -> Result<Vec<RuntimeWorkspace>> {
    #[derive(Deserialize)]
    struct Project {
        name: String,
        #[serde(alias = "workspace")]
        path: String,
        #[serde(default)]
        folders: Vec<String>,
    }
    let projects: Vec<Project> =
        serde_json::from_value(value.clone()).map_err(|_| invalid_reply())?;
    projects
        .into_iter()
        .map(|p| {
            absolute(Path::new(&p.path)).map_err(|_| invalid_reply())?;
            let folders = if p.folders.is_empty() {
                vec![p.path.clone()]
            } else {
                p.folders
            };
            for path in &folders {
                absolute(Path::new(path)).map_err(|_| invalid_reply())?;
            }
            Ok(mounted_workspace(p.path, p.name, &folders))
        })
        .collect()
}

const LIST_DIRECTORIES: &str = r#"import json, os, sys
names = []
try:
    entries = os.scandir(sys.argv[1])
except FileNotFoundError:
    entries = ()
for entry in entries:
    if entry.is_dir(follow_symlinks=False):
        if len(names) == 4096:
            raise ValueError('workspace inventory exceeds limit')
        names.append(entry.name)
print(json.dumps(sorted(names)))"#;

#[cfg(test)]
#[path = "workspace_tests.rs"]
mod tests;
