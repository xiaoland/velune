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
                AgentError::CommandFailed(_) => Class::Unavailable,
                AgentError::CommandRejected(_) => {
                    return (Class::RejectedInput, Some("输入".into()));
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
        FailureClass::Stale,
        "runtime_operation_completed",
        "运行时操作已完成，但刷新结果失败；请先查看会话，不要重复提交",
    );

    #[track_caller]
    fn outcome_failure(
        (class, code, message): (FailureClass, &str, &str),
        (detail, diagnostics): (String, FailureDiagnostics),
    ) -> Self {
        let visible = if class == FailureClass::OutcomeUnknown {
            message.to_owned()
        } else {
            format!("{message}：{detail}")
        };
        let mut failure = Failure::new(class, visible);
        failure.code = code.into();
        failure.diagnostics = diagnostics.context(message, &detail);
        Self::Contract(failure)
    }

    #[track_caller]
    pub(crate) fn native_copy_failure(error: velune_agent_runtime::native::Error) -> Self {
        let code = error.code();
        if error.rewind_safe_to_rebuild() {
            return Self::native_history("会话分叉", error);
        }
        if code == "fork_created" {
            return Self::copy_created_in("native_fork", error);
        }
        let message = "无法确认是否已创建分叉，请先查看会话列表，不要重复分叉";
        Self::outcome_failure(
            (FailureClass::OutcomeUnknown, code, message),
            Self::cause_parts(error),
        )
    }

    #[track_caller]
    pub(crate) fn pi_context(
        phase: &str,
        context: &str,
        cause: velune_agent_runtime::Error,
    ) -> Self {
        let (class, rejected_field) = Self::cause_class(&cause);
        let code = cause.code();
        let (message, diagnostics) = Self::context_parts(context, cause);
        let mut failure = Failure::new(class, message);
        failure.code = code.into();
        failure.phase = phase.into();
        failure.rejected_field = rejected_field;
        failure.diagnostics = diagnostics;
        Self::Contract(failure)
    }

    #[track_caller]
    pub(crate) fn copy_created(cause: impl Display + 'static) -> Self {
        Self::copy_created_in("application", cause)
    }

    #[track_caller]
    pub(crate) fn copy_created_in(phase: &str, cause: impl Display + 'static) -> Self {
        let erased = &cause as &dyn Any;
        let typed = erased
            .downcast_ref::<Self>()
            .map(Failure::from)
            .or_else(|| erased.downcast_ref::<Failure>().cloned());
        if let Some(failure) = &typed
            && failure.code == "fork_created"
            && failure.external_message.is_some()
        {
            return Self::Contract(failure.clone());
        }
        let detail = cause.to_string();
        let mut failure = Failure::new(
            FailureClass::OutcomeUnknown,
            "原生副本已创建，但操作未能完成，请从会话列表查找副本",
        );
        failure.code = "fork_created".into();
        let (cause_phase, cause_code, explanation) = if let Some(typed) = typed.as_ref() {
            (
                typed.phase.as_str(),
                Some(typed.code.as_str()),
                typed.external_message.as_deref().unwrap_or(&typed.message),
            )
        } else if let Some(native) = erased.downcast_ref::<velune_agent_runtime::native::Error>() {
            (
                phase,
                Some(native.code()),
                native.user_message().unwrap_or(&detail),
            )
        } else if let Some(pi) = erased.downcast_ref::<velune_agent_runtime::Error>() {
            (phase, Some(pi.code()), detail.as_str())
        } else if let Some(history) = erased.downcast_ref::<HistoryError>() {
            (history.phase(), Some(history.code()), detail.as_str())
        } else if let Some(execution) =
            erased.downcast_ref::<velune_agent_runtime::execution::Error>()
        {
            (phase, Some(execution.code()), detail.as_str())
        } else {
            (phase, None, detail.as_str())
        };
        failure.phase = if cause_phase == "application" {
            phase
        } else {
            cause_phase
        }
        .into();
        let explanation = explanation
            .split_once("{\"")
            .map_or(explanation, |(prefix, _)| prefix);
        let safe = velune_conversation::sanitize_upstream_explanation(explanation);
        failure.external_message = match cause_code {
            Some(code) => Some(format!("[{code}] {safe}")),
            None => (!safe.is_empty()).then_some(safe),
        };
        let (_, diagnostics) = Self::cause_parts(cause);
        failure.diagnostics = diagnostics.context(&failure.message, &detail);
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
        matches!(self, Self::Contract(failure) if failure.code == Self::INDETERMINATE.1 || failure.code == "delivery_unknown")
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
mod failure_tests;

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
