use super::{
    CoreRuntime,
    runtime_environment_auth::load_environment_bearer,
    runtime_execution::{EnvironmentProbe, EnvironmentProbeOutcome},
    runtime_workspaces::{
        WorkspaceTargetIdentity, project_workspace, provision_workspace_effect,
        provisioned_workspace, uses_bookmarks, workspace_error,
    },
    unix_ms_now,
    working_changes::{GitRead, GitReadKey, GitReadKind},
};
use crate::{Command, Failure, Response, runtime_catalog};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Instant,
};
use velune_agent_runtime::{execution as driver, probe::ProbeBudget};
use velune_application_api::FailureClass;
use velune_application_api::{
    AgentRuntime, LogicalWorkspace, LogicalWorkspaceInput, RuntimeEnvironmentSpec,
    RuntimeInstanceLifecycle, RuntimeLifecycleDescriptor, RuntimeWorkspace, WorkspaceCatalog,
    WorkspaceCommandRequest, WorkspaceCommandResult, WorkspaceDetachmentEffect,
    WorkspaceDetachmentReceipt, WorkspaceDetachmentRecovery, WorkspaceProjection,
    WorkspaceProjectionOutcome, WorkspaceProvisionRequest, WorkspaceRecovery,
    WorkspaceStorageCapability,
};

mod projections;
use projections::detachment_changed;

const FILE_NAME: &str = "workspaces.json";
const SCHEMA_VERSION: u32 = 2;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Workspaces {
    schema_version: u32,
    workspaces: BTreeMap<String, LogicalWorkspace>,
    #[serde(default)]
    projection_owners: BTreeMap<String, ProjectionOwner>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ProjectionOwner {
    target: String,
    generation: Option<String>,
}

impl Workspaces {
    pub(super) fn open(home: &Path) -> Result<Self, Failure> {
        let Some(bytes) = crate::persistence_migrations::read_optional(&home.join(FILE_NAME))?
        else {
            return Ok(Self {
                schema_version: SCHEMA_VERSION,
                ..Self::default()
            });
        };
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Version {
            schema_version: u32,
        }
        let invalid = || Failure::invalid("逻辑工作区目录无效，原文件已保留");
        let version: Version = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if !matches!(version.schema_version, 1 | SCHEMA_VERSION) {
            return Err(Failure::new(
                FailureClass::Unsupported,
                "逻辑工作区目录版本不受支持，原文件已保留",
            ));
        }
        let mut store: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if version.schema_version == 1 {
            store.projection_owners.clear();
        }
        if store.workspaces.iter().any(|(id, workspace)| {
            validate_id(id).is_err() || id != &workspace.id || workspace.name.trim().is_empty()
        }) {
            return Err(invalid());
        }
        Ok(store)
    }

    fn owns(&self, projection: &WorkspaceProjection, owner: &ProjectionOwner) -> bool {
        match self.projection_owners.get(&projection.projection_id) {
            Some(saved) => saved == owner,
            None => {
                projection.runtime_id == crate::config::LOCAL_RUNTIME_ID && owner.target == "local"
            }
        }
    }

    fn read(&self, id: &str) -> Result<&LogicalWorkspace, Failure> {
        validate_id(id)?;
        self.workspaces
            .get(id)
            .ok_or_else(|| invalid("逻辑工作区不存在"))
    }

    fn read_mut(&mut self, id: &str) -> Result<&mut LogicalWorkspace, Failure> {
        validate_id(id)?;
        self.workspaces
            .get_mut(id)
            .ok_or_else(|| invalid("逻辑工作区不存在"))
    }
}

fn invalid(message: &str) -> Failure {
    Failure::invalid(message)
}

fn reconnect_required() -> Failure {
    Failure::new(
        FailureClass::Stale,
        "工作区投影待重连，请确认当前运行环境的工作区",
    )
}

fn validate_id(id: &str) -> Result<(), Failure> {
    if (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        Ok(())
    } else {
        Err(invalid("逻辑工作区或投影标识无效"))
    }
}

fn valid_text(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && !value.contains('\0')).then(|| value.to_owned())
}

fn required_text(value: String) -> Result<String, Failure> {
    valid_text(value).ok_or_else(|| invalid("工作区字段必须包含有效文本"))
}

