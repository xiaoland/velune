use crate::{HistoryFailure, RuntimeManagementErrorCode};
use std::{any::Any, fmt::Display, panic::Location};
use velune_agent_runtime::{history::HistoryError, version::VersionOutOfRange};
use velune_application_api::{
    ExecutableFailure, ExecutableField, Failure, FailureClass, FailureDiagnostics,
    HarnessExecutableHealth,
};

type Origin = &'static Location<'static>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Contract(#[source] Failure),
    #[error("{0}")]
    ProviderImport(
        #[source] velune_agent_runtime::provider_source::SourceReadError,
        Origin,
    ),
    #[error("{0}")]
    History(#[source] HistoryError, Origin),
    #[error("{0}")]
    RuntimeManagement(#[source] velune_agent_runtime::management::Error, Origin),
    #[error("{0}")]
    Executable(Box<HarnessExecutableHealth>, FailureDiagnostics),
    #[error("invalid application operation: {0}")]
    Invalid(String, FailureDiagnostics, FailureClass, Option<String>),
    #[error("{detail}")]
    RateLimited {
        detail: String,
        reset_unix_ms: i64,
        origin: Origin,
    },
    #[error("unsupported application operation: {0}")]
    Unsupported(String, Origin),
    #[error("子 Agent 仍在运行；请等待其结束，或先停止子 Agent")]
    OutstandingWork(Origin),
    #[error("会话正在运行；请等当前 turn 结束后重试")]
    Busy(Origin),
    #[error("application I/O failed: {0}")]
    Io(#[source] std::io::Error, Origin),
    #[error("application JSON failed: {0}")]
    Json(#[source] serde_json::Error, Origin),
}

macro_rules! locate_conversions {
    ($($variant:ident($cause:ty)),+ $(,)?) => {
        $(impl From<$cause> for Error {
            #[track_caller]
            fn from(cause: $cause) -> Self {
                Self::$variant(cause, Location::caller())
            }
        })+
    };
}

locate_conversions!(
    ProviderImport(velune_agent_runtime::provider_source::SourceReadError),
    RuntimeManagement(velune_agent_runtime::management::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
);

pub(crate) fn executable_version_failure(version: &VersionOutOfRange) -> ExecutableFailure {
    ExecutableFailure::VersionOutOfRange {
        field: ExecutableField::Binary,
        path: version.path.to_string_lossy().into_owned(),
        detected: version.detected.clone(),
        supported: version.supported.clone(),
    }
}

impl From<HistoryError> for Error {
    #[track_caller]
    fn from(error: HistoryError) -> Self {
        if let Some(version) = error.version_out_of_range() {
            return Self::executable(HarnessExecutableHealth::unavailable(
                executable_version_failure(version),
            ));
        }
        Self::History(error, Location::caller())
    }
}

impl From<Failure> for Error {
    #[track_caller]
    fn from(mut failure: Failure) -> Self {
        if failure.diagnostics.origin().is_none() {
            failure.diagnostics = FailureDiagnostics::capture();
        }
        Self::Contract(failure)
    }
}
impl Error {
    #[track_caller]
    pub(crate) fn native_history(
        context: &str,
        error: velune_agent_runtime::native::Error,
    ) -> Self {
        if let Some(version) = error.version_out_of_range() {
            return Self::executable(HarnessExecutableHealth::unavailable(
                executable_version_failure(version),
            ));
        }
        let code = error.code();
        let (message, diagnostics) = Self::context_parts(context, error.to_string());
        let mut failure = Failure::new(Self::native_class(&error), message);
        failure.code = code.into();
        failure.phase = "history".into();
        failure.diagnostics = diagnostics;
        Self::Contract(failure)
    }

    pub(crate) fn history_failure(
        &self,
        runtime_id: String,
        stage: velune_application_api::HistoryReadStage,
        conversation_id: Option<String>,
    ) -> HistoryFailure {
        use velune_application_api::{
            HistoryReadStage as Stage, LocalizedText, RecoveryContext, UserFacing,
        };
        let mut failure = Failure::from(self);
        let health = match self {
            Self::Executable(health, _) => {
                Some(health.as_ref().clone().with_recovery_target(&runtime_id))
            }
            _ if failure.class() == FailureClass::NeedsAuth => Some(
                HarnessExecutableHealth::unavailable(ExecutableFailure::AuthenticationRequired {
                    detail: failure.message.clone(),
                }),
            ),
            _ => None,
        };
        if matches!(failure.phase.as_str(), "application" | "history") {
            failure.phase = stage.phase().into();
        }
        let title = match stage {
            Stage::Index => LocalizedText::plain("读取会话列表"),
            Stage::Summary => LocalizedText::plain("读取会话摘要"),
            Stage::Archive => LocalizedText::plain("读取已归档会话"),
            Stage::LinkedSegment => LocalizedText::plain("读取关联会话"),
            Stage::Lookup => LocalizedText::plain("查找会话"),
        };
        let mut copy = UserFacing::for_failure(
            &failure,
            title,
            RecoveryContext {
                target: Some(&runtime_id),
                conversation_id: conversation_id.as_deref(),
            },
        );
        // The executable check knows why the agent can't be reached and how to fix it.
        if let Some(HarnessExecutableHealth::Unavailable {
            user_facing: Some(executable),
            ..
        }) = &health
        {
            copy.explanation = executable.explanation.clone();
            copy.recovery = executable.recovery.clone();
        }
        HistoryFailure {
            runtime_id,
            stage,
            conversation_id,
            failure,
            health,
            user_facing: Some(copy),
        }
    }

    fn diagnostics(&self) -> FailureDiagnostics {
        match self {
            Self::Contract(failure) => failure.diagnostics.clone(),
            Self::Invalid(_, diagnostics, ..) | Self::Executable(_, diagnostics) => {
                diagnostics.clone()
            }
            Self::ProviderImport(_, origin)
            | Self::History(_, origin)
            | Self::RuntimeManagement(_, origin)
            | Self::RateLimited { origin, .. }
            | Self::Unsupported(_, origin)
            | Self::OutstandingWork(origin)
            | Self::Busy(origin)
            | Self::Io(_, origin)
            | Self::Json(_, origin) => FailureDiagnostics::at(origin),
        }
    }

    pub(crate) fn class(&self) -> FailureClass {
        use FailureClass as Class;
        match self {
            Self::Contract(failure) => failure.class(),
            Self::Invalid(_, _, class, _) => *class,
            Self::Executable(health, _) => health.failure_class().unwrap_or_default(),
            Self::RateLimited { .. } => Class::Unavailable,
            Self::Unsupported(..) => Class::Unsupported,
            Self::OutstandingWork(_) | Self::Busy(_) => Class::Busy,
            Self::Io(..) => Class::Io,
            Self::Json(..) => Class::Defect,
            Self::History(error, _) => Self::history_class(error),
            Self::ProviderImport(error, _) => Self::provider_import_class(error),
            Self::RuntimeManagement(error, _) => Self::management_class(error),
        }
    }

    fn history_class(error: &velune_agent_runtime::history::HistoryError) -> FailureClass {
        use velune_agent_runtime::history::HistoryFailureKind::*;
        match error.kind() {
            UnsupportedProvider => FailureClass::Unsupported,
            Transport | Spawn | Timeout | ProcessExit | CageGuestUnavailable
            | CageShareUnmounted | CageShareRequired => FailureClass::Unavailable,
            SessionNotFound => FailureClass::NotFound,
            InvalidConfiguration | BridgeContract | AmbiguousSession | ProviderRead => {
                FailureClass::Defect
            }
        }
    }

    fn provider_import_class(
        error: &velune_agent_runtime::provider_source::SourceReadError,
    ) -> FailureClass {
        use velune_agent_runtime::provider_source::SourceDiagnosticCode::*;
        match error.diagnostic_code() {
            StaleBinding => FailureClass::Stale,
            SourceDirectoryPermission => FailureClass::Io,
            SourceDirectoryUnavailable | HelperUnavailable | SpawnFailed => {
                FailureClass::Unavailable
            }
            UnsupportedNode | UnsupportedSdk => FailureClass::Unsupported,
            _ => FailureClass::Defect,
        }
    }

    pub(crate) fn native_class(error: &velune_agent_runtime::native::Error) -> FailureClass {
        match error.code() {
            "transport"
            | "timeout"
            | "spawn"
            | "process_exit"
            | "probe_timeout"
            | "unavailable"
            | velune_agent_runtime::execution::CAGE_GUEST_UNAVAILABLE
            | velune_agent_runtime::execution::CAGE_SHARE_UNMOUNTED
            | velune_agent_runtime::execution::CAGE_SHARE_REQUIRED => FailureClass::Unavailable,
            "control_held_elsewhere" | "send_held" | "outstanding_work" | "busy" => {
                FailureClass::Busy
            }
            "authentication_required"
            | "not_authenticated"
            | "auth_expired"
            | "auth_refresh_failed" => FailureClass::NeedsAuth,
            "unsupported" | "unsupported_provider" | "unsupported_host_loopback" => {
                FailureClass::Unsupported
            }
            "not_found" | "session_not_found" => FailureClass::NotFound,
            "session_archived" => FailureClass::Unavailable,
            "io" => FailureClass::Io,
            _ => FailureClass::Defect,
        }
    }

    pub(crate) fn execution_class(error: &velune_agent_runtime::execution::Error) -> FailureClass {
        match error.code() {
            "not_found" => FailureClass::NotFound,
            "transport" | "timeout" | "spawn" | "process_exit" => FailureClass::Unavailable,
            "unsupported" | "unsupported_host_loopback" => FailureClass::Unsupported,
            _ => FailureClass::Defect,
        }
    }

    fn management_class(error: &velune_agent_runtime::management::Error) -> FailureClass {
        match error.code() {
            RuntimeManagementErrorCode::Conflict => FailureClass::Stale,
            RuntimeManagementErrorCode::Missing => FailureClass::NotFound,
            RuntimeManagementErrorCode::Invalid => FailureClass::Defect,
            RuntimeManagementErrorCode::Unsupported => FailureClass::Unsupported,
            RuntimeManagementErrorCode::Unavailable => FailureClass::Unavailable,
        }
    }

    fn rejected_field(&self) -> Option<String> {
        match self {
            Self::Invalid(_, _, _, field) => field.clone(),
            Self::Contract(failure) => failure.rejected_field.clone(),
            _ => None,
        }
    }

    fn cause_class(cause: &dyn Any) -> (FailureClass, Option<String>) {
        use FailureClass as Class;
        use velune_agent_runtime::Error as AgentError;
        if let Some(error) = cause.downcast_ref::<Self>() {
            return (error.class(), error.rejected_field());
        }
        if let Some(failure) = cause.downcast_ref::<Failure>() {
            return (failure.class(), failure.rejected_field.clone());
        }
        let class = if cause.is::<std::io::Error>() {
            Class::Io
        } else if let Some(error) =
            cause.downcast_ref::<velune_agent_runtime::history::HistoryError>()
        {
            Self::history_class(error)
        } else if let Some(error) =
            cause.downcast_ref::<velune_agent_runtime::provider_source::SourceReadError>()
        {
            Self::provider_import_class(error)
        } else if let Some(error) = cause.downcast_ref::<velune_agent_runtime::management::Error>()
        {
            Self::management_class(error)
        } else if let Some(error) = cause.downcast_ref::<velune_agent_runtime::native::Error>() {
            Self::native_class(error)
        } else if let Some(error) = cause.downcast_ref::<velune_agent_runtime::execution::Error>() {
            Self::execution_class(error)
        } else if let Some(error) = cause.downcast_ref::<AgentError>() {
            match error {
                AgentError::ChildExited | AgentError::Timeout(_) | AgentError::Transport(_) => {
                    Class::Unavailable
                }
                AgentError::ScopeTransitionBusy | AgentError::NotStarted => Class::Busy,
                AgentError::Io(_) => Class::Io,
                AgentError::Execution(error) => Self::execution_class(error),
                _ => Class::Defect,
            }
        } else if let Some(error) = cause.downcast_ref::<velune_agent_runtime::LiveError>() {
            if let Some(error) = error.downcast_ref::<velune_agent_runtime::native::Error>() {
                return Self::cause_class(error);
            }
            if let Some(error) = error.downcast_ref::<AgentError>() {
                return Self::cause_class(error);
            }
            if let Some(error) = error.downcast_ref::<std::io::Error>() {
                return Self::cause_class(error);
            }
            Class::Defect
        } else {
            Class::Defect
        };
        (class, None)
    }

    fn cause_parts(cause: impl Display + 'static) -> (String, FailureDiagnostics) {
        let erased = &cause as &dyn Any;
        let diagnostics = if let Some(error) = erased.downcast_ref::<Self>() {
            error.diagnostics()
        } else if let Some(failure) = erased.downcast_ref::<Failure>() {
            failure.diagnostics.clone()
        } else {
            FailureDiagnostics::default()
        };
        (cause.to_string(), diagnostics)
    }

    #[track_caller]
    fn context_parts(message: &str, cause: impl Display + 'static) -> (String, FailureDiagnostics) {
        let (detail, diagnostics) = Self::cause_parts(cause);
        (
            format!("{message}：{detail}"),
            diagnostics.context(message, &detail),
        )
    }

    #[track_caller]
    pub(crate) fn context(message: &str, cause: impl Display + 'static) -> Self {
        let (class, field) = Self::cause_class(&cause);
        let (detail, diagnostics) = Self::context_parts(message, cause);
        Self::Invalid(detail, diagnostics, class, field)
    }

    #[track_caller]
    pub(crate) fn context_error(message: &str, cause: &Self) -> Self {
        let detail = cause.to_string();
        let diagnostics = cause.diagnostics().context(message, &detail);
        Self::Invalid(
            format!("{message}：{detail}"),
            diagnostics,
            cause.class(),
            cause.rejected_field(),
        )
    }

    const ACCEPTED: (FailureClass, &str, &str) = (
        FailureClass::Unavailable,
        "message_delivery_accepted",
        "输入已受理，但刷新结果失败；请先查看会话和队列，不要重复发送",
    );
    const INDETERMINATE: (FailureClass, &str, &str) = (
        FailureClass::OutcomeUnknown,
        "runtime_operation_indeterminate",
        "运行时操作结果不确定，请先查看会话，不要重复提交",
    );
    const COMPLETED: (FailureClass, &str, &str) = (
        FailureClass::Unavailable,
        "runtime_operation_completed",
        "运行时操作已完成，但刷新结果失败；请先查看会话，不要重复提交",
    );

    #[track_caller]
    fn outcome_failure(
        (class, code, message): (FailureClass, &str, &str),
        (detail, diagnostics): (String, FailureDiagnostics),
    ) -> Self {
        let mut failure = Failure::new(class, format!("{message}：{detail}"));
        failure.code = code.into();
        failure.diagnostics = diagnostics.context(message, &detail);
        Self::Contract(failure)
    }

    #[track_caller]
    pub(crate) fn runtime_operation(message: &str, cause: velune_agent_runtime::LiveError) -> Self {
        let native = cause.downcast_ref::<velune_agent_runtime::native::Error>();
        let execution = cause.downcast_ref::<velune_agent_runtime::execution::Error>();
        if let Some(code) = native
            .map(|error| error.code())
            .or_else(|| execution.map(|error| error.code()))
            .filter(|code| {
                matches!(
                    *code,
                    velune_agent_runtime::execution::CAGE_GUEST_UNAVAILABLE
                        | velune_agent_runtime::execution::CAGE_SHARE_UNMOUNTED
                        | velune_agent_runtime::execution::CAGE_SHARE_REQUIRED
                )
            })
        {
            return Self::outcome_failure(
                (FailureClass::Unavailable, code, message),
                Self::cause_parts(cause),
            );
        }
        if native.is_some_and(|error| error.code() == "submission_accepted_refresh_failed") {
            return Self::outcome_failure(Self::ACCEPTED, Self::context_parts(message, cause));
        }
        let indeterminate = native.is_some_and(|error| {
            matches!(
                error.code(),
                "timeout" | "transport" | "submission_indeterminate"
            )
        }) || cause
            .downcast_ref::<velune_agent_runtime::Error>()
            .is_some_and(|error| {
                matches!(
                    error,
                    velune_agent_runtime::Error::Timeout(_)
                        | velune_agent_runtime::Error::ChildExited
                        | velune_agent_runtime::Error::Transport(_)
                        | velune_agent_runtime::Error::Io(_)
                        | velune_agent_runtime::Error::Json(_)
                )
            });
        if indeterminate {
            Self::outcome_failure(Self::INDETERMINATE, Self::context_parts(message, cause))
        } else {
            Self::context(message, cause)
        }
    }

    #[track_caller]
    pub(crate) fn after_delivery(cause: impl Display + 'static) -> Self {
        Self::outcome_failure(Self::ACCEPTED, Self::cause_parts(cause))
    }

    #[track_caller]
    pub(crate) fn operation_indeterminate(cause: impl Display + 'static) -> Self {
        Self::outcome_failure(Self::INDETERMINATE, Self::cause_parts(cause))
    }

    #[track_caller]
    pub(crate) fn operation_completed(cause: impl Display + 'static) -> Self {
        Self::outcome_failure(Self::COMPLETED, Self::cause_parts(cause))
    }

    pub(crate) fn delivery_unknown(&self) -> bool {
        matches!(self, Self::Contract(failure) if failure.code == Self::INDETERMINATE.1)
    }

    pub(crate) fn delivery_accepted(&self) -> bool {
        matches!(self, Self::Contract(failure) if failure.code == Self::ACCEPTED.1)
    }

    #[track_caller]
    pub(crate) fn invalid(message: &'static str) -> Self {
        Self::invalid_message(message.into())
    }

    #[track_caller]
    pub(crate) fn invalid_message(message: String) -> Self {
        Self::classified_invalid(message, FailureClass::Defect)
    }

    #[track_caller]
    pub(crate) fn classified_invalid(message: String, class: FailureClass) -> Self {
        Self::Invalid(message, FailureDiagnostics::capture(), class, None)
    }

    #[track_caller]
    pub(crate) fn rejected_input(field: &'static str, message: &'static str) -> Self {
        Self::Invalid(
            message.into(),
            FailureDiagnostics::capture(),
            FailureClass::RejectedInput,
            Some(field.into()),
        )
    }

    #[track_caller]
    pub(crate) fn not_found(object: &str, id: &str) -> Self {
        Self::classified_invalid(format!("找不到{object}「{id}」"), FailureClass::NotFound)
    }

    #[track_caller]
    pub(crate) fn invalid_conversation_id(id: &str, runtime_id: &str) -> Self {
        Self::invalid_message(format!("无法在运行时「{runtime_id}」中解析会话 ID「{id}」"))
    }

    #[track_caller]
    pub(crate) fn unsupported(message: String) -> Self {
        Self::Unsupported(message, Location::caller())
    }

    #[track_caller]
    pub(crate) fn busy() -> Self {
        Self::Busy(Location::caller())
    }

    #[track_caller]
    pub(crate) fn outstanding_work() -> Self {
        Self::OutstandingWork(Location::caller())
    }

    #[track_caller]
    pub(crate) fn executable(health: HarnessExecutableHealth) -> Self {
        Self::Executable(Box::new(health), FailureDiagnostics::capture())
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::Contract(failure) => failure,
            other => Self::from(&other),
        }
    }
}

impl From<&Error> for Failure {
    fn from(error: &Error) -> Self {
        let (message, code, phase) = match error {
            Error::Contract(failure) => return failure.clone(),
            Error::Invalid(message, ..) => (message.clone(), "invalid", "application"),
            Error::RateLimited { detail, .. } => (detail.clone(), "rate_limited", "runtime"),
            Error::Unsupported(message, _) => (message.clone(), "unsupported", "application"),
            Error::OutstandingWork(_) => (error.to_string(), "outstanding_work", "application"),
            Error::Busy(_) => (error.to_string(), "busy", "application"),
            Error::Io(cause, _) => (cause.to_string(), "io", "application"),
            Error::Json(cause, _) => (cause.to_string(), "contract", "application"),
            Error::Executable(health, _) => {
                let mut failure = health
                    .diagnostic()
                    .unwrap_or_else(|| Failure::invalid("入口可用时无法报告入口故障"));
                failure.diagnostics = error.diagnostics();
                return failure;
            }
            Error::History(cause, _) => (cause.full_message(), cause.code(), cause.phase()),
            Error::ProviderImport(cause, _) => (cause.to_string(), cause.code(), cause.phase()),
            Error::RuntimeManagement(cause, _) => {
                let code = match cause.code() {
                    RuntimeManagementErrorCode::Conflict => "conflict",
                    RuntimeManagementErrorCode::Missing => "missing",
                    RuntimeManagementErrorCode::Invalid => "invalid",
                    RuntimeManagementErrorCode::Unsupported => "unsupported",
                    RuntimeManagementErrorCode::Unavailable => "unavailable",
                };
                (cause.to_string(), code, "runtime_management")
            }
        };
        let mut failure = Failure::new(error.class(), message);
        failure.code = code.into();
        failure.phase = phase.into();
        failure.rejected_field = error.rejected_field();
        failure.diagnostics = error.diagnostics();
        failure
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;

    #[test]
    fn failure_taxonomy_snapshot() {
        use velune_agent_runtime::{
            execution, history, management, provider_source, version::RuntimeKind,
        };

        let json = || serde_json::from_str::<String>("{").unwrap_err();
        let history = history::index(&history::HistoryConfig {
            kind: RuntimeKind::Pi,
            execution: Default::default(),
            environment_settings: Default::default(),
            os_home: None,
            binary: Default::default(),
            node_binary: Default::default(),
            resources_directory: Default::default(),
            root: Default::default(),
            home: Default::default(),
        })
        .expect_err("Pi does not use this history index");
        let source = provider_source::validate_source(&provider_source::Source {
            kind: "invalid".into(),
            harness_type_id: "invalid".into(),
            source_instance_id: None,
            provider_id: None,
            settings: Default::default(),
        })
        .unwrap_err();
        let management = management::read(
            &management::Config {
                runtime: RuntimeKind::Pi,
                execution: Default::default(),
                os_home: None,
                agent_dir: None,
                cwd: None,
            },
            &management::ResourceKey {
                kind: management::ResourceKind::NativeAgentDefinitions,
                scope: management::ResourceScope::User,
                path: "fixture".into(),
            },
        )
        .expect_err("Pi does not support this resource");
        let execution = Error::context("执行工作区命令", execution::Error::UnsupportedHostLoopback);
        let cases = [
            (Error::invalid("内部参数无效"), "invalid", "defect"),
            (
                Error::rejected_input("会话名称", "名称为空"),
                "invalid",
                "rejected_input",
            ),
            (Error::not_found("会话", "fixture"), "invalid", "not_found"),
            (
                Error::unsupported("不支持此操作".into()),
                "unsupported",
                "unsupported",
            ),
            (Error::busy(), "busy", "busy"),
            (Error::outstanding_work(), "outstanding_work", "busy"),
            (std::io::Error::other("fixture").into(), "io", "io"),
            (json().into(), "contract", "defect"),
            (history.into(), "unsupported_provider", "unsupported"),
            (source.into(), "invalid_source", "defect"),
            (management.into(), "unsupported", "unsupported"),
            (execution, "invalid", "unsupported"),
            (
                Error::executable(HarnessExecutableHealth::unknown("fixture")),
                "unknown",
                "defect",
            ),
            (
                Error::after_delivery("fixture"),
                "message_delivery_accepted",
                "unavailable",
            ),
            (
                Error::operation_indeterminate("fixture"),
                "runtime_operation_indeterminate",
                "outcome_unknown",
            ),
            (
                Error::operation_completed("fixture"),
                "runtime_operation_completed",
                "unavailable",
            ),
        ];
        for (error, code, class) in cases {
            let failure = Failure::from(error);
            assert_eq!(
                (failure.code.as_str(), failure.class().as_str()),
                (code, class)
            );
        }
        assert_eq!(
            Failure::from(Error::context(
                "保存会话",
                Error::rejected_input("会话名称", "名称为空")
            ))
            .rejected_field
            .as_deref(),
            Some("会话名称")
        );
    }

    #[test]
    fn diagnostic_question_mark_and_context_preserve_origin_and_layers() {
        fn read(expected: &mut u32) -> Result<(), Error> {
            *expected = line!() + 1;
            Err(std::io::Error::other("synthetic read failure"))?;
            Ok(())
        }

        let mut line = 0;
        let cause = read(&mut line).unwrap_err();
        let inner = Error::context("read settings", cause);
        let failure = Failure::from(Error::context("open workspace", inner));
        let origin = failure.diagnostics.origin().unwrap();
        assert_eq!((origin.file(), origin.line()), (file!(), line));
        let chain: serde_json::Value =
            serde_json::from_str(&failure.diagnostics.chain_json(&failure.message)).unwrap();
        assert_eq!(chain[0]["message"], "open workspace");
        assert_eq!(chain[1]["message"], "read settings");
        assert_eq!(chain[2]["code.line.number"], line);
        assert!(
            chain[2]["message"]
                .as_str()
                .unwrap()
                .contains("synthetic read failure")
        );
    }

    #[test]
    fn busy_preserves_its_code_instead_of_generic_invalid() {
        let busy = Failure::from(Error::busy());
        assert_eq!(busy.class(), FailureClass::Busy);
        assert_eq!(busy.code, "busy");
        assert_eq!(
            Failure::from(Error::invalid("local validation")).code,
            "invalid"
        );
    }
}

#[cfg(test)]
#[test]
fn failure_class_history_probe_timeout() {
    use velune_application_api::{ExecutableFailure, ExecutableField};
    let health = HarnessExecutableHealth::unavailable(ExecutableFailure::ProbeTimeout {
        field: ExecutableField::Binary,
        path: None,
    });
    let problem = Error::executable(health).history_failure(
        "claude".into(),
        velune_application_api::HistoryReadStage::Index,
        None,
    );
    let value = serde_json::to_value(&problem).unwrap();
    assert_eq!(value["failure"]["class"], "unavailable");
    let copy = problem.user_facing.unwrap();
    assert_eq!(copy.title.template, "读取会话列表");
    assert_eq!(
        copy.explanation.template,
        "等待代理程序回应超时。请稍后重试。"
    );
    assert_eq!(
        copy.recovery,
        [velune_application_api::RecoveryAction::Retry]
    );
}
