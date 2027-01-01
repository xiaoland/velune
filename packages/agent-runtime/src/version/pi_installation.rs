use super::*;

pub fn resolve_pi_binary(binary: &Path, node: &Path) -> Result<PathBuf> {
    resolve_pi_binary_at(
        binary,
        node,
        &crate::execution::ExecutionTarget::Local,
        None,
        &RuntimeEnvironmentSettings::default(),
    )
}
pub fn resolve_pi_binary_at(
    binary: &Path,
    node: &Path,
    execution: &crate::execution::ExecutionTarget,
    os_home: Option<&Path>,
    settings: &RuntimeEnvironmentSettings,
) -> Result<PathBuf> {
    let budget = version_budget();
    resolve_pi_installation(
        binary,
        node,
        &VersionProbe {
            target: execution,
            home: os_home,
            settings,
            budget_for: &|_| budget.clone(),
        },
    )
    .map(|(binary, _)| binary)
}

pub(crate) const PI_INSTALLATION_PROBE: &str = concat!(
    include_str!("../../resources/pi_sdk.mjs"),
    r#"
import {statSync} from "node:fs";
try {
  const installation = resolvePiInstallation(process.argv[2]);
  const stat = statSync(installation.cli, {bigint:true});
  const stamp = [stat.dev, stat.ino, stat.size, stat.mtimeNs].map(String);
  console.log(JSON.stringify({binary:installation.cli, stamp}));
} catch (error) {
  console.log(JSON.stringify({error:error?.code ?? "sdk_resolution_failed", detail:error?.stack ?? error?.message ?? String(error), configuredBinary:process.argv[2], path:error?.path ?? null}));
}
"#
);

pub(super) fn resolve_pi_installation(
    binary: &Path,
    node: &Path,
    probe: &VersionProbe<'_>,
) -> Result<(PathBuf, Option<ExecutableFile>)> {
    if probe.target.validate_path(binary).is_err() || probe.target.validate_path(node).is_err() {
        return Err(Error::new("Pi 与 Node 入口必须为绝对路径"));
    }
    let mut command = velune_process::command(node);
    command.args(["--input-type=module", "-"]).arg(binary);
    let output = probe.output(
        VersionProbeStage::PiInstallation,
        command,
        Some(PI_INSTALLATION_PROBE),
    )?;
    let value = serde_json::from_slice(&output)
        .map_err(|error| Error::new(format!("Pi 安装解析未返回有效结果：{error}")))?;
    parse_pi_installation(binary, probe.target, &value)
}

pub fn parse_pi_installation(
    binary: &Path,
    target: &ExecutionTarget,
    value: &serde_json::Value,
) -> Result<(PathBuf, Option<ExecutableFile>)> {
    if let Some(binary) = value["binary"]
        .as_str()
        .filter(|path| target.validate_path(Path::new(path)).is_ok())
    {
        let path = PathBuf::from(binary);
        let file = if target.is_local() {
            ExecutableFile::local(path.clone())
        } else {
            serde_json::from_value(value["stamp"].clone())
                .ok()
                .and_then(|stamp| ExecutableFile::from_pi_stat(path.clone(), stamp))
        };
        return Ok((path, file));
    }
    let (message, code) = match value["error"].as_str() {
        Some("sdk_entrypoint_missing") => (
            "Pi 安装入口缺失或启动链接已失效，请修复外部安装后重试",
            "entrypoint_missing",
        ),
        Some("sdk_source_not_found") => (
            "无法找到此入口所属的 Pi 安装包，请选择已安装的 Pi CLI",
            "package_missing",
        ),
        Some("sdk_launcher_unsupported") => (
            "无法解析此 Pi 启动脚本，请手动选择安装包中的 CLI",
            "launcher_unsupported",
        ),
        Some("invalid_sdk_manifest") => (
            "Pi 安装包描述或 CLI 关联无效，请检查外部安装",
            "invalid_package",
        ),
        Some(error) => (error, "installation_resolution_failed"),
        None => (
            "无法解析 Pi 安装，请检查入口与 Node 配置",
            "installation_resolution_failed",
        ),
    };
    let detail = value["detail"].as_str().unwrap_or("");
    let configured = value["configuredBinary"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| binary.to_string_lossy().into_owned());
    tracing::warn!(
        runtime_family = "pi",
        code,
        phase = "installation",
        configured_binary = %configured,
        detail = %detail,
        "runtime discovery failed"
    );
    Err(Error::with_code(
        format!("{message}；configuredBinary={configured}；cause={detail}"),
        code,
    ))
}
