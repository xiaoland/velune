mod pi_installation;
pub(crate) use pi_installation::PI_INSTALLATION_PROBE;
use pi_installation::resolve_pi_installation;
pub use pi_installation::{parse_pi_installation, resolve_pi_binary, resolve_pi_binary_at};

use crate::{
    execution::{ExecutableFile, ExecutionTarget, RuntimeEnvironmentSettings},
    native::{Error, Result},
    probe::ProbeBudget,
};
use regex::Regex;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
pub use velune_ai::Protocol;
pub use velune_conversation::RuntimeKind;
pub struct PermissionMode {
    pub id: &'static str,
    pub label: &'static str,
    pub detail: &'static str,
}
pub(crate) const CLAUDE_PERMISSION_MODES: &[PermissionMode] = &[
    PermissionMode {
        id: "manual",
        label: "Manual",
        detail: "需要权限的操作逐次询问",
    },
    PermissionMode {
        id: "acceptEdits",
        label: "Accept edits",
        detail: "自动接受文件编辑，其他需要权限的操作仍询问",
    },
    PermissionMode {
        id: "plan",
        label: "Plan",
        detail: "只分析并制定计划，不修改文件或执行操作",
    },
    PermissionMode {
        id: "auto",
        label: "Auto",
        detail: "由 Claude Code 的安全分类器决定放行或拦截",
    },
    PermissionMode {
        id: "dontAsk",
        label: "Don't ask",
        detail: "未预先允许的操作直接拒绝，不询问",
    },
    PermissionMode {
        id: "bypassPermissions",
        label: "Bypass permissions",
        detail: "跳过全部权限检查，请谨慎使用",
    },
];
const DEVIN_PERMISSION_MODES: &[PermissionMode] = &[
    PermissionMode {
        id: "accept-edits",
        label: "Code",
        detail: "自动接受文件编辑",
    },
    PermissionMode {
        id: "smart",
        label: "Smart",
        detail: "由 Devin 判断哪些操作需要确认",
    },
    PermissionMode {
        id: "ask",
        label: "Ask",
        detail: "需要权限的操作逐次询问",
    },
    PermissionMode {
        id: "plan",
        label: "Plan",
        detail: "分析并制定计划",
    },
    PermissionMode {
        id: "bypass",
        label: "Bypass Permissions",
        detail: "跳过权限检查",
    },
];
pub(crate) const CODEX_PERMISSION_MODES: &[PermissionMode] = &[
    PermissionMode {
        id: "read-only",
        label: "Read Only",
        detail: "可读取工作区文件；编辑文件或访问网络需要批准",
    },
    PermissionMode {
        id: "workspace",
        label: "Default",
        detail: "可读写工作区并运行命令；访问网络或编辑其他文件需要批准",
    },
    PermissionMode {
        id: "auto-review",
        label: "Auto-review",
        detail: "同 Default，需要批准的操作先由 Codex 自动审查",
    },
    PermissionMode {
        id: "full-access",
        label: "Full Access",
        detail: "无需批准即可编辑工作区外的文件和访问网络，请谨慎使用",
    },
];
pub enum Versions {
    Cli {
        minimum: &'static str,
        through: &'static str,
    },
    BundledCohubSdk,
    AcpProtocol(u64),
}
impl Versions {
    pub fn contains(&self, version: &str) -> bool {
        let Ok(version) = semver::Version::parse(version) else {
            return false;
        };
        let core = |v: &semver::Version| (v.major, v.minor, v.patch);
        match self {
            Self::Cli { minimum, through } => {
                let (Ok(minimum), Ok(through)) = (
                    semver::Version::parse(minimum),
                    semver::Version::parse(through),
                ) else {
                    return false;
                };
                core(&version) >= core(&minimum)
                    && (version.major, version.minor) <= (through.major, through.minor)
            }
            Self::BundledCohubSdk => false,
            Self::AcpProtocol(_) => false,
        }
    }
    pub fn describe(&self) -> String {
        match self {
            Self::Cli { minimum, through } => {
                let maximum = semver::Version::parse(through).expect("supported runtime version");
                format!("≥{minimum}, <{}.{}.0", maximum.major, maximum.minor + 1)
            }
            Self::BundledCohubSdk => format!("SDK {}", cohub_sdk_version()),
            Self::AcpProtocol(major) => format!("ACP {major}"),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResumeStrategy {
    Unsupported,
    Native,
    Message(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SideChatStrategy {
    Unsupported,
    CodexEphemeralThread,
    ClaudeSideQuestion,
    PiInMemory,
}

impl SideChatStrategy {
    pub fn is_supported(self) -> bool {
        self != Self::Unsupported
    }
}

pub struct RuntimeVariant {
    pub kind: RuntimeKind,
    pub family_id: &'static str,
    pub name: &'static str,
    pub versions: Versions,
    pub can_rename_conversations: bool,
    pub can_delete_conversations: bool,
    pub can_archive_conversations: bool,
    pub projectless_directories: &'static [&'static str],
    pub supported_protocols: &'static [Protocol],
    pub permission_modes: &'static [PermissionMode],
    pub resume: ResumeStrategy,
    pub side_chat: SideChatStrategy,
    pub can_compact: bool,
    pub persists_on_first_turn: bool,
    pub accepts_images: bool,
    pub names_conversations: bool,
    pub imports_context: bool,
}

#[derive(Debug, Clone)]
pub struct VersionOutOfRange {
    pub path: PathBuf,
    pub detected: String,
    pub supported: String,
}

impl RuntimeVariant {
    pub fn validate_version(
        &self,
        binary: &Path,
        version: String,
    ) -> std::result::Result<String, VersionOutOfRange> {
        if self.versions.contains(&version) {
            Ok(version)
        } else {
            Err(VersionOutOfRange {
                path: binary.to_owned(),
                detected: version,
                supported: self.versions.describe(),
            })
        }
    }
}
pub const PI_VERSIONS: Versions = Versions::Cli {
    minimum: "1.0.2",
    through: "1.4.0",
};
pub const CODEX_LATEST_SUPPORTED_VERSION: &str = "0.180.0";

pub const ANTIGRAVITY_FAMILY: &str = "antigravity";
pub const ANTIGRAVITY_ACP_MINIMUM: semver::Version = semver::Version::new(1, 5, 1);

pub fn supports_antigravity_acp(version: &str) -> bool {
    semver::Version::parse(version).is_ok_and(|version| version >= ANTIGRAVITY_ACP_MINIMUM)
}

const ACP_V1: RuntimeVariant = RuntimeVariant {
    kind: RuntimeKind::Acp,
    family_id: "acp",
    name: "ACP v1",
    versions: Versions::AcpProtocol(1),
    can_rename_conversations: false,
    can_delete_conversations: false,
    can_archive_conversations: false,
    projectless_directories: &[],
    supported_protocols: &[],
    permission_modes: &[],
    resume: ResumeStrategy::Unsupported,
    side_chat: SideChatStrategy::Unsupported,
    can_compact: false,
    persists_on_first_turn: false,
    accepts_images: true,
    names_conversations: false,
    imports_context: false,
};

const VARIANTS: &[RuntimeVariant] = &[
    ACP_V1,
    RuntimeVariant {
        kind: RuntimeKind::ClaudeCode,
        family_id: "claude-code",
        name: "Claude Code 2.1",
        versions: Versions::Cli {
            minimum: "2.1.286",
            through: "2.1.0",
        },
        can_rename_conversations: true,
        can_delete_conversations: false,
        can_archive_conversations: false,
        projectless_directories: &[],
        supported_protocols: &[Protocol::Messages],
        permission_modes: CLAUDE_PERMISSION_MODES,
        resume: ResumeStrategy::Native,
        side_chat: SideChatStrategy::ClaudeSideQuestion,
        can_compact: true,
        persists_on_first_turn: true,
        accepts_images: true,
        names_conversations: false,
        imports_context: true,
    },
    RuntimeVariant {
        kind: RuntimeKind::Pi,
        family_id: "pi",
        name: "Pi Agent 1.4",
        versions: PI_VERSIONS,
        can_rename_conversations: true,
        can_delete_conversations: true,
        can_archive_conversations: false,
        projectless_directories: &[],
        supported_protocols: &[
            Protocol::ChatCompletions,
            Protocol::Responses,
            Protocol::Messages,
            Protocol::Gemini,
        ],
        permission_modes: &[],
        resume: ResumeStrategy::Message("continue"),
        side_chat: SideChatStrategy::PiInMemory,
        can_compact: true,
        persists_on_first_turn: true,
        accepts_images: true,
        names_conversations: false,
        imports_context: true,
    },
    RuntimeVariant {
        kind: RuntimeKind::Codex166,
        family_id: "codex",
        name: "Codex",
        versions: Versions::Cli {
            minimum: "0.166.0",
            through: CODEX_LATEST_SUPPORTED_VERSION,
        },
        can_rename_conversations: true,
        can_delete_conversations: true,
        can_archive_conversations: true,
        projectless_directories: &["Documents/Codex"],
        supported_protocols: &[Protocol::Responses],
        permission_modes: CODEX_PERMISSION_MODES,
        resume: ResumeStrategy::Native,
        side_chat: SideChatStrategy::CodexEphemeralThread,
        can_compact: true,
        persists_on_first_turn: true,
        accepts_images: true,
        names_conversations: true,
        imports_context: true,
    },
    RuntimeVariant {
        kind: RuntimeKind::DeepSeek,
        family_id: "deepseek-harness",
        name: "DeepSeek Harness 0.2",
        versions: Versions::Cli {
            minimum: "0.2.0-rc.2",
            through: "0.2.0",
        },
        can_rename_conversations: false,
        can_delete_conversations: false,
        can_archive_conversations: false,
        projectless_directories: &[],
        supported_protocols: &[
            Protocol::ChatCompletions,
            Protocol::Responses,
            Protocol::Messages,
        ],
        permission_modes: &[],
        resume: ResumeStrategy::Unsupported,
        side_chat: SideChatStrategy::Unsupported,
        can_compact: false,
        persists_on_first_turn: false,
        accepts_images: false,
        names_conversations: false,
        imports_context: false,
    },
    RuntimeVariant {
        kind: RuntimeKind::Devin,
        family_id: "devin",
        name: "Devin",
        permission_modes: DEVIN_PERMISSION_MODES,
        ..ACP_V1
    },
    RuntimeVariant {
        kind: RuntimeKind::Cohub,
        family_id: "cohub",
        name: "Cohub",
        versions: Versions::BundledCohubSdk,
        can_rename_conversations: true,
        can_delete_conversations: false,
        can_archive_conversations: true,
        projectless_directories: &[],
        supported_protocols: &[],
        permission_modes: &[],
        resume: ResumeStrategy::Unsupported,
        side_chat: SideChatStrategy::Unsupported,
        can_compact: false,
        persists_on_first_turn: true,
        accepts_images: true,
        names_conversations: false,
        imports_context: false,
    },
];
impl RuntimeVariant {
    pub fn executable(&self) -> Option<(&'static str, &'static str)> {
        match (self.kind.executable_command(), &self.versions) {
            (Some(command), Versions::Cli { minimum, .. }) => Some((command, minimum)),
            (Some(command), Versions::AcpProtocol(_)) => Some((command, "")),
            _ => None,
        }
    }
}

fn cohub_sdk_version() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| {
        let lock: serde_json::Value =
            serde_json::from_str(include_str!("../runtime-support/package-lock.json"))
                .expect("valid runtime support lock");
        lock["packages"]["node_modules/@neta-art/cohub"]["version"]
            .as_str()
            .expect("locked Cohub SDK")
            .to_owned()
    })
}

pub fn variants() -> &'static [RuntimeVariant] {
    VARIANTS
}
pub fn variant(kind: RuntimeKind) -> &'static RuntimeVariant {
    VARIANTS
        .iter()
        .find(|v| v.kind == kind)
        .expect("every runtime kind has a variant")
}
pub fn check_version(
    kind: RuntimeKind,
    binary: &Path,
    node_binary: Option<&Path>,
) -> Result<String> {
    check_version_at(
        kind,
        binary,
        node_binary,
        &crate::execution::ExecutionTarget::Local,
        None,
        &RuntimeEnvironmentSettings::default(),
    )
}
pub fn check_version_at(
    kind: RuntimeKind,
    binary: &Path,
    node_binary: Option<&Path>,
    execution: &crate::execution::ExecutionTarget,
    os_home: Option<&Path>,
    settings: &RuntimeEnvironmentSettings,
) -> Result<String> {
    let adapter = variant(kind);
    if matches!(adapter.versions, Versions::BundledCohubSdk) {
        return Ok(cohub_sdk_version().to_owned());
    }
    let version = probe_version_at(
        adapter.family_id,
        binary,
        node_binary,
        execution,
        os_home,
        settings,
    )?;
    adapter
        .validate_version(binary, version)
        .map_err(|version| {
            Error::new(format!(
                "运行时版本 {} 不在 {} 的兼容范围（{}）内；请选择对应版本的运行时类型。",
                version.detected, adapter.name, version.supported
            ))
            .with_version_out_of_range(version)
        })
}

