//! Resolve execution-machine paths before dispatching any process or filesystem operation.
use super::*;
use crate::{RuntimeExecution, RuntimeHome, RuntimeTransport};
use sha2::Digest;
use velune_agent_runtime::execution::{ExecutionTarget, SshTarget};

pub(super) struct ExecutionContext {
    pub target: ExecutionTarget,
    pub os_home: Option<PathBuf>,
    pub agent_dir: PathBuf,
    pub resources: PathBuf,
    pub projection: PathBuf,
}

/// Captured on the owner without IO; executed by the owner of the native work.
pub(super) struct ExecutionPreparation {
    target: ExecutionTarget,
    directories: Vec<PathBuf>,
    resources: Option<(String, PathBuf, PathBuf)>,
}

impl ExecutionPreparation {
    fn for_home(target: &ExecutionTarget, home: &RuntimeHome, os_home: Option<&Path>) -> Self {
        let directories = if matches!(home, RuntimeHome::Managed { .. }) {
            vec![os_home.expect("resolved managed HOME").to_owned()]
        } else {
            Vec::new()
        };
        Self {
            target: target.clone(),
            directories,
            resources: None,
        }
    }

    pub(super) fn prepare(&self) -> Result<Option<String>, RuntimeError> {
        self.prepare_with_known_resources(&BTreeSet::new())
    }

    pub(super) fn prepare_with_known_resources(
        &self,
        known: &BTreeSet<String>,
    ) -> Result<Option<String>, RuntimeError> {
        for directory in &self.directories {
            self.target
                .create_dir_all(directory)
                .map_err(|error| RuntimeError::context("managed HOME 初始化", error))?;
        }
        if let Some((key, local, remote)) = &self.resources
            && !known.contains(key)
        {
            velune_agent_runtime::execution::install_resources(&self.target, local, remote)
                .map_err(|error| RuntimeError::context("远端辅助资源安装", error))?;
            return Ok(Some(key.clone()));
        }
        Ok(None)
    }
}

