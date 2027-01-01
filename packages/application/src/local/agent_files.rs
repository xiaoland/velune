use super::*;
use sha2::{Digest, Sha256};
use std::time::Duration;
use velune_agent_runtime::{
    execution::{AgentFileLocation, ExecutionTarget, RuntimeCommandOutput},
    probe::ProbeBudget,
};

pub(crate) const MAX_AGENT_FILE_BYTES: u64 = 20 * 1024 * 1024;
const ATTACHMENT_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[derive(Clone)]
pub(crate) enum AgentFiles {
    Native(NativeAgentFiles),
    CohubSpace { bridge: Option<NativeAgentFiles> },
}

#[derive(Clone)]
pub(crate) struct NativeAgentFiles {
    execution: runtime_execution::ResolvedExecution,
    home: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
pub(crate) enum FileOrigin {
    Native {
        location: FileDestination,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        fork_attachment_owners: Vec<String>,
    },
    CohubSpace {
        staging: Option<FileDestination>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FileDestination {
    target: String,
    home: Option<PathBuf>,
    remote_resources_directory: Option<String>,
}

pub(crate) fn empty_origins(origins: &std::cell::RefCell<BTreeMap<String, FileOrigin>>) -> bool {
    origins.borrow().is_empty()
}

impl AgentFiles {
    pub(crate) fn native(&self) -> Result<&NativeAgentFiles, RuntimeError> {
        match self {
            Self::Native(files) => Ok(files),
            Self::CohubSpace { .. } => Err(RuntimeError::unsupported(
                "此操作需要访问 Cohub Space 的文件系统，Cohub 当前未提供此操作".into(),
            )),
        }
    }

    pub(super) fn machine(&self) -> Option<String> {
        self.native().ok().map(NativeAgentFiles::identity)
    }

    pub(super) fn staging(&self) -> Option<&NativeAgentFiles> {
        match self {
            Self::Native(files) => Some(files),
            Self::CohubSpace { bridge } => bridge.as_ref(),
        }
    }

    pub(super) fn remote_attachment_target(&self) -> Option<&NativeAgentFiles> {
        self.staging().filter(|files| !files.is_host())
    }

    pub(super) fn origin(&self) -> FileOrigin {
        match self {
            Self::Native(files) => FileOrigin::Native {
                location: files.destination(),
                fork_attachment_owners: Vec::new(),
            },
            Self::CohubSpace { bridge } => FileOrigin::CohubSpace {
                staging: bridge
                    .as_ref()
                    .filter(|bridge| !bridge.is_host())
                    .map(NativeAgentFiles::destination),
            },
        }
    }
}

impl NativeAgentFiles {
    fn destination(&self) -> FileDestination {
        FileDestination {
            target: self.identity(),
            home: self.home.clone(),
            remote_resources_directory: self.execution.remote_resources_directory.clone(),
        }
    }

    pub(super) fn identity(&self) -> String {
        self.execution.target.target_identity_key()
    }

    pub(super) fn location_label(&self) -> String {
        match &self.execution.target {
            ExecutionTarget::Local => "local".into(),
            ExecutionTarget::Ssh(ssh) => format!("ssh:{}", ssh.destination),
            ExecutionTarget::ClaudeCage(cage) => format!("claude-cage:{}", cage.ssh.destination),
            _ => self.identity(),
        }
    }

    pub(crate) fn is_host(&self) -> bool {
        self.execution.target.is_local()
    }

    pub(crate) fn path(&self, value: &str, cwd: Option<&str>) -> Result<PathBuf, RuntimeError> {
        self.path_with_budget(value, cwd, &ProbeBudget::new(Duration::from_secs(4)))
    }

    pub(crate) fn path_with_budget(
        &self,
        value: &str,
        cwd: Option<&str>,
        budget: &ProbeBudget,
    ) -> Result<PathBuf, RuntimeError> {
        let target = &self.execution.target;
        let path = Path::new(value);
        if target.validate_path(path).is_ok() {
            return Ok(path.to_owned());
        }
        if value.is_empty() || value.contains('\0') || (target.is_local() && path.has_root()) {
            return Err(RuntimeError::invalid("文件路径无效"));
        }
        let base = if let Some(home_path) = value.strip_prefix("~/") {
            let home = match &self.home {
                Some(home) => home.clone(),
                None => target
                    .file_home(budget)
                    .map_err(|error| RuntimeError::context("读取代理主目录", error))?,
            };
            target.join_path(&home, Path::new(home_path))
        } else {
            let cwd = cwd.ok_or_else(|| RuntimeError::invalid("此消息没有保存工作目录"))?;
            target.join_path(Path::new(cwd), path)
        };
        target
            .validate_path(&base)
            .map_err(|error| RuntimeError::context("文件路径无效", error))?;
        Ok(base)
    }

    pub(crate) fn file_name(&self, path: &Path) -> String {
        let path = path.to_string_lossy();
        if self.is_host() {
            Path::new(path.as_ref())
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("附件")
                .to_owned()
        } else {
            path.rsplit('/').next().unwrap_or("附件").to_owned()
        }
    }

    pub(crate) fn exists(&self, path: &Path, budget: &ProbeBudget) -> Result<bool, RuntimeError> {
        self.execution
            .target
            .path_exists_with_budget(path, budget)
            .map_err(|error| RuntimeError::context("检查代理文件", error))
    }

    pub(crate) fn read(
        &self,
        path: &Path,
        offset: u64,
        length: u64,
        budget: &ProbeBudget,
    ) -> Result<(Vec<u8>, u64), RuntimeError> {
        self.execution
            .target
            .read_file_slice(path, MAX_AGENT_FILE_BYTES, offset, length, budget)
            .map_err(|error| RuntimeError::context("读取代理文件", error))
    }

    pub(super) fn git(
        &self,
        directory: &Path,
        args: &[&str],
        budget: &ProbeBudget,
        limit: usize,
    ) -> Result<RuntimeCommandOutput, RuntimeError> {
        let mut command = velune_process::command("git");
        command
            .current_dir(directory)
            .args([
                "--no-pager",
                "-c",
                "core.quotePath=false",
                "-c",
                "color.ui=false",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "credential.interactive=false",
            ])
            .args(args)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
            .env("LC_ALL", "C");
        if let Some(home) = &self.home {
            command.env("HOME", home);
        }
        self.execution
            .target
            .run_command_with_limit(
                command,
                None,
                None,
                &self.execution.environment_settings,
                budget,
                limit,
            )
            .map_err(|error| RuntimeError::context("查询代理工作区 Git", error))
    }

    pub(super) fn complete(
        &self,
        directory: &Path,
        budget: &ProbeBudget,
    ) -> Result<Vec<String>, RuntimeError> {
        if let Ok(output) = self.git(
            directory,
            &["ls-files", "-co", "--exclude-standard", "-z"],
            budget,
            2 * 1024 * 1024,
        ) && output.exit_code == 0
        {
            let (paths, _) = output.stdout.rsplit_once('\0').unwrap_or(("", ""));
            return Ok(paths
                .split('\0')
                .filter(|path| !path.is_empty())
                .take(20_000)
                .map(str::to_owned)
                .collect());
        }
        self.execution
            .target
            .list_agent_files(directory, budget)
            .map_err(|error| RuntimeError::context("读取代理工作目录", error))
    }

    pub(super) fn worktree(
        &self,
        core: &CoreRuntime,
        cwd: &str,
        id: &str,
    ) -> Result<String, RuntimeError> {
        let target = &self.execution.target;
        let base = if self.is_host() {
            core.options.home_directory.clone()
        } else {
            core.resolve_effective_remote_resources(
                target,
                self.execution.remote_resources_directory.as_deref(),
            )?
        };
        let root = target.join_path(&base, Path::new("scheduled-worktrees"));
        let destination = target.join_path(&root, Path::new(id));
        let mut command = velune_process::command("git");
        command
            .args(["-C", cwd, "worktree", "add", "--detach"])
            .arg(&destination)
            .arg("HEAD");
        target
            .output(command, None, self.home.as_deref())
            .map_err(|error| RuntimeError::context("创建任务工作树", error))?;
        Ok(destination.to_string_lossy().into_owned())
    }

    fn attachment_root(&self, budget: &ProbeBudget) -> Result<PathBuf, RuntimeError> {
        let target = &self.execution.target;
        let directory = match self.execution.remote_resources_directory.as_deref() {
            Some(path) => PathBuf::from(path),
            None => runtime_execution::probe_remote_resource_directory(target, budget)?,
        };
        Ok(target.join_path(&directory, Path::new("agent-files")))
    }

    pub(super) fn prepare_attachment_batch(
        &self,
        conversation: &str,
        budget: &ProbeBudget,
    ) -> Result<PathBuf, RuntimeError> {
        let target = &self.execution.target;
        let root = self.attachment_root(budget)?;
        target
            .create_dir_all_with_budget(&root, budget)
            .map_err(|error| RuntimeError::context("准备远端附件目录", error))?;
        if let Err(error) = target.prune_file_batches(&root, ATTACHMENT_AGE, budget) {
            tracing::warn!(target: "velune_application", event = "agent_files_prune_failed", code = error.code());
        }
        let session = target.join_path(&root, Path::new(&origin_key(conversation)));
        target
            .create_dir_all_with_budget(&session, budget)
            .map_err(|error| RuntimeError::context("准备远端会话附件目录", error))?;
        let batch = target.join_path(&session, Path::new(&crate::new_record_key()));
        target
            .create_dir_all_with_budget(&batch, budget)
            .map_err(|error| RuntimeError::context("准备远端附件批次目录", error))?;
        Ok(batch)
    }

    pub(super) fn write_attachment(
        &self,
        batch: &Path,
        index: usize,
        name: &str,
        bytes: &[u8],
        budget: &ProbeBudget,
    ) -> Result<PathBuf, RuntimeError> {
        let target = &self.execution.target;
        let directory = target.join_path(batch, Path::new(&index.to_string()));
        let path = target.join_path(&directory, Path::new(name));
        target
            .write_file_atomic_with_budget(&path, bytes, budget)
            .map_err(|error| RuntimeError::context("投递远端附件", error))?;
        Ok(path)
    }

    pub(super) fn remove_attachment_batch(&self, directory: &Path) -> Result<(), RuntimeError> {
        self.execution
            .target
            .remove_dir_all(directory)
            .map_err(|error| RuntimeError::context("清理远端附件", error))
    }
}

pub(crate) struct AttachmentCleanup {
    files: NativeAgentFiles,
    owners: Vec<String>,
}

impl AttachmentCleanup {
    pub(crate) fn run(self) -> Result<(), RuntimeError> {
        let root = self
            .files
            .attachment_root(&ProbeBudget::new(Duration::from_secs(5)))?;
        for id in self.owners {
            let session = self
                .files
                .execution
                .target
                .join_path(&root, Path::new(&origin_key(&id)));
            self.files.remove_attachment_batch(&session)?;
        }
        Ok(())
    }
}

fn origin_key(native_id: &str) -> String {
    format!("{:x}", Sha256::digest(native_id.as_bytes()))
}

impl CoreRuntime {
    pub(super) fn agent_files_for_runtime(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<AgentFiles, RuntimeError> {
        self.resolve_runtime_execution(runtime)
            .and_then(|execution| self.agent_files_for_execution(runtime, execution))
    }

    pub(super) fn agent_files_for_execution(
        &self,
        runtime: &RuntimeInstance,
        execution: runtime_execution::ResolvedExecution,
    ) -> Result<AgentFiles, RuntimeError> {
        let location = execution.target.agent_files(runtime.type_id);
        let (_, home) = self.runtime_location_from(runtime, &execution)?;
        let files = NativeAgentFiles { execution, home };
        Ok(match location {
            AgentFileLocation::CohubSpace { .. } => AgentFiles::CohubSpace {
                bridge: Some(files),
            },
            AgentFileLocation::Host | AgentFileLocation::RemoteEnvironment => {
                AgentFiles::Native(files)
            }
        })
    }

    pub(super) fn active_agent_files(&self) -> Result<AgentFiles, RuntimeError> {
        self.agent_files_for_session(&self.session)
    }

    pub(super) fn agent_files_for_session(
        &self,
        session: &session::Session,
    ) -> Result<AgentFiles, RuntimeError> {
        if let Some(execution) = session.execution()
            && let Some(captured) = &execution.captured
        {
            return self.agent_files_for_execution(&execution.runtime, captured.execution.clone());
        }
        self.agent_files_for_runtime(self.session_instance(session)?)
    }

    fn stored_file_origin(&self, id: &str) -> Option<FileOrigin> {
        self.organization.file_origins.borrow().get(id).cloned()
    }

    fn observed_file_origin(&self, id: &str) -> Option<FileOrigin> {
        self.observed_file_origins.borrow().get(id).cloned()
    }

    fn persist_file_origin(
        &self,
        id: &str,
        origin: FileOrigin,
    ) -> Result<FileOrigin, RuntimeError> {
        let previous = self
            .organization
            .file_origins
            .borrow_mut()
            .insert(id.to_owned(), origin.clone());
        if let Err(error) = self
            .repository
            .store_conversation_organization(&self.organization)
        {
            let mut saved = self.organization.file_origins.borrow_mut();
            if let Some(previous) = previous {
                saved.insert(id.to_owned(), previous);
            } else {
                saved.remove(id);
            }
            return Err(error);
        }
        self.observed_file_origins.borrow_mut().remove(id);
        Ok(origin)
    }

    pub(super) fn record_file_origin(
        &self,
        id: &str,
        resolve: impl FnOnce() -> Result<AgentFiles, RuntimeError>,
    ) -> Result<(), RuntimeError> {
        if self.stored_file_origin(id).is_none() {
            let origin = self.observed_file_origin(id);
            let origin = match origin {
                Some(origin) => origin,
                None => resolve()?.origin(),
            };
            self.persist_file_origin(id, origin)?;
        }
        Ok(())
    }

    pub(super) fn record_active_file_origin(&self, id: &str) -> Result<(), RuntimeError> {
        self.record_file_origin(id, || self.active_agent_files())
    }

    pub(super) fn retain_link_file_origin(&self, id: &str) -> Result<(), RuntimeError> {
        if self.stored_file_origin(id).is_none()
            && let Some(origin) = self.observed_file_origin(id)
        {
            self.persist_file_origin(id, origin)?;
        }
        Ok(())
    }

    pub(super) fn observe_file_origin(
        &self,
        id: &str,
        resolve: impl FnOnce() -> Result<AgentFiles, RuntimeError>,
    ) {
        if self.stored_file_origin(id).is_none() {
            let mut observed = self.observed_file_origins.borrow_mut();
            if !observed.contains_key(id)
                && let Ok(files) = resolve()
            {
                observed.insert(id.to_owned(), files.origin());
            }
        }
    }

    pub(crate) fn message_file_location(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
        stamp: u64,
    ) -> Result<(AgentFiles, Option<String>), RuntimeError> {
        if let Some(link) = self.link_of(conversation_id)
            && let Some((index, _)) =
                super::editing::segment_message_id(message_id, link.segments.len())
        {
            let segment = &link.segments[index];
            return Ok((
                self.recorded_agent_files(
                    &segment.runtime_instance_id,
                    &segment.native_conversation_id,
                )?,
                segment.cwd.clone(),
            ));
        }
        let header = self
            .delivery
            .message_header(runtime_id, conversation_id, message_id, stamp)
            .ok_or_else(|| RuntimeError::invalid("此消息不在已读取的转录中"))?;
        Ok((
            self.recorded_agent_files(&header.conversation.runtime_id, &header.conversation.id)?,
            header.conversation.cwd.clone(),
        ))
    }

    fn recorded_agent_files(&self, runtime_id: &str, id: &str) -> Result<AgentFiles, RuntimeError> {
        let origin = match self.stored_file_origin(id) {
            Some(origin) => origin,
            None => {
                let origin = self.observed_file_origin(id).ok_or_else(|| {
                    RuntimeError::unsupported("此消息的原始文件位置暂不可用".into())
                })?;
                self.persist_file_origin(id, origin)?
            }
        };
        self.resolve_file_origin(runtime_id, origin)
    }

    pub(super) fn original_agent_files(
        &self,
        runtime_id: &str,
        native_id: &str,
    ) -> Result<AgentFiles, RuntimeError> {
        match self
            .stored_file_origin(native_id)
            .or_else(|| self.observed_file_origin(native_id))
        {
            Some(origin) => self.resolve_file_origin(runtime_id, origin),
            None => self.agent_files_for_runtime(
                self.resolve_runtime_address(runtime_id)
                    .configured_instance()?,
            ),
        }
    }

    pub(super) fn record_workspace_file_origin(
        &self,
        runtime_id: &str,
        id: &str,
    ) -> Result<(), RuntimeError> {
        self.record_file_origin(id, || {
            self.agent_files_for_runtime(
                self.resolve_runtime_address(runtime_id)
                    .configured_instance()?,
            )
        })
    }

    fn resolve_file_origin(
        &self,
        runtime_id: &str,
        origin: FileOrigin,
    ) -> Result<AgentFiles, RuntimeError> {
        match origin {
            FileOrigin::CohubSpace { .. } => Ok(AgentFiles::CohubSpace { bridge: None }),
            FileOrigin::Native { location, .. } => self
                .resolve_file_destination(runtime_id, location)
                .map(AgentFiles::Native),
        }
    }

    fn resolve_file_destination(
        &self,
        runtime_id: &str,
        location: FileDestination,
    ) -> Result<NativeAgentFiles, RuntimeError> {
        let FileDestination {
            target,
            home,
            remote_resources_directory,
        } = location;
        if let Ok(runtime) = self
            .resolve_runtime_address(runtime_id)
            .configured_instance()
            && let Ok(files) = self.agent_files_for_runtime(runtime)
            && let Some(files) = files.staging().filter(|files| files.identity() == target)
        {
            let mut files = files.clone();
            files.home = home;
            files.execution.remote_resources_directory = remote_resources_directory;
            return Ok(files);
        }
        let destination = if target == ExecutionTarget::Local.target_identity_key() {
            ExecutionTarget::Local
        } else {
            let environment = self
                .agent_runtimes
                .iter()
                .find(|environment| {
                    let (destination, _) =
                        runtime_execution::environment_target(environment.spec.clone());
                    destination.target_identity_key() == target
                })
                .ok_or_else(|| RuntimeError::unsupported("原文件所在的运行环境已不可用".into()))?;
            self.authenticated_environment_target(environment)?.0
        };
        Ok(NativeAgentFiles {
            home,
            execution: runtime_execution::ResolvedExecution {
                target: destination,
                home: crate::RuntimeHome::Inherit,
                remote_resources_directory,
                environment_settings: Default::default(),
            },
        })
    }

    pub(super) fn record_fork_attachment_owner(
        &self,
        id: &str,
        owner: &str,
    ) -> Result<(), RuntimeError> {
        self.record_active_file_origin(id)?;
        let Some(FileOrigin::Native {
            location,
            mut fork_attachment_owners,
        }) = self.stored_file_origin(id)
        else {
            return Err(RuntimeError::invalid("无法登记分叉会话的远端附件"));
        };
        if !fork_attachment_owners.iter().any(|known| known == owner) {
            fork_attachment_owners.push(owner.to_owned());
            self.persist_file_origin(
                id,
                FileOrigin::Native {
                    location,
                    fork_attachment_owners,
                },
            )?;
        }
        Ok(())
    }

    pub(super) fn remove_agent_files(
        &self,
        runtime_id: &str,
        id: &str,
        logical_id: &str,
    ) -> Result<(), RuntimeError> {
        let (destination, mut owners) = match self.stored_file_origin(id) {
            Some(FileOrigin::Native {
                location,
                fork_attachment_owners,
            }) => (Some(location), fork_attachment_owners),
            Some(FileOrigin::CohubSpace { staging }) => (staging, Vec::new()),
            None => (None, Vec::new()),
        };
        if let Some(destination) = destination
            && let Ok(files) = self.resolve_file_destination(runtime_id, destination)
            && !files.is_host()
        {
            owners.push(id.to_owned());
            if logical_id != id {
                owners.push(logical_id.to_owned());
            }
            self.attachment_cleanup
                .borrow_mut()
                .push(AttachmentCleanup { files, owners });
            self.signal_owner(OwnerEvent::Sessions);
        }
        self.observed_file_origins.borrow_mut().remove(id);
        let removed = self.organization.file_origins.borrow_mut().remove(id);
        if let Some(origin) = removed
            && let Err(error) = self
                .repository
                .store_conversation_organization(&self.organization)
        {
            self.organization
                .file_origins
                .borrow_mut()
                .insert(id.to_owned(), origin);
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests;