#[derive(Clone, Copy)]
pub enum VersionProbeStage {
    PiInstallation,
    BinaryVersion,
}

struct VersionProbe<'a> {
    target: &'a ExecutionTarget,
    home: Option<&'a Path>,
    settings: &'a RuntimeEnvironmentSettings,
    budget_for: &'a dyn Fn(VersionProbeStage) -> ProbeBudget,
}

impl VersionProbe<'_> {
    fn output(
        &self,
        stage: VersionProbeStage,
        command: std::process::Command,
        source: Option<&str>,
    ) -> crate::execution::Result<Vec<u8>> {
        self.target.probe_output_with_settings(
            command,
            source.map(|source| source.as_bytes().to_vec()),
            self.home,
            self.settings,
            &(self.budget_for)(stage),
        )
    }
}

fn version_budget() -> ProbeBudget {
    ProbeBudget::new(crate::native::rpc::CONTROL_TIMEOUT)
}

pub struct InstallationProbe {
    pub binary: PathBuf,
    pub version: Result<String>,
    pub file: Option<ExecutableFile>,
}

pub fn probe_installation(
    family_id: &str,
    binary: &Path,
    node_binary: Option<&Path>,
) -> InstallationProbe {
    probe_installation_at(
        family_id,
        binary,
        node_binary,
        &ExecutionTarget::Local,
        &RuntimeEnvironmentSettings::default(),
        &version_budget(),
    )
}