impl CoreRuntime {
    pub(super) fn runtime_location(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<(ExecutionTarget, Option<PathBuf>), RuntimeError> {
        self.runtime_location_from(runtime, &runtime.execution_settings()?)
    }

    fn runtime_location_from(
        &self,
        runtime: &RuntimeInstance,
        execution: &RuntimeExecution,
    ) -> Result<(ExecutionTarget, Option<PathBuf>), RuntimeError> {
        let target = match &execution.transport {
            RuntimeTransport::Local => ExecutionTarget::Local,
            RuntimeTransport::Ssh {
                binary,
                destination,
                port,
            } => ExecutionTarget::Ssh(SshTarget {
                binary: binary.into(),
                destination: destination.clone(),
                port: *port,
            }),
        };
        target
            .validate()
            .map_err(|error| RuntimeError::context("运行位置配置", error))?;
        let key = format!("{:x}", sha2::Sha256::digest(runtime.id.as_bytes()));
        let os_home = match &execution.home {
            RuntimeHome::Inherit => None,
            RuntimeHome::Existing { path } => Some(path.into()),
            RuntimeHome::Managed { remote_root } => Some(match &target {
                ExecutionTarget::Local => {
                    self.options.home_directory.join("runtime-homes").join(&key)
                }
                ExecutionTarget::Ssh(_) => {
                    PathBuf::from(remote_root.as_ref().expect("validated remote HOME")).join(&key)
                }
            }),
        };
        Ok((target, os_home))
    }

    pub(super) fn runtime_preparation(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<ExecutionPreparation, RuntimeError> {
        let execution = runtime.execution()?;
        let (target, os_home) = self.runtime_location_from(runtime, &execution)?;
        Ok(ExecutionPreparation::for_home(
            &target,
            &execution.home,
            os_home.as_deref(),
        ))
    }

    pub(super) fn prepare_runtime_location(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<(ExecutionTarget, Option<PathBuf>), RuntimeError> {
        let execution = runtime.execution()?;
        let (target, os_home) = self.runtime_location_from(runtime, &execution)?;
        ExecutionPreparation::for_home(&target, &execution.home, os_home.as_deref()).prepare()?;
        Ok((target, os_home))
    }

    pub(super) fn execution_context(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<ExecutionContext, RuntimeError> {
        self.execution_context_from(runtime, &runtime.execution()?)
    }

    fn execution_context_from(
        &self,
        runtime: &RuntimeInstance,
        execution: &RuntimeExecution,
    ) -> Result<ExecutionContext, RuntimeError> {
        let (target, os_home) = self.runtime_location_from(runtime, execution)?;
        let key = format!("{:x}", sha2::Sha256::digest(runtime.id.as_bytes()));
        let agent_dir =
            Self::native_agent_directory_from(runtime, &execution.home, os_home.as_deref())?
                .ok_or_else(|| RuntimeError::invalid("此运行时没有原生配置目录"))?;
        let resources = match &target {
            ExecutionTarget::Local => self.options.resources_directory.clone(),
            ExecutionTarget::Ssh(_) => PathBuf::from(
                execution
                    .remote_resources_directory
                    .as_deref()
                    .expect("validated remote resources"),
            ),
        };
        let projection = match &target {
            ExecutionTarget::Local => self
                .options
                .home_directory
                .join("runtime-projections")
                .join(&key),
            ExecutionTarget::Ssh(_) => resources.join("runtime-projections").join(&key),
        };
        Ok(ExecutionContext {
            target,
            os_home,
            agent_dir,
            resources,
            projection,
        })
    }

    /// Resolve native roots without creating HOME or preparing execution resources.
    pub(super) fn native_agent_directory(
        &self,
        runtime: &RuntimeInstance,
        os_home: Option<&Path>,
    ) -> Result<Option<PathBuf>, RuntimeError> {
        Self::native_agent_directory_from(runtime, &runtime.execution_settings()?.home, os_home)
    }

    fn native_agent_directory_from(
        runtime: &RuntimeInstance,
        home: &RuntimeHome,
        os_home: Option<&Path>,
    ) -> Result<Option<PathBuf>, RuntimeError> {
        // A generic ACP Agent declares no native root.
        let managed_directory = match runtime.type_id {
            RuntimeKind::Pi => ".pi/agent",
            RuntimeKind::Codex166 => ".codex",
            RuntimeKind::ClaudeCode => ".claude",
            RuntimeKind::DeepSeek => ".dsh",
            RuntimeKind::Acp => return Ok(None),
        };
        if matches!(home, RuntimeHome::Managed { .. }) {
            Ok(Some(
                os_home
                    .ok_or_else(|| RuntimeError::invalid("managed HOME 尚未解析"))?
                    .join(managed_directory),
            ))
        } else {
            Ok(setting_path_optional(runtime, "agentDir"))
        }
    }

    pub(super) fn execution_preparation(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<(ExecutionContext, ExecutionPreparation), RuntimeError> {
        let execution = runtime.execution()?;
        let context = self.execution_context_from(runtime, &execution)?;
        let mut preparation = ExecutionPreparation::for_home(
            &context.target,
            &execution.home,
            context.os_home.as_deref(),
        );
        if !preparation.directories.is_empty() {
            preparation.directories.push(context.agent_dir.clone());
        }
        if !context.target.is_local() {
            if context.resources.starts_with(&context.agent_dir)
                || context
                    .os_home
                    .as_ref()
                    .is_some_and(|home| context.resources == *home)
            {
                return Err(RuntimeError::invalid(
                    "远端辅助资源目录必须独立于运行时 HOME 与原生配置目录",
                ));
            }
            let key = serde_json::to_string(&execution)?;
            if !self.prepared_remote_resources.borrow().contains(&key) {
                preparation.resources = Some((
                    key,
                    self.options.resources_directory.clone(),
                    context.resources.clone(),
                ));
            }
        }
        Ok((context, preparation))
    }

    pub(super) fn prepare_execution_context(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<ExecutionContext, RuntimeError> {
        let (context, preparation) = self.execution_preparation(runtime)?;
        self.prepare_captured_execution(preparation)?;
        Ok(context)
    }

    pub(super) fn prepare_captured_execution(
        &self,
        preparation: ExecutionPreparation,
    ) -> Result<(), RuntimeError> {
        if let Some(key) = preparation.prepare()? {
            self.prepared_remote_resources.borrow_mut().insert(key);
        }
        Ok(())
    }

    pub(crate) fn runtime_execution(
        &self,
        runtime_id: String,
    ) -> Result<RuntimeExecution, RuntimeError> {
        Ok(self.runtime_instance(&runtime_id)?.execution()?)
    }

    /// The HOME a runtime is launched with on its execution machine; `None`
    /// when it inherits the user's. A managed HOME is not created by asking.
    pub(crate) fn runtime_home_directory(
        &self,
        runtime_id: String,
    ) -> Result<Option<String>, RuntimeError> {
        let runtime = self.runtime_instance(&runtime_id)?;
        Ok(self
            .runtime_location(runtime)?
            .1
            .map(|home| home.to_string_lossy().into_owned()))
    }

    pub(super) fn validate_runtime_cwd(
        &self,
        runtime: &RuntimeInstance,
        cwd: &Path,
    ) -> Result<(), RuntimeError> {
        if !cwd.is_absolute()
            || !self
                .runtime_location(runtime)?
                .0
                .is_directory(cwd)
                .map_err(|error| RuntimeError::context("会话工作目录检查", error))?
        {
            return Err(RuntimeError::invalid(
                "会话工作目录必须是执行机器上的已有绝对目录",
            ));
        }
        Ok(())
    }
}