fn workspace_id() -> Result<String, Failure> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|_| Failure::new(FailureClass::Unavailable, "无法生成工作区标识"))?;
    Ok(format!("ws-{:032x}", u128::from_be_bytes(bytes)))
}

fn describe(runtime: &AgentRuntime) -> RuntimeLifecycleDescriptor {
    use RuntimeInstanceLifecycle::*;
    use WorkspaceStorageCapability::*;
    let (instance_lifecycle, storage_capability) = match runtime.spec {
        RuntimeEnvironmentSpec::Local
        | RuntimeEnvironmentSpec::Ssh { .. }
        | RuntimeEnvironmentSpec::ClaudeCage { .. }
        | RuntimeEnvironmentSpec::ClaudeCageLocal { .. }
        | RuntimeEnvironmentSpec::CohubRuntime { .. } => (PersistentHost, PersistentHostDisk),
        RuntimeEnvironmentSpec::CloudflareSandbox { .. } => (OnDemandSandbox, EphemeralDisk),
    };
    RuntimeLifecycleDescriptor {
        runtime_id: runtime.id.clone(),
        instance_lifecycle,
        storage_capability,
    }
}

fn hydrate(projection: &mut WorkspaceProjection, runtime: Option<&AgentRuntime>) {
    projection.runtime_available = runtime.is_some();
    if let Some(runtime) = runtime {
        let descriptor = describe(runtime);
        projection.runtime_name.clone_from(&runtime.name);
        projection.runtime_kind = Some(runtime.spec.kind());
        projection.instance_lifecycle = descriptor.instance_lifecycle;
        projection.storage_capability = descriptor.storage_capability;
    }
}

impl CoreRuntime {
    fn workspace_store(&self) -> Result<&Workspaces, Failure> {
        self.workspaces.as_ref().map_err(Clone::clone)
    }

    fn save_workspaces(&mut self, mut next: Workspaces) -> Result<(), Failure> {
        let home = &self.options.home_directory;
        Workspaces::open(home)?;
        next.schema_version = SCHEMA_VERSION;
        let bytes = serde_json::to_vec_pretty(&next)?;
        crate::repository::commit(&home.join(FILE_NAME), &bytes)?;
        self.workspaces = Ok(next);
        Ok(())
    }

    pub(super) fn projection_owner(&self, runtime: &AgentRuntime) -> ProjectionOwner {
        ProjectionOwner {
            target: WorkspaceTargetIdentity::for_spec(&runtime.spec).projection_key(),
            generation: self.workspace_target_generations.get(&runtime.id).cloned(),
        }
    }

    fn hydrate_workspace(&self, workspace: &mut LogicalWorkspace, runtimes: &[AgentRuntime]) {
        let Ok(store) = self.workspace_store() else {
            return;
        };
        for projection in &mut workspace.projections {
            let runtime = runtimes.iter().find(|runtime| {
                runtime.id == projection.runtime_id
                    && store.owns(projection, &self.projection_owner(runtime))
            });
            hydrate(projection, runtime);
        }
    }

    pub(crate) fn list_workspaces(&self) -> Result<WorkspaceCatalog, Failure> {
        let runtimes = self.list_agent_runtimes();
        let mut workspaces: Vec<_> = self
            .workspace_store()?
            .workspaces
            .values()
            .cloned()
            .collect();
        for workspace in &mut workspaces {
            self.hydrate_workspace(workspace, &runtimes);
        }
        Ok(WorkspaceCatalog {
            workspaces,
            runtime_descriptors: runtimes.iter().map(describe).collect(),
        })
    }