pub fn probe_installation_at(
    family_id: &str,
    binary: &Path,
    node_binary: Option<&Path>,
    target: &ExecutionTarget,
    settings: &RuntimeEnvironmentSettings,
    budget: &ProbeBudget,
) -> InstallationProbe {
    probe_installation_at_home(
        family_id,
        binary,
        node_binary,
        target,
        None,
        settings,
        budget,
    )
}

pub fn probe_installation_at_home(
    family_id: &str,
    binary: &Path,
    node_binary: Option<&Path>,
    target: &ExecutionTarget,
    home: Option<&Path>,
    settings: &RuntimeEnvironmentSettings,
    budget: &ProbeBudget,
) -> InstallationProbe {
    probe_installation_by_stage(
        family_id,
        binary,
        node_binary,
        target,
        home,
        settings,
        |_| budget.clone(),
    )
}

pub fn probe_installation_by_stage(
    family_id: &str,
    binary: &Path,
    node_binary: Option<&Path>,
    target: &ExecutionTarget,
    home: Option<&Path>,
    settings: &RuntimeEnvironmentSettings,
    budget_for: impl Fn(VersionProbeStage) -> ProbeBudget,
) -> InstallationProbe {
    let mut binary = Cow::Borrowed(binary);
    let probe = VersionProbe {
        target,
        home,
        settings,
        budget_for: &budget_for,
    };
    let mut file = None;
    let version = probe_version_for_binary(family_id, &mut binary, node_binary, &probe, &mut file);
    InstallationProbe {
        binary: binary.into_owned(),
        version,
        file,
    }
}

