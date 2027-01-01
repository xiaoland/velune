use serde::{Deserialize, Serialize};

mod diagnostics;
mod user_facing;
pub use diagnostics::FailureDiagnostics;
pub use user_facing::*;
pub const DISPLAYED_ACTIVITY_CONFLICT: &str = "displayed_activity_conflict";

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct RequestId {
    pub incarnation: String,
    pub client: String,
    pub sequence: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    #[default]
    Defect,
    RejectedInput,
    NotFound,
    Stale,
    Busy,
    Unsupported,
    NeedsAuth,
    Unavailable,
    OutcomeUnknown,
    Io,
    Closed,
}

impl FailureClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Defect => "defect",
            Self::RejectedInput => "rejected_input",
            Self::NotFound => "not_found",
            Self::Stale => "stale",
            Self::Busy => "busy",
            Self::Unsupported => "unsupported",
            Self::NeedsAuth => "needs_auth",
            Self::Unavailable => "unavailable",
            Self::OutcomeUnknown => "outcome_unknown",
            Self::Io => "io",
            Self::Closed => "closed",
        }
    }
}

/// A failure travels through every application result. Keep its diagnostic
/// payload out of the success path and expose the same fields at the wire boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(transparent)]
#[error("{message}", message = .0.message)]
pub struct Failure(Box<FailureDetails>);

impl std::ops::Deref for Failure {
    type Target = FailureDetails;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Failure {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

// C# aliases are local to generated files. Keep the concrete record named
// Failure on every client, and use a distinct name for the UniFFI adapter.
pub(crate) type ApplicationFailure = Failure;
uniffi::custom_type!(ApplicationFailure, FailureDetails, {
    lower: |failure| failure.into_details(),
    try_lift: |details| Ok(Failure(Box::new(details))),
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[uniffi(name = "Failure")]
pub struct FailureDetails {
    pub message: String,
    pub code: String,
    pub phase: String,
    pub current_revision: Option<crate::Revision>,
    #[serde(rename = "class")]
    pub failure_class: FailureClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub rejected_field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub external_message: Option<String>,
    /// Stays in this process: never serialized, and exported to clients only as chain JSON.
    #[serde(skip)]
    #[uniffi(default)]
    pub diagnostics: FailureDiagnostics,
}

impl FailureDetails {
    pub fn class(&self) -> FailureClass {
        let class = self.failure_class;
        if class == FailureClass::RejectedInput
            && self
                .rejected_field
                .as_ref()
                .is_none_or(|field| field.trim().is_empty())
        {
            FailureClass::Defect
        } else {
            class
        }
    }
}

impl Failure {
    pub fn into_details(self) -> FailureDetails {
        *self.0
    }

    #[track_caller]
    pub fn new(failure_class: FailureClass, message: impl Into<String>) -> Self {
        Self(Box::new(FailureDetails {
            message: message.into(),
            code: "application_failed".into(),
            phase: "application".into(),
            current_revision: None,
            failure_class,
            rejected_field: None,
            external_message: None,
            diagnostics: FailureDiagnostics::capture(),
        }))
    }
    #[track_caller]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(FailureClass::Defect, message)
    }

    #[track_caller]
    pub fn not_found(object: &str, id: &str) -> Self {
        Self::new(FailureClass::NotFound, format!("找不到{object}「{id}」"))
    }

    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = code.into();
        self
    }

    #[track_caller]
    pub fn rejected_input(field: &'static str, message: impl Into<String>) -> Self {
        let mut failure = Self::new(FailureClass::RejectedInput, message);
        failure.rejected_field = Some(field.into());
        failure
    }
}
impl From<serde_json::Error> for Failure {
    #[track_caller]
    fn from(error: serde_json::Error) -> Self {
        let mut failure = Self::invalid("运行时设置格式无效");
        let cause = format!(
            "JSON {:?} at line {}, column {}",
            error.classify(),
            error.line(),
            error.column()
        );
        failure.diagnostics = FailureDiagnostics::default().context(&failure.message, &cause);
        failure
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_failure_preserves_recovery_fields_without_local_diagnostics() {
        let mut failure =
            Failure::new(FailureClass::Stale, "请刷新会话").with_code("edit_history_changed");
        failure.phase = "history".into();
        failure.current_revision = Some(crate::Revision(42));
        failure.external_message = Some("source changed".into());
        failure.diagnostics = failure
            .diagnostics
            .clone()
            .context("读取历史", "private cause");

        let wire = serde_json::to_value(&failure).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({
                "message": "请刷新会话",
                "code": "edit_history_changed",
                "phase": "history",
                "current_revision": 42,
                "class": "stale",
                "external_message": "source changed"
            })
        );
        let received: Failure = serde_json::from_value(wire).unwrap();
        assert_eq!(received, failure);
        assert!(received.diagnostics.origin().is_none());
    }

    #[test]
    fn rejected_input_requires_a_class_and_a_field() {
        let failure = Failure::rejected_input("会话名称", "名称为空");
        let mut value = serde_json::to_value(failure).unwrap();
        assert_eq!(value["class"], "rejected_input");
        assert_eq!(value["rejected_field"], "会话名称");
        assert_eq!(
            serde_json::from_value::<Failure>(value.clone())
                .unwrap()
                .class(),
            FailureClass::RejectedInput
        );

        value.as_object_mut().unwrap().remove("rejected_field");
        assert_eq!(
            serde_json::from_value::<Failure>(value.clone())
                .unwrap()
                .class(),
            FailureClass::Defect
        );
        value.as_object_mut().unwrap().remove("class");
        assert!(serde_json::from_value::<Failure>(value).is_err());
    }
}