    pub(crate) fn upsert_workspace(
        &mut self,
        input: LogicalWorkspaceInput,
    ) -> Result<LogicalWorkspace, Failure> {
        let mut next = self.workspace_store()?.clone();
        let id = match input.id {
            Some(id) => {
                validate_id(&id)?;
                id
            }
            None => loop {
                let id = workspace_id()?;
                if !next.workspaces.contains_key(&id) {
                    break id;
                }
            },
        };
        let now = unix_ms_now();
        let previous = next.workspaces.get(&id);
        let mut workspace = LogicalWorkspace {
            id: id.clone(),
            name: valid_text(input.name)
                .ok_or_else(|| Failure::rejected_input("名称", "工作区名称必须包含有效文本"))?,
            description: input.description.map(required_text).transpose()?,
            default_branch: input.default_branch.map(required_text).transpose()?,
            repository_url: input.repository_url.map(required_text).transpose()?,
            projections: previous
                .map(|workspace| workspace.projections.clone())
                .unwrap_or_default(),
            created_at_unix_ms: previous.map_or(now, |workspace| workspace.created_at_unix_ms),
            updated_at_unix_ms: now,
        };
        next.workspaces.insert(id, workspace.clone());
        self.save_workspaces(next)?;
        self.hydrate_workspace(&mut workspace, &self.list_agent_runtimes());
        Ok(workspace)
    }

    pub(crate) fn delete_workspace(&mut self, id: &str) -> Result<(), Failure> {
        let mut next = self.workspace_store()?.clone();
        next.read(id)?;
        let workspace = next.workspaces.remove(id).expect("workspace already read");
        for projection in workspace.projections {
            next.projection_owners.remove(&projection.projection_id);
        }
        self.save_workspaces(next)
    }
}

fn validate_command(request: &WorkspaceCommandRequest) -> Result<(), Failure> {
    if request
        .argv
        .first()
        .is_none_or(|program| program.trim().is_empty())
        || request.argv.iter().any(|arg| arg.contains('\0'))
    {
        return Err(Failure::rejected_input("命令", "运行环境命令参数无效"));
    }
    if request
        .environment
        .iter()
        .any(|(key, value)| key.is_empty() || key.contains(['=', '\0']) || value.contains('\0'))
    {
        return Err(Failure::rejected_input("环境变量", "运行环境环境变量无效"));
    }
    Ok(())
}

enum AttachSource {
    Existing {
        id: String,
        cached: Option<RuntimeWorkspace>,
    },
    Provision(WorkspaceProvisionRequest),
}

enum WorkspaceOperation {
    RuntimeSummaries(super::runtime_environment::RuntimeSummariesRead, u64),
    Identify {
        runtime: AgentRuntime,
        change: Option<velune_application_api::EnvironmentIdentityChange>,
        generation: u64,
    },
    RuntimeView(super::runtime_environment::RuntimeViewRead, u64),
    TranscriptFile(crate::commands::TranscriptRead),
    CompleteFiles {
        files: super::agent_files::NativeAgentFiles,
        directory: PathBuf,
    },
    NoAgentFiles,
    Git(GitRead),
    Probe(EnvironmentProbe),
    RuntimeInventory {
        runtime_id: String,
        target: driver::ExecutionTarget,
        generation: u64,
    },
    Discover(super::discovery::LegacyDiscovery),
    Attach {
        binding: AttachSource,
        workspace_id: String,
        created_at: i64,
        runtime: AgentRuntime,
        owner: ProjectionOwner,
        branch: Option<String>,
        read_only: bool,
    },
    Detach {
        workspace_id: String,
        projection: WorkspaceProjection,
        runtime: Option<(AgentRuntime, ProjectionOwner)>,
        bookmark: bool,
        basis: Option<WorkspaceDetachmentRecovery>,
        verify_only: bool,
    },
    Run {
        runtime: AgentRuntime,
        request: WorkspaceCommandRequest,
        cwd: String,
        roots: Option<Vec<String>>,
    },
}

pub(crate) struct WorkspaceWork {
    home: PathBuf,
    operation: WorkspaceOperation,
}

pub(crate) enum WorkspaceOutcome {
    EnvironmentProbe(EnvironmentProbeOutcome),
    Reply(Box<Response>),
    RuntimeRead {
        generation: u64,
        response: Box<Response>,
    },
    RuntimeInventory {
        runtime_id: String,
        target: driver::ExecutionTarget,
        generation: u64,
        inventory: Option<BTreeMap<String, RuntimeWorkspace>>,
    },
    Attached {
        workspace_id: String,
        created_at: i64,
        runtime: AgentRuntime,
        owner: ProjectionOwner,
        workspace: AttachedWorkspace,
        branch: Option<String>,
        read_only: bool,
    },
    Detached {
        workspace_id: String,
        projection: WorkspaceProjection,
        runtime: Option<(AgentRuntime, ProjectionOwner)>,
        removal: WorkspaceRemoval,
        basis: Option<WorkspaceDetachmentRecovery>,
    },
}