pub fn probe_version(family_id: &str, binary: &Path, node_binary: Option<&Path>) -> Result<String> {
    probe_version_at(
        family_id,
        binary,
        node_binary,
        &crate::execution::ExecutionTarget::Local,
        None,
        &RuntimeEnvironmentSettings::default(),
    )
}
pub fn probe_version_at(
    family_id: &str,
    binary: &Path,
    node_binary: Option<&Path>,
    execution: &crate::execution::ExecutionTarget,
    os_home: Option<&Path>,
    settings: &RuntimeEnvironmentSettings,
) -> Result<String> {
    let budget = version_budget();
    let probe = VersionProbe {
        target: execution,
        home: os_home,
        settings,
        budget_for: &|_| budget.clone(),
    };
    probe_version_for_binary(
        family_id,
        &mut Cow::Borrowed(binary),
        node_binary,
        &probe,
        &mut None,
    )
}

fn probe_version_for_binary(
    family_id: &str,
    binary: &mut Cow<'_, Path>,
    node_binary: Option<&Path>,
    probe: &VersionProbe<'_>,
    file: &mut Option<ExecutableFile>,
) -> Result<String> {
    let family = VARIANTS.iter().find(|v| v.family_id == family_id);
    if family_id != ANTIGRAVITY_FAMILY && family.is_none() {
        return Err(Error::new("未知运行时系列"));
    }
    if family.is_some_and(|v| matches!(v.versions, Versions::AcpProtocol(_))) {
        return Err(Error::with_code(
            "ACP 通过 acp::Client::connect 的 initialize 握手检查协议版本，不执行 CLI 版本探测",
            "unsupported",
        ));
    }
    if family_id == "cohub" {
        return Ok(cohub_sdk_version().to_owned());
    }
    if probe.target.validate_path(binary).is_err()
        || node_binary.is_some_and(|p| probe.target.validate_path(p).is_err())
    {
        return Err(Error::new("运行时可执行文件必须为绝对路径"));
    }
    if family_id == "pi" {
        let (entry, stamp) = resolve_pi_installation(
            binary,
            node_binary.ok_or_else(|| Error::new("Pi 需要配置 Node 可执行文件"))?,
            probe,
        )?;
        *binary = Cow::Owned(entry);
        *file = stamp;
    }
    let binary = binary.as_ref();
    let uses_node = !matches!(family_id, "codex" | "claude-code" | ANTIGRAVITY_FAMILY);
    let mut command = if !uses_node {
        velune_process::command(binary)
    } else if let Some(node) = node_binary {
        let mut command = velune_process::command(node);
        command.arg(binary);
        command
    } else {
        return Err(Error::new("此运行时需要配置 Node 可执行文件"));
    };
    command.arg("--version");
    let bytes = probe
        .output(VersionProbeStage::BinaryVersion, command, None)
        .map_err(Error::from)
        .map_err(|error| {
            tracing::warn!(
                runtime_family = family_id,
                code = error.code(),
                phase = "version",
                "runtime version probe failed"
            );
            if error.code() == "process_exit" {
                let detail = if uses_node {
                    "公开版本命令执行失败，请检查外部安装是否完整及 Node 版本"
                } else {
                    "公开版本命令执行失败，请检查外部安装是否完整"
                };
                Error::with_code(detail, "version_probe_failed")
            } else {
                error
            }
        })?;
    parse_cli_version(&bytes)
}

