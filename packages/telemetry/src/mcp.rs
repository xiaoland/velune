//! Only finite, server-controlled dimensions may cross the MCP export boundary.
use crate::{ClientTelemetry, Operation, SpanKind};
use opentelemetry::KeyValue;

macro_rules! dimension {
    ($name:ident { $($variant:ident => $value:literal),+ $(,)? }) => {
        #[derive(Debug,Clone,Copy,PartialEq,Eq)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub fn as_str(self) -> &'static str { match self { $(Self::$variant => $value),+ } }
            pub fn parse(value:&str)->Option<Self> { match value { $($value => Some(Self::$variant),)+ _=>None } }
        }
    }
}
dimension!(McpEntrypoint {
    LocalIpc => "local_ipc",
    Collaboration => "collaboration",
    RemoteRelay => "remote_relay",
});
dimension!(McpToolName {
    Find => "velune_find",
    Read => "velune_read",
    Submit => "velune_submit",
    Answer => "velune_answer",
    Watch => "velune_watch",
    Track => "velune_track",
    Stop => "velune_stop",
    Conversation => "velune_conversation",
    Schedule => "velune_schedule",
    Attach => "velune_attach",
    Discover => "velune_discover",
    Configure => "velune_configure",
    Library => "velune_library",
    SendFeedback => "velune_send_feedback",
    XurlInstructions => "xurl_instructions",
    Unknown => "unknown",
    Unspecified => "unspecified",
});
dimension!(McpIntentStatus {
    Missing => "missing",
    Null => "null",
    Empty => "empty",
    Present => "present",
    InvalidType => "invalid_type",
    TooLong => "too_long",
});
dimension!(McpErrorStage {
    Dispatch => "dispatch",
    IntentValidation => "intent_validation",
    SchemaValidation => "schema_validation",
    Execution => "execution",
    Persistence => "persistence",
});
dimension!(McpErrorCode {
    NotFound => "not_found",
    Unauthorized => "unauthorized",
    Forbidden => "forbidden",
    Busy => "busy",
    AlreadyAnswered => "already_answered",
    Closed => "closed",
    Unsupported => "unsupported",
    IdempotencyConflict => "idempotency_conflict",
    RevisionConflict => "revision_conflict",
    DeviceRequired => "device_required",
    InvalidArgument => "invalid_argument",
    Unavailable => "unavailable",
    OutcomeUnknown => "outcome_unknown",
    Ambiguous => "ambiguous",
    InvalidParams => "invalid_params",
    Internal => "internal",
});
impl McpErrorCode {
    pub(crate) fn failure_class(self) -> crate::FailureClass {
        use crate::FailureClass as Class;
        match self {
            Self::NotFound => Class::NotFound,
            Self::Unauthorized | Self::Forbidden | Self::Unavailable => Class::Unavailable,
            Self::Unsupported => Class::Unsupported,
            Self::RevisionConflict | Self::IdempotencyConflict | Self::AlreadyAnswered => {
                Class::Stale
            }
            Self::Busy => Class::Busy,
            Self::Closed => Class::Closed,
            Self::OutcomeUnknown => Class::OutcomeUnknown,
            Self::InvalidArgument
            | Self::InvalidParams
            | Self::DeviceRequired
            | Self::Internal
            | Self::Ambiguous => Class::Defect,
        }
    }
}
dimension!(McpFeedbackCategory {
    Usability => "usability",
    UnclearError => "unclear_error",
    MissingCapability => "missing_capability",
    Schema => "schema",
    Documentation => "documentation",
    Blocked => "blocked",
    Bug => "bug",
    Other => "other",
});
dimension!(McpFeedbackSeverity {
    Minor => "minor",
    Friction => "friction",
    Blocking => "blocking",
});
dimension!(McpRecordingFailureReason {
    QueueFull => "queue_full",
    Permission => "permission",
    Io => "io",
    Timeout => "timeout",
    Closed => "closed",
    Other => "other",
});

#[derive(Clone, Copy)]
pub struct McpFeedback {
    pub category: McpFeedbackCategory,
    pub severity: McpFeedbackSeverity,
    pub tool: McpToolName,
    pub recorded: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct McpFields {
    pub entrypoint: McpEntrypoint,
    pub tool: McpToolName,
    pub intent: McpIntentStatus,
    pub error: Option<(McpErrorStage, McpErrorCode)>,
    pub feedback: Option<McpFeedback>,
}
impl McpFields {
    pub fn labels(self) -> [KeyValue; 2] {
        [
            KeyValue::new("velune.mcp.entrypoint", self.entrypoint.as_str()),
            KeyValue::new("velune.mcp.tool", self.tool.as_str()),
        ]
    }
    pub fn internal_failure(self) -> bool {
        matches!(
            self.error,
            Some(
                (McpErrorStage::Persistence, _)
                    | (
                        _,
                        McpErrorCode::Internal
                            | McpErrorCode::Unavailable
                            | McpErrorCode::OutcomeUnknown
                    )
            )
        )
    }
}
impl ClientTelemetry {
    pub fn mcp_call(
        &self,
        entrypoint: McpEntrypoint,
        tool: McpToolName,
        intent: McpIntentStatus,
    ) -> Operation {
        let mut op = self.operation_with_kind(
            "mcp.tool.call",
            SpanKind::Server,
            crate::TraceParent::Local(None),
        );
        op.set_mcp_fields(McpFields {
            entrypoint,
            tool,
            intent,
            error: None,
            feedback: None,
        });
        op
    }
}

/// Capture the instrument when the operation starts. A delayed disk error must
/// never be attributed to a later exporter generation.
#[derive(Clone)]
pub struct McpRecordingFailures {
    pub(crate) counter: opentelemetry::metrics::Counter<u64>,
    pub(crate) entrypoint: McpEntrypoint,
}
impl McpRecordingFailures {
    pub fn report(&self, reason: McpRecordingFailureReason) {
        self.counter.add(
            1,
            &[
                KeyValue::new("velune.mcp.entrypoint", self.entrypoint.as_str()),
                KeyValue::new("velune.mcp.recording.reason", reason.as_str()),
            ],
        );
    }
}