impl WorkspaceOutcome {
    fn reply(response: Response) -> Self {
        Self::Reply(Box::new(response))
    }
}

pub(crate) enum AttachedWorkspace {
    Known(RuntimeWorkspace),
    Inventory {
        id: String,
        inventory: BTreeMap<String, RuntimeWorkspace>,
    },
    Provisioned {
        target: driver::ExecutionTarget,
        workspace: driver::RuntimeWorkspace,
    },
}

pub(crate) enum WorkspaceRemoval {
    Keep,
    Bookmark { verify_only: bool },
    Driver,
    AlreadyAbsent,
}

fn authenticated_target(
    home: &Path,
    runtime: &AgentRuntime,
) -> Result<driver::ExecutionTarget, Failure> {
    let (target, _) = runtime_catalog::environment_target(runtime.spec.clone());
    Ok(match target {
        driver::ExecutionTarget::CloudflareSandbox(cloud) => {
            driver::ExecutionTarget::CloudflareSandbox(
                cloud.with_auth_token(load_environment_bearer(home, runtime)?),
            )
        }
        other => other,
    })
}

pub(super) fn identify_environment(
    home: &Path,
    runtime: &AgentRuntime,
    change: Option<&velune_application_api::EnvironmentIdentityChange>,
    budget: &ProbeBudget,
) -> Result<String, Failure> {
    Ok(authenticated_target(home, runtime)?
        .environment_identity(
            home,
            change.map(|c| (c.expected.as_str(), c.replacement.as_deref())),
            budget,
        )
        .map_err(workspace_error)?)
}

impl WorkspaceWork {
    pub(crate) fn transcript_file(read: crate::commands::TranscriptRead) -> Self {
        Self {
            home: PathBuf::new(),
            operation: WorkspaceOperation::TranscriptFile(read),
        }
    }

    pub(crate) fn git_read(&self) -> Option<&GitReadKey> {
        match &self.operation {
            WorkspaceOperation::Git(read) => Some(&read.key),
            _ => None,
        }
    }

    pub(crate) fn mutation_runtime_id(&self) -> Option<&str> {
        match &self.operation {
            WorkspaceOperation::Attach { runtime, .. }
            | WorkspaceOperation::Identify {
                runtime,
                change: Some(_),
                ..
            }
            | WorkspaceOperation::Run { runtime, .. } => Some(&runtime.id),
            WorkspaceOperation::Detach { projection, .. } => Some(&projection.runtime_id),
            WorkspaceOperation::Identify { change: None, .. } => None,
            WorkspaceOperation::Git(_)
            | WorkspaceOperation::RuntimeSummaries(..)
            | WorkspaceOperation::RuntimeView(..)
            | WorkspaceOperation::TranscriptFile(_)
            | WorkspaceOperation::CompleteFiles { .. }
            | WorkspaceOperation::NoAgentFiles
            | WorkspaceOperation::Probe(_)
            | WorkspaceOperation::RuntimeInventory { .. }
            | WorkspaceOperation::Discover(_) => None,
        }
    }

    pub(crate) fn environment_probe(&self) -> Option<&EnvironmentProbe> {
        match &self.operation {
            WorkspaceOperation::Probe(probe) => Some(probe),
            _ => None,
        }
    }

    pub(crate) fn changing_projections_for(&self) -> Option<&str> {
        match &self.operation {
            WorkspaceOperation::Attach { runtime, .. } => Some(&runtime.id),
            WorkspaceOperation::Detach { projection, .. } => Some(&projection.runtime_id),
            WorkspaceOperation::RuntimeInventory { runtime_id, .. } => Some(runtime_id),
            WorkspaceOperation::Identify { .. }
            | WorkspaceOperation::Run { .. }
            | WorkspaceOperation::Probe(_)
            | WorkspaceOperation::Git(_)
            | WorkspaceOperation::RuntimeSummaries(..)
            | WorkspaceOperation::RuntimeView(..)
            | WorkspaceOperation::TranscriptFile(_)
            | WorkspaceOperation::CompleteFiles { .. }
            | WorkspaceOperation::NoAgentFiles
            | WorkspaceOperation::Discover(_) => None,
        }
    }