pub fn parse_cli_version(bytes: &[u8]) -> Result<String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| Error::new(format!("运行时版本不是有效文本：{error}")))?;
    let extractor = Regex::new(r"\b[0-9]+\.[0-9]+\.[0-9]+(?:-[A-Za-z0-9.-]+)?\b")
        .map_err(|error| Error::new(format!("运行时版本规则无效：{error}")))?;
    let versions = extractor
        .find_iter(text)
        .map(|m| m.as_str())
        .collect::<Vec<_>>();
    if versions.len() != 1 {
        return Err(Error::new("无法唯一识别运行时版本"));
    }
    let version = versions[0];
    Ok(version.into())
}

pub fn matching_variant(family_id: &str, version: &str) -> Option<&'static RuntimeVariant> {
    VARIANTS
        .iter()
        .find(|v| v.family_id == family_id && v.versions.contains(version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_matrix_covers_every_kind() {
        let rows: Vec<_> = RuntimeKind::ALL
            .into_iter()
            .map(|kind| {
                let v = variant(kind);
                (
                    kind,
                    v.can_rename_conversations,
                    v.can_delete_conversations,
                    v.can_archive_conversations,
                    v.side_chat.is_supported(),
                    v.can_compact,
                    v.persists_on_first_turn,
                    v.accepts_images,
                    v.names_conversations,
                    v.imports_context,
                )
            })
            .collect();
        use RuntimeKind::*;
        assert_eq!(
            rows,
            [
                (
                    Acp, false, false, false, false, false, false, true, false, false
                ),
                (
                    ClaudeCode, true, false, false, true, true, true, true, false, true
                ),
                (Pi, true, true, false, true, true, true, true, false, true),
                (
                    Codex166, true, true, true, true, true, true, true, true, true
                ),
                (
                    DeepSeek, false, false, false, false, false, false, false, false, false
                ),
                (
                    Devin, false, false, false, false, false, false, true, false, false
                ),
                (
                    Cohub, true, false, true, false, false, true, true, false, false
                ),
            ]
        );
        assert_eq!(variants().len(), RuntimeKind::ALL.len());
    }
}
