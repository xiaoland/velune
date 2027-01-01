use crate::{FailureClass, LocalizedText, RecoveryAction, RecoveryContext, UserFacing};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use velune_conversation::RuntimeKind;

pub const FOLLOW_SEARCH: &str = "search";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ExecutableField {
    Binary,
    NodeBinary,
}

impl ExecutableField {
    pub fn key(self) -> &'static str {
        match self {
            Self::Binary => "binary",
            Self::NodeBinary => "nodeBinary",
        }
    }

    pub fn command(self, kind: RuntimeKind) -> Option<&'static str> {
        match self {
            Self::Binary => kind.executable_command(),
            Self::NodeBinary if !kind.uses_acp_client() => Some("node"),
            Self::NodeBinary => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum ExecutableSource {
    Pinned,
    Search,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedExecutable {
    pub field: ExecutableField,
    pub path: String,
    pub version: Option<String>,
    pub source: ExecutableSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecutableFailure {
    PinnedPathMissing {
        field: ExecutableField,
        path: String,
    },
    NotExecutable {
        field: ExecutableField,
        path: String,
    },
    SearchNotFound {
        field: ExecutableField,
        command: String,
    },
    VersionOutOfRange {
        field: ExecutableField,
        path: String,
        detected: String,
        supported: String,
    },
    NodeMissing {
        field: ExecutableField,
        path: Option<String>,
    },
    NodeVersionUnsupported {
        field: ExecutableField,
        path: String,
        detected: String,
        required: String,
    },
    ProbeTimeout {
        field: ExecutableField,
        path: Option<String>,
    },
    InstallationInvalid {
        field: ExecutableField,
        path: String,
        code: String,
        detail: String,
    },
    VersionProbeFailed {
        field: ExecutableField,
        path: String,
        detail: String,
    },
    AuthenticationRequired {
        detail: String,
    },
    Unknown {
        detail: String,
    },
}

impl ExecutableFailure {
    pub fn class(&self) -> FailureClass {
        match self {
            Self::PinnedPathMissing { .. }
            | Self::SearchNotFound { .. }
            | Self::NodeMissing { .. }
            | Self::ProbeTimeout { .. }
            | Self::InstallationInvalid { .. }
            | Self::VersionProbeFailed { .. } => FailureClass::Unavailable,
            Self::NotExecutable { .. } => FailureClass::Io,
            Self::VersionOutOfRange { .. } | Self::NodeVersionUnsupported { .. } => {
                FailureClass::Unsupported
            }
            Self::AuthenticationRequired { .. } => FailureClass::NeedsAuth,
            Self::Unknown { .. } => FailureClass::Defect,
        }
    }

    fn explanation(&self) -> Option<LocalizedText> {
        Some(match self {
            Self::PinnedPathMissing { path, .. } => LocalizedText::new(
                "设置中指定的程序已不存在：{0}。请重新选择。",
                [path.clone()],
            ),
            Self::NotExecutable { path, .. } => LocalizedText::new(
                "所选文件无法执行：{0}。请检查权限或重新选择。",
                [path.clone()],
            ),
            Self::SearchNotFound { command, .. } => LocalizedText::new(
                "在搜索路径中找不到 {0}。请安装后重新检测，或在设置中指定程序。",
                [command.clone()],
            ),
            Self::VersionOutOfRange {
                detected,
                supported,
                ..
            } => LocalizedText::new(
                "检测到版本 {0}，需要 {1}。请安装受支持的版本。",
                [detected.clone(), supported.clone()],
            ),
            Self::NodeMissing { .. } => LocalizedText::plain("找不到 Node。请安装后重新检测。"),
            Self::NodeVersionUnsupported {
                detected, required, ..
            } => LocalizedText::new(
                "检测到 Node {0}，需要 {1}。请升级 Node 后重新检测。",
                [detected.clone(), required.clone()],
            ),
            Self::ProbeTimeout { .. } => LocalizedText::plain("等待代理程序回应超时。请稍后重试。"),
            Self::InstallationInvalid { .. } | Self::VersionProbeFailed { .. } => {
                LocalizedText::plain("无法验证代理程序的安装。请重新安装后重新检测。")
            }
            Self::AuthenticationRequired { .. } | Self::Unknown { .. } => return None,
        })
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::PinnedPathMissing { .. } => "pinned_path_missing",
            Self::NotExecutable { .. } => "not_executable",
            Self::SearchNotFound { .. } => "search_not_found",
            Self::VersionOutOfRange { .. } => "version_out_of_range",
            Self::NodeMissing { .. } => "node_missing",
            Self::NodeVersionUnsupported { .. } => "node_version_unsupported",
            Self::ProbeTimeout { .. } => "probe_timeout",
            Self::InstallationInvalid { .. } => "installation_invalid",
            Self::VersionProbeFailed { .. } => "version_probe_failed",
            Self::AuthenticationRequired { .. } => "authentication_required",
            Self::Unknown { .. } => "unknown",
        }
    }

    /// Identity within one runtime. Free-form diagnostics can change between probes.
    pub fn observation_key(&self) -> Option<String> {
        use ExecutableFailure::*;
        use serde_json::json;
        let fields = match self {
            PinnedPathMissing { field, path }
            | NotExecutable { field, path }
            | VersionProbeFailed { field, path, .. } => json!([field.key(), path]),
            SearchNotFound { field, command } => json!([field.key(), command]),
            VersionOutOfRange {
                field,
                path,
                detected,
                supported,
            }
            | NodeVersionUnsupported {
                field,
                path,
                detected,
                required: supported,
            } => {
                json!([field.key(), path, detected, supported])
            }
            NodeMissing { field, path } | ProbeTimeout { field, path } => {
                json!([field.key(), path])
            }
            InstallationInvalid {
                field, path, code, ..
            } => json!([field.key(), path, code]),
            AuthenticationRequired { .. } | Unknown { .. } => return None,
        };
        Some(json!([self.code(), fields]).to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum ExecutableRemedy {
    Redetect,
    ChooseExecutable,
    Retry,
    SignIn,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HarnessExecutableHealth {
    Available {
        resolved: Vec<ResolvedExecutable>,
    },
    Unavailable {
        reason: ExecutableFailure,
        actions: Vec<ExecutableRemedy>,
        message: String,
        #[serde(default, rename = "class", skip_serializing_if = "Option::is_none")]
        failure_class: Option<FailureClass>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        user_facing: Option<Box<UserFacing>>,
    },
}

impl HarnessExecutableHealth {
    pub fn failure_class(&self) -> Option<FailureClass> {
        match self {
            Self::Available { .. } => None,
            Self::Unavailable {
                reason,
                failure_class,
                ..
            } => Some(failure_class.unwrap_or_else(|| reason.class())),
        }
    }

    pub fn unavailable(reason: ExecutableFailure) -> Self {
        use ExecutableFailure::*;
        use ExecutableRemedy::*;
        let (message, actions) = match &reason {
            PinnedPathMissing { .. } => ("固定的程序路径已失效", vec![Redetect, ChooseExecutable]),
            NotExecutable { .. } => ("所选文件无法执行", vec![Redetect, ChooseExecutable]),
            SearchNotFound { .. } => ("在搜索路径中找不到程序", vec![Redetect, ChooseExecutable]),
            VersionOutOfRange { .. } => (
                "检测到的程序版本超出支持范围",
                vec![Redetect, ChooseExecutable],
            ),
            NodeMissing { .. } => ("找不到 Node", vec![Redetect, ChooseExecutable]),
            NodeVersionUnsupported { .. } => (
                "检测到的 Node 版本超出支持范围",
                vec![Redetect, ChooseExecutable],
            ),
            ProbeTimeout { .. } => ("探测程序超时", vec![Retry, Redetect]),
            InstallationInvalid { .. } | VersionProbeFailed { .. } => {
                ("无法验证程序安装", vec![Redetect, ChooseExecutable])
            }
            AuthenticationRequired { .. } => ("请登录后读取会话", vec![SignIn]),
            Unknown { .. } => ("无法读取会话历史", vec![Retry]),
        };
        let class = reason.class();
        let mut health = Self::Unavailable {
            failure_class: Some(class),
            user_facing: None,
            reason,
            actions,
            message: message.into(),
        };
        health.set_user_facing(LocalizedText::plain("检查代理程序"), None);
        health
    }

    pub fn for_runtime(mut self, runtime: &crate::RuntimeInstance) -> Self {
        self.set_user_facing(
            LocalizedText::new("检查代理程序：{0}", [runtime.name.clone()]),
            Some(&runtime.id),
        );
        self
    }

    pub fn with_recovery_target(mut self, target: &str) -> Self {
        if let Self::Unavailable {
            user_facing: Some(copy),
            ..
        } = &self
        {
            self.set_user_facing(copy.title.clone(), Some(target));
        }
        self
    }

    fn set_user_facing(&mut self, title: LocalizedText, target: Option<&str>) {
        let Some(class) = self.failure_class() else {
            return;
        };
        if let Self::Unavailable {
            reason,
            actions,
            user_facing,
            ..
        } = self
        {
            let mut copy = UserFacing::for_class(
                title,
                class,
                None,
                RecoveryContext {
                    target,
                    ..RecoveryContext::default()
                },
            );
            if let Some(explanation) = reason.explanation() {
                copy.explanation = explanation;
            }
            if let Some(target) = target
                && actions.contains(&ExecutableRemedy::ChooseExecutable)
            {
                copy.recovery.push(RecoveryAction::OpenSettings {
                    target: target.into(),
                });
            }
            *user_facing = Some(Box::new(copy));
        }
    }

    pub fn unknown(detail: impl Into<String>) -> Self {
        Self::unavailable(ExecutableFailure::Unknown {
            detail: detail.into(),
        })
    }
}

impl HarnessExecutableHealth {
    pub fn diagnostic(&self) -> Option<crate::Failure> {
        use ExecutableFailure::*;
        let Self::Unavailable {
            reason, message, ..
        } = self
        else {
            return None;
        };
        let context = match reason {
            PinnedPathMissing { path, .. } | NotExecutable { path, .. } => path.clone(),
            SearchNotFound { command, .. } => command.clone(),
            VersionOutOfRange {
                path,
                detected,
                supported,
                ..
            } => {
                format!("{path}（{detected}，支持 {supported}）")
            }
            NodeVersionUnsupported {
                path,
                detected,
                required,
                ..
            } => {
                format!("{path}（{detected}，要求 {required}）")
            }
            NodeMissing { path, .. } => path.clone().unwrap_or_default(),
            ProbeTimeout { field, path } => {
                let field = match field {
                    ExecutableField::Binary => "代理入口",
                    ExecutableField::NodeBinary => "Node",
                };
                path.as_ref()
                    .map_or_else(|| field.into(), |path| format!("{field}（{path}）"))
            }
            InstallationInvalid { path, detail, .. } | VersionProbeFailed { path, detail, .. } => {
                format!("{path}；{detail}")
            }
            AuthenticationRequired { detail } | Unknown { detail } => detail.clone(),
        };
        let mut failure = crate::Failure::new(
            self.failure_class().unwrap_or_else(|| reason.class()),
            if context.is_empty() {
                message.clone()
            } else {
                format!("{message}：{context}")
            },
        );
        failure.code = reason.code().into();
        failure.phase = "executable_resolution".into();
        Some(failure)
    }
}

impl std::fmt::Display for HarnessExecutableHealth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.diagnostic() {
            Some(failure) => write!(f, "{failure}"),
            None => write!(f, "运行时入口可用"),
        }
    }
}

pub type HarnessExecutableHealthMap = HashMap<String, HarnessExecutableHealth>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ExecutableCandidate {
    pub path: String,
    pub version: Option<String>,
    pub supported: bool,
    pub reason: Option<ExecutableFailure>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_version_copy_names_versions_and_offers_settings() {
        let runtime = crate::RuntimeInstance {
            enabled: true,
            id: "codex-main".into(),
            name: "Codex".into(),
            type_id: RuntimeKind::Codex166,
            gateway_id: "default".into(),
            settings: Default::default(),
        };
        let health = HarnessExecutableHealth::unavailable(ExecutableFailure::VersionOutOfRange {
            field: ExecutableField::Binary,
            path: "/opt/codex".into(),
            detected: "0.178.0-alpha.5".into(),
            supported: ">=0.120, <0.170".into(),
        })
        .for_runtime(&runtime);
        let HarnessExecutableHealth::Unavailable {
            failure_class,
            user_facing: Some(copy),
            ..
        } = health
        else {
            panic!("missing copy");
        };
        assert_eq!(failure_class, Some(FailureClass::Unsupported));
        assert_eq!(copy.title.args, ["Codex"]);
        assert_eq!(
            copy.explanation.args,
            ["0.178.0-alpha.5", ">=0.120, <0.170"]
        );
        assert_eq!(
            copy.recovery,
            [RecoveryAction::OpenSettings {
                target: "codex-main".into()
            }]
        );
    }
}
