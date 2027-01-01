use super::*;
use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeLifecycleState {
    Running,
    Stopped,
    Hibernated,
    Starting,
    Stopping,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeLifecycleAction {
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RuntimeHealthCheck {
    Available,
    Unavailable { reason: String },
    Unknown { reason: String },
    Unsupported { reason: String },
}

impl RuntimeHealthCheck {
    fn unavailable(reason: impl Into<String>) -> Self {
        Self::Unavailable {
            reason: reason.into(),
        }
    }

    fn unknown(reason: impl Into<String>) -> Self {
        Self::Unknown {
            reason: reason.into(),
        }
    }

    fn unsupported(reason: impl Into<String>) -> Self {
        Self::Unsupported {
            reason: reason.into(),
        }
    }

    fn failure(code: &str, reason: &str) -> Self {
        match code {
            "cancelled" => Self::unknown("运行环境探测已取消"),
            "timeout" => Self::unknown("运行环境探测超时"),
            _ => Self::unavailable(reason),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeHealth {
    pub capabilities: RuntimeCapabilities,
    pub lifecycle_state: RuntimeLifecycleState,
    pub compute_profile: Option<RuntimeComputeProfile>,
    pub connection: RuntimeHealthCheck,
    pub bootstrap: RuntimeHealthCheck,
    pub resources: RuntimeHealthCheck,
    pub cage_agent: RuntimeHealthCheck,
    pub cage_status: Option<CageEnvironmentStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CageEnvironmentStatus {
    pub ready: bool,
    pub vm_running: bool,
    pub network_open: Option<bool>,
}

pub const CLOUDFLARE_DEFAULT_RESOURCES_DIR: &str = "/workspace/.velune/resources";

#[derive(Deserialize)]
struct DefaultResourcesReply {
    path: Option<String>,
    writable: bool,
}

impl ExecutionTarget {
    pub fn probe_default_resources_dir(
        &self,
        budget: &ProbeBudget,
    ) -> Result<Option<(PathBuf, bool)>> {
        match self {
            Self::Local => Ok(None),
            Self::CloudflareSandbox(_) => Ok(Some((
                PathBuf::from(CLOUDFLARE_DEFAULT_RESOURCES_DIR),
                true,
            ))),
            Self::ClaudeCageLocal(cage) => {
                let bytes = cage.probe(&json!({"operation": "default_resources_dir"}), budget)?;
                self.parse_default_resources_reply(&bytes)
            }
            Self::Ssh(ssh) => {
                let bytes = ssh_probe(ssh, &json!({"operation": "default_resources_dir"}), budget)?;
                self.parse_default_resources_reply(&bytes)
            }
            Self::ClaudeCage(cage) => {
                let bytes = ssh_probe(
                    &cage.ssh,
                    &json!({"operation": "default_resources_dir"}),
                    budget,
                )?;
                self.parse_default_resources_reply(&bytes)
            }
        }
    }

    fn parse_default_resources_reply(&self, bytes: &[u8]) -> Result<Option<(PathBuf, bool)>> {
        let reply: DefaultResourcesReply = serde_json::from_slice(bytes)
            .map_err(|_| Error::new("默认辅助资源目录检查返回无效结果".into()))?;
        let Some(path) = reply.path else {
            return Ok(None);
        };
        let path = PathBuf::from(path);
        if self.validate_path(&path).is_err() {
            return Ok(None);
        }
        Ok(Some((path, reply.writable)))
    }

    fn probe_default_resources_check(
        &self,
        budget: &ProbeBudget,
        resolved_resources: &mut Option<PathBuf>,
    ) -> RuntimeHealthCheck {
        use RuntimeHealthCheck as Check;
        if budget.finished() {
            return expired_check(budget);
        }
        match self.probe_default_resources_dir(budget) {
            Ok(Some((path, true))) => {
                *resolved_resources = Some(path);
                Check::Available
            }
            Ok(Some((_, false))) | Ok(None) => {
                Check::unavailable("无法在运行环境默认目录写入辅助资源，请在高级选项中手动指定")
            }
            Err(error) => Check::failure(error.code(), "无法检查辅助资源目录"),
        }
    }

    pub fn unobserved_health(&self) -> RuntimeHealth {
        use RuntimeHealthCheck as Check;
        RuntimeHealth {
            capabilities: self.capabilities(),
            lifecycle_state: RuntimeLifecycleState::Unknown,
            compute_profile: None,
            connection: Check::unknown("尚未探测运行环境连接"),
            bootstrap: Check::unknown("尚未探测运行环境 Python 与辅助程序"),
            resources: Check::unknown("尚未探测运行环境辅助资源目录"),
            cage_agent: Check::unsupported("此运行环境没有 Cage 状态接口"),
            cage_status: None,
        }
    }

    pub fn probe_environment(
        &self,
        resources_dir: Option<&Path>,
        budget: &ProbeBudget,
    ) -> RuntimeHealth {
        self.probe_environment_with_resolved_resources(resources_dir, budget)
            .0
    }

    pub fn probe_environment_with_resolved_resources(
        &self,
        resources_dir: Option<&Path>,
        budget: &ProbeBudget,
    ) -> (RuntimeHealth, Option<PathBuf>) {
        use RuntimeHealthCheck as Check;
        let mut report = self.unobserved_health();
        let mut resolved_resources = None;
        if let Self::CloudflareSandbox(target) = self {
            let report = self.cloudflare_health(
                report,
                target.status(budget),
                resources_dir,
                &mut resolved_resources,
            );
            return (report, resolved_resources);
        }
        let cage = match self {
            Self::ClaudeCage(cage) => Some((
                cage.cage_binary.as_deref(),
                cage.profile_or_instance.as_deref(),
            )),
            Self::ClaudeCageLocal(cage) => Some((Some(cage.binary.as_path()), None)),
            _ => None,
        };
        if let Some((binary, profile)) = cage {
            let (check, status) = match binary {
                Some(binary) if absolute(binary).is_err() => {
                    (Check::unavailable("宿主 Cage 命令行路径无效"), None)
                }
                Some(binary) => probe_cage(binary, profile, budget, &mut report.capabilities),
                None => (Check::unsupported("未配置宿主 Cage 命令行入口"), None),
            };
            report.cage_agent = check;
            if let Some(status) = status {
                let vm_running = status.environment.vm_running;
                report.lifecycle_state = status.lifecycle_state();
                report.cage_status = Some(status.environment);
                if !vm_running {
                    report.connection = Check::unavailable("Cage 虚拟机尚未运行");
                    return (report, resolved_resources);
                }
            }
        }
        if let Self::ClaudeCageLocal(cage) = self {
            if !report
                .cage_status
                .as_ref()
                .is_some_and(|status| status.vm_running)
            {
                report.connection = Check::unknown("请启动 Cage 并等待客机就绪");
                return (report, resolved_resources);
            }
            let check = match cage.probe(&json!({"operation": "probe"}), budget) {
                Ok(bytes) if bytes == b"1\n" => Check::Available,
                Ok(_) => Check::unavailable("Cage 客机辅助程序返回无效结果"),
                Err(error) if error.code() == super::CAGE_SHARE_UNMOUNTED => Check::unavailable(
                    "Cage 的下载共享已断开。重新连接需要重启 Cage，会中断正在运行的会话。",
                ),
                Err(error) => Check::failure(error.code(), "无法运行 Cage 客机辅助程序"),
            };
            report.connection = check.clone();
            report.bootstrap = check;
            if report.bootstrap == Check::Available {
                report.resources = match resources_dir {
                    Some(path) if self.validate_path(path).is_err() => {
                        Check::unavailable("辅助资源目录路径无效")
                    }
                    Some(_) if budget.finished() => expired_check(budget),
                    Some(path) => resource_check(
                        cage.probe(
                            &json!({"operation": "resource_access", "path": path}),
                            budget,
                        ),
                        "辅助资源目录不存在、不是目录或不可写入",
                    ),
                    None => self.probe_default_resources_check(budget, &mut resolved_resources),
                };
            }
            return (report, resolved_resources);
        }
        if let Some(ssh) = self.ssh_target() {
            let connected = ssh.observation_command().and_then(|mut command| {
                command
                    .args(["-o", "ClearAllForwardings=yes"])
                    .arg(&ssh.destination)
                    .arg("true");
                run_probe(command, None, budget)
            });
            let guest_ready = matches!(self, Self::ClaudeCage(_))
                && report
                    .cage_status
                    .as_ref()
                    .is_some_and(|status| status.ready);
            report.connection = match connected {
                Ok(_) => Check::Available,
                Err(error) if guest_ready => Check::failure(
                    error.code(),
                    "Cage 客机已就绪，但 SSH 目标无法连接。Cage 重启后客机端口可能变化，可在连接方式中改用 Cage 命令行",
                ),
                Err(error) => Check::failure(error.code(), "无法通过 OpenSSH 连接运行环境"),
            };

            if report.connection == Check::Available {
                let result = ssh_probe(ssh, &json!({"operation": "probe"}), budget);
                report.bootstrap = match result {
                    Ok(bytes) if bytes == b"1\n" => Check::Available,
                    Ok(_) => Check::unavailable("远程 Python 辅助程序返回无效结果"),
                    Err(error) => Check::failure(error.code(), "无法运行远程 Python 辅助程序"),
                };
            }
        } else {
            report.lifecycle_state = RuntimeLifecycleState::Running;
            report.connection = Check::Available;
            let command = self.python_helper(
                "python_version.py",
                "import sys; sys.exit(sys.version_info.major != 3)",
            );
            report.bootstrap = match self.probe_output(command, None, None, budget) {
                Ok(_) => Check::Available,
                Err(error) => Check::failure(error.code(), "无法运行本地 Python 3"),
            };
        }

        report.resources = match resources_dir {
            None => match self.ssh_target() {
                None => Check::unknown("未指定辅助资源目录"),
                Some(_) if report.bootstrap == Check::Available => {
                    self.probe_default_resources_check(budget, &mut resolved_resources)
                }
                Some(_) => Check::unknown("运行环境连接或辅助程序不可用"),
            },
            Some(path) if self.validate_path(path).is_err() => {
                Check::unavailable("辅助资源目录路径无效")
            }
            Some(_) if budget.finished() => expired_check(budget),
            Some(path) => match self.ssh_target() {
                None if report.bootstrap == Check::Available => {
                    let mut command = self.python_helper(
                        "resource_access.py",
                        "import json, os, sys; p = sys.argv[1]; print(json.dumps(os.path.isdir(p) and os.access(p, os.R_OK | os.X_OK)))",
                    );
                    command.command.arg(path);
                    resource_check(
                        self.probe_output(command, None, None, budget),
                        "辅助资源目录不存在、不是目录或不可读取",
                    )
                }
                Some(ssh) if report.bootstrap == Check::Available => resource_check(
                    ssh_probe(
                        ssh,
                        &json!({"operation": "resource_access", "path": path}),
                        budget,
                    ),
                    "辅助资源目录不存在、不是目录或不可写入",
                ),
                _ => Check::unknown("运行环境连接或辅助程序不可用"),
            },
        };

        if matches!(self, Self::Ssh(_)) && report.connection == Check::Available {
            report.lifecycle_state = RuntimeLifecycleState::Running;
        }
        (report, resolved_resources)
    }

    pub fn lifecycle(
        &self,
        action: RuntimeLifecycleAction,
        resources_dir: Option<&Path>,
        budget: &ProbeBudget,
    ) -> Result<RuntimeHealth> {
        let transition = match self {
            Self::ClaudeCage(cage) => cage_lifecycle(
                cage.cage_binary.as_deref(),
                cage.profile_or_instance.as_deref(),
                action,
                budget,
            )?,
            Self::ClaudeCageLocal(cage) if action != RuntimeLifecycleAction::Start => {
                cage_lifecycle(Some(&cage.binary), None, action, budget)?
            }

            Self::CloudflareSandbox(target) => {
                let status = target.lifecycle(action, budget)?;
                let mut resolved_resources = None;
                return Ok(self.cloudflare_health(
                    self.unobserved_health(),
                    Ok(status),
                    resources_dir,
                    &mut resolved_resources,
                ));
            }
            _ => return Err(unsupported_lifecycle()),
        };
        let mut report = self.probe_environment(resources_dir, budget);
        if report.lifecycle_state == RuntimeLifecycleState::Unknown
            && let Some(state) = transition
        {
            report.lifecycle_state = state;
        }
        Ok(report)
    }

    fn cloudflare_health(
        &self,
        mut report: RuntimeHealth,
        result: Result<super::cloudflare::CloudflareSandboxStatus>,
        resources_dir: Option<&Path>,
        resolved_resources: &mut Option<PathBuf>,
    ) -> RuntimeHealth {
        use RuntimeHealthCheck as Check;
        let status = match result {
            Ok(status) => status,
            Err(error) => {
                report.connection =
                    Check::failure(error.code(), "无法读取 Cloudflare Sandbox 状态");
                return report;
            }
        };
        report.connection = Check::Available;
        report.lifecycle_state = status.state;
        report.compute_profile = status.compute_profile;
        if let Some(capabilities) = status.capabilities {
            report.capabilities.interactive_stdio = capabilities.interactive_stdio;
        }
        if !report.capabilities.interactive_stdio {
            report.capabilities.environment_to_host_loopback =
                EnvironmentToHostLoopback::Unsupported;
        }
        report.bootstrap =
            readiness_check(status.bootstrap_ready, "Cloudflare Sandbox 辅助程序不可用");
        report.resources = match resources_dir {
            Some(path) if self.validate_path(path).is_err() => {
                Check::unavailable("辅助资源目录路径无效")
            }
            _ => {
                let check = readiness_check(
                    status.resources_ready,
                    "Cloudflare Sandbox 辅助资源目录不可用",
                );
                if resources_dir.is_none() && check == Check::Available {
                    *resolved_resources = Some(PathBuf::from(CLOUDFLARE_DEFAULT_RESOURCES_DIR));
                }
                check
            }
        };
        report
    }
}

fn readiness_check(ready: Option<bool>, unavailable_reason: &str) -> RuntimeHealthCheck {
    use RuntimeHealthCheck as Check;
    match ready {
        Some(true) => Check::Available,
        Some(false) => Check::unavailable(unavailable_reason),
        None => Check::unknown("Cloudflare Sandbox 未报告此状态"),
    }
}

fn unsupported_lifecycle() -> Error {
    Error::Execution {
        detail: "此运行环境未声明所需的生命周期能力".into(),
        code: "unsupported",
    }
}

fn cage_invalid_response(detail: &str) -> Error {
    Error::Execution {
        detail: detail.into(),
        code: "invalid_response",
    }
}

fn resource_check(result: Result<Vec<u8>>, unavailable_reason: &str) -> RuntimeHealthCheck {
    use RuntimeHealthCheck as Check;
    match result.and_then(|bytes| {
        serde_json::from_slice(&bytes).map_err(|_| Error::new("路径检查返回无效结果".into()))
    }) {
        Ok(true) => Check::Available,
        Ok(false) => Check::unavailable(unavailable_reason),
        Err(error) => Check::failure(error.code(), "无法检查辅助资源目录"),
    }
}

fn expired_check(budget: &ProbeBudget) -> RuntimeHealthCheck {
    RuntimeHealthCheck::failure(
        if budget.cancelled() {
            "cancelled"
        } else {
            "timeout"
        },
        "",
    )
}

fn ssh_probe(ssh: &SshTarget, request: &Value, budget: &ProbeBudget) -> Result<Vec<u8>> {
    bootstrap::prepare_bootstrap(ssh.bootstrap_observation_command()?, request)?
        .output(None, budget)
}

#[derive(Deserialize)]
struct CageReply<T> {
    protocol: u64,
    status: String,
    data: T,
}

#[derive(Deserialize)]
pub(super) struct CageCapabilities {
    operations: Vec<CageOperation>,
    #[serde(default)]
    commands: Vec<String>,
}

impl CageCapabilities {
    pub(super) fn declares(&self, name: &str, mutates: bool) -> bool {
        let mut matching = self
            .operations
            .iter()
            .filter(|operation| operation.name == name);
        matching
            .next()
            .is_some_and(|operation| operation.mutates == mutates)
            && matching.next().is_none()
    }
}

#[derive(Deserialize)]
struct CageOperation {
    name: String,
    mutates: bool,
}

#[derive(Deserialize)]
struct CageDoctorStatus {
    environment: Option<CageStatus>,
}

#[derive(Deserialize)]
struct CageStatus {
    #[serde(flatten)]
    environment: CageEnvironmentStatus,
    job: Option<CageJob>,
}

impl CageStatus {
    fn lifecycle_state(&self) -> RuntimeLifecycleState {
        match self.job.as_ref().and_then(CageJob::transition) {
            Some(state) => state,
            None if self.environment.vm_running => RuntimeLifecycleState::Running,
            None => RuntimeLifecycleState::Stopped,
        }
    }
}

#[derive(Deserialize)]
struct CageJob {
    kind: String,
    running: bool,
}

impl CageJob {
    fn transition(&self) -> Option<RuntimeLifecycleState> {
        match (self.running, self.kind.as_str()) {
            (true, "start") => Some(RuntimeLifecycleState::Starting),
            (true, "stop") => Some(RuntimeLifecycleState::Stopping),
            _ => None,
        }
    }
}

fn cage_reply<T: serde::de::DeserializeOwned>(
    binary: &Path,
    args: &[&str],
    budget: &ProbeBudget,
) -> Result<CageReply<T>> {
    let mut command = velune_process::command(binary);
    command.arg("agent").args(args);
    let bytes = crate::native::rpc::process_with_output_limits(
        command,
        None,
        Some(128 * 1024),
        32 * 1024,
        budget,
    )
    .map_err(|error| Error::Execution {
        detail: "Cage Agent 命令执行失败".into(),
        code: error.code(),
    })?;
    let reply: CageReply<T> = serde_json::from_slice(&bytes)
        .map_err(|_| cage_invalid_response("Cage 状态接口响应格式无效"))?;
    if reply.protocol != 1 {
        return Err(cage_invalid_response("Cage Agent 协议不支持"));
    }
    Ok(reply)
}

pub(super) fn cage_call<T: serde::de::DeserializeOwned>(
    binary: &Path,
    args: &[&str],
    budget: &ProbeBudget,
) -> Result<T> {
    let reply = cage_reply(binary, args, budget)?;
    if reply.status != "completed" {
        return Err(cage_invalid_response("Cage Agent 未确认操作已完成"));
    }
    Ok(reply.data)
}

fn cage_lifecycle(
    binary: Option<&Path>,
    profile_or_instance: Option<&str>,
    action: RuntimeLifecycleAction,
    budget: &ProbeBudget,
) -> Result<Option<RuntimeLifecycleState>> {
    use RuntimeLifecycleAction as Action;
    let binary = binary
        .filter(|binary| absolute(binary).is_ok())
        .filter(|_| profile_or_instance.is_none())
        .ok_or_else(unsupported_lifecycle)?;
    let capabilities: CageCapabilities = cage_call(binary, &["capabilities"], budget)?;
    let start = capabilities.declares("environment.start", true);
    let stop = capabilities.declares("environment.stop", true);
    let operation = match action {
        Action::Start if start => "environment.start",
        Action::Stop if stop => "environment.stop",
        Action::Restart if start && stop => {
            let wait_ms = budget.remaining().as_millis().clamp(1, 86_400_000);
            let wait = format!("{wait_ms}ms");
            cage_call::<Value>(
                binary,
                &["call", "environment.stop", "--wait", &wait],
                budget,
            )?;
            "environment.start"
        }
        _ => return Err(unsupported_lifecycle()),
    };
    let reply = cage_reply::<Value>(binary, &["call", operation], budget)?;
    match reply.status.as_str() {
        "completed" => Ok(None),
        "accepted" => {
            let job = serde_json::from_value::<CageJob>(reply.data)
                .map_err(|_| cage_invalid_response("Cage 作业响应格式无效"))?;
            let expected = match action {
                Action::Start | Action::Restart => RuntimeLifecycleState::Starting,
                Action::Stop => RuntimeLifecycleState::Stopping,
            };
            match job.transition() {
                Some(state) if state == expected => Ok(Some(state)),
                _ => Err(cage_invalid_response("Cage 未确认目标生命周期作业")),
            }
        }
        _ => Err(cage_invalid_response("Cage 未确认生命周期操作")),
    }
}

fn probe_cage(
    binary: &Path,
    profile_or_instance: Option<&str>,
    budget: &ProbeBudget,
    reported_capabilities: &mut RuntimeCapabilities,
) -> (RuntimeHealthCheck, Option<CageStatus>) {
    use RuntimeHealthCheck as Check;
    let capabilities: CageCapabilities = match cage_call(binary, &["capabilities"], budget) {
        Ok(capabilities) => capabilities,
        Err(error) => {
            let check = match error.code() {
                "process_exit" => Check::unknown("Cage 命令未能报告 Agent 能力"),
                _ => Check::failure(error.code(), "无法探测 Cage Agent 能力"),
            };
            return (check, None);
        }
    };
    let mut status = capabilities
        .operations
        .iter()
        .filter(|op| op.name == "status");
    if profile_or_instance.is_some() {
        return (
            Check::unsupported("Cage 状态查询无法绑定所配置的实例"),
            None,
        );
    }
    reported_capabilities.start_environment = capabilities.declares("environment.start", true);
    reported_capabilities.stop_environment = capabilities.declares("environment.stop", true);
    reported_capabilities.restart_environment =
        reported_capabilities.start_environment && reported_capabilities.stop_environment;
    let result = match status.next() {
        Some(op) if !op.mutates && status.next().is_none() => {
            cage_call(binary, &["call", "status"], budget).map(Some)
        }
        None if capabilities
            .commands
            .iter()
            .any(|command| command == "doctor") =>
        {
            cage_call::<CageDoctorStatus>(binary, &["doctor"], budget)
                .map(|report| report.environment)
        }
        _ => return (Check::unsupported("Cage 未声明只读环境状态查询"), None),
    };
    match result {
        Ok(Some(status)) => (Check::Available, Some(status)),
        Ok(None) => (Check::unknown("Cage 诊断未提供环境状态"), None),
        Err(error) => (Check::failure(error.code(), "无法读取 Cage 环境状态"), None),
    }
}

pub(super) fn cage_account_needs_attention(binary: &Path, budget: &ProbeBudget) -> bool {
    #[derive(Deserialize)]
    struct Account {
        exists: bool,
        unlocked: bool,
    }
    cage_call::<Account>(binary, &["call", "account.status"], budget)
        .is_ok_and(|account| !account.exists || !account.unlocked)
}