    pub(crate) fn run(self, budget: &ProbeBudget) -> Result<WorkspaceOutcome, Failure> {
        match self.operation {
            WorkspaceOperation::RuntimeSummaries(read, generation) => {
                Ok(WorkspaceOutcome::RuntimeRead {
                    generation,
                    response: Box::new(Response::ListAgentRuntimes(read.read())),
                })
            }
            WorkspaceOperation::Identify {
                runtime,
                change,
                generation,
            } => {
                let id = identify_environment(&self.home, &runtime, change.as_ref(), budget)?;
                Ok(WorkspaceOutcome::RuntimeRead {
                    generation,
                    response: Box::new(Response::IdentifyAgentRuntime(id)),
                })
            }
            WorkspaceOperation::RuntimeView(read, generation) => {
                Ok(WorkspaceOutcome::RuntimeRead {
                    generation,
                    response: Box::new(Response::ReadAgentRuntime(read.read()?)),
                })
            }
            WorkspaceOperation::RuntimeInventory {
                runtime_id,
                target,
                generation,
            } => {
                let inventory = target
                    .workspace_capabilities()
                    .can_list
                    .then(|| {
                        target.list_workspaces(budget).map(|items| {
                            items
                                .into_iter()
                                .map(|item| (item.id.clone(), project_workspace(item)))
                                .collect()
                        })
                    })
                    .transpose()
                    .map_err(workspace_error)?;
                Ok(WorkspaceOutcome::RuntimeInventory {
                    runtime_id,
                    target,
                    generation,
                    inventory,
                })
            }
            WorkspaceOperation::Probe(probe) => {
                Ok(WorkspaceOutcome::EnvironmentProbe(probe.run(budget)?))
            }
            WorkspaceOperation::Discover(discovery) => Ok(WorkspaceOutcome::reply(
                Response::DiscoverRuntimes(discovery.scan(budget)?),
            )),
            WorkspaceOperation::TranscriptFile(read) => {
                Ok(WorkspaceOutcome::reply(read.run(budget)?))
            }
            WorkspaceOperation::CompleteFiles { files, directory } => Ok(WorkspaceOutcome::reply(
                Response::CompleteAgentFiles(files.complete(&directory, budget)?),
            )),
            WorkspaceOperation::NoAgentFiles => Ok(WorkspaceOutcome::reply(
                Response::CompleteAgentFiles(Vec::new()),
            )),
            WorkspaceOperation::Git(read) => Ok(WorkspaceOutcome::reply(
                read.run(budget).map_err(Failure::from)?,
            )),
            WorkspaceOperation::Attach {
                binding,
                workspace_id,
                created_at,
                runtime,
                owner,
                branch,
                read_only,
            } => {
                let workspace = match binding {
                    AttachSource::Existing {
                        cached: Some(workspace),
                        ..
                    } => AttachedWorkspace::Known(workspace),
                    AttachSource::Existing { id, cached: None } => {
                        let target = authenticated_target(&self.home, &runtime)?;
                        let inventory: BTreeMap<_, _> = target
                            .list_workspaces(budget)
                            .map_err(workspace_error)?
                            .into_iter()
                            .map(|workspace| (workspace.id.clone(), project_workspace(workspace)))
                            .collect();
                        if !inventory.contains_key(&id) {
                            return Err(invalid("运行环境工作区不存在"));
                        }
                        AttachedWorkspace::Inventory { id, inventory }
                    }
                    AttachSource::Provision(request) => {
                        let target = authenticated_target(&self.home, &runtime)?;
                        match provision_workspace_effect(&target, request, budget)? {
                            driver::WorkspaceProvisionOutcome::Provisioned(workspace) => {
                                AttachedWorkspace::Provisioned { target, workspace }
                            }
                            driver::WorkspaceProvisionOutcome::SavedPendingRead {
                                expected_workspace,
                                failure,
                            } => {
                                let recovery = owner.recovery(
                                    &workspace_id,
                                    created_at,
                                    &runtime.id,
                                    project_workspace(expected_workspace),
                                );
                                return Ok(WorkspaceOutcome::reply(Response::WorkspaceProjection(
                                    WorkspaceProjectionOutcome::ProvisionedPending {
                                        recovery,
                                        failure: crate::conversation_stage_failure(
                                            "runtime_workspace_inventory",
                                            workspace_error(failure),
                                        ),
                                    },
                                )));
                            }
                            driver::WorkspaceProvisionOutcome::ApprovalRequired { detail } => {
                                return Ok(WorkspaceOutcome::reply(Response::WorkspaceProjection(
                                    WorkspaceProjectionOutcome::ApprovalRequired { detail },
                                )));
                            }
                        }
                    }
                };
                Ok(WorkspaceOutcome::Attached {
                    workspace_id,
                    created_at,
                    runtime,
                    owner,
                    workspace,
                    branch,
                    read_only,
                })
            }
            WorkspaceOperation::Detach {
                workspace_id,
                projection,
                runtime,
                bookmark,
                basis,
                verify_only,
            } => {
                let removal = if bookmark {
                    WorkspaceRemoval::Bookmark { verify_only }
                } else if let Some((runtime, _)) = &runtime {
                    let target = authenticated_target(&self.home, runtime)?;
                    let capabilities = target.workspace_capabilities();
                    if capabilities.can_remove
                        && capabilities.remove_effect != driver::WorkspaceRemoveEffect::Unsupported
                    {
                        if capabilities.can_list
                            && !target
                                .list_workspaces(budget)
                                .map_err(workspace_error)?
                                .iter()
                                .any(|workspace| workspace.id == projection.runtime_workspace_id)
                        {
                            WorkspaceRemoval::AlreadyAbsent
                        } else if verify_only {
                            return Err(detachment_changed());
                        } else {
                            target
                                .remove_workspace(&projection.runtime_workspace_id, budget)
                                .map_err(workspace_error)?;
                            WorkspaceRemoval::Driver
                        }
                    } else {
                        if verify_only {
                            return Err(detachment_changed());
                        }
                        WorkspaceRemoval::Keep
                    }
                } else {
                    WorkspaceRemoval::Keep
                };
                Ok(WorkspaceOutcome::Detached {
                    workspace_id,
                    projection,
                    runtime,
                    removal,
                    basis,
                })
            }
            WorkspaceOperation::Run {
                runtime,
                request,
                cwd,
                roots,
            } => {
                let started = Instant::now();
                let target = authenticated_target(&self.home, &runtime)?;
                let mut command = velune_process::command(&request.argv[0]);
                command
                    .args(&request.argv[1..])
                    .envs(request.environment)
                    .current_dir(&cwd);
                let settings =
                    runtime_catalog::driver_environment_settings(&runtime.environment_settings);
                let output = target
                    .run_command(command, roots.as_deref(), request.stdin, &settings, budget)
                    .map_err(workspace_error)?;
                Ok(WorkspaceOutcome::reply(Response::RuntimeCommand(
                    WorkspaceCommandResult {
                        runtime_id: runtime.id,
                        workspace_id: request.workspace_id,
                        resolved_cwd: cwd,
                        exit_code: output.exit_code,
                        stdout: output.stdout,
                        stderr: output.stderr,
                        truncated: output.truncated,
                        duration_ms: started.elapsed().as_millis() as u64,
                        timed_out: output.timed_out,
                    },
                )))
            }
        }
    }
}

#[cfg(test)]
#[test]
fn failure_taxonomy_snapshot_for_workspace_validation() {
    let mut request = WorkspaceCommandRequest {
        workspace_id: None,
        runtime_id: "fixture".into(),
        runtime_path: Some("/fixture".into()),
        argv: vec!["".into()],
        environment: Default::default(),
        timeout_ms: None,
        stdin: None,
    };
    let command = validate_command(&request).unwrap_err();
    request.argv = vec!["fixture".into()];
    request.environment.insert("INVALID=KEY".into(), "".into());
    let environment = validate_command(&request).unwrap_err();
    let id = validate_id("").unwrap_err();
    for (failure, class, field) in [
        (command, "rejected_input", Some("命令")),
        (environment, "rejected_input", Some("环境变量")),
        (id, "defect", None),
    ] {
        assert_eq!(
            (failure.class().as_str(), failure.rejected_field.as_deref()),
            (class, field),
        );
    }
}
