use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

mod access;
pub use access::{RequestAccess, Scope, SessionAccess, SessionAction};
mod reference;
pub use reference::{Object, Reference};
pub const CONNECTION_REF: &str = "velune://me/connection";
mod configuration;
pub use configuration::*;
mod library;
pub use library::{Library, LibraryRequest, LibraryTarget, OverrideMode};
mod management;
pub use management::*;
mod events;
pub use events::*;
#[cfg(all(unix, feature = "stdio"))]
pub mod local_ipc;
#[cfg(feature = "observability")]
pub mod recording;
#[cfg(feature = "server")]
pub mod server;

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    NotFound,
    Unauthorized,
    Forbidden,
    Busy,
    AlreadyAnswered,
    Closed,
    Unsupported,
    IdempotencyConflict,
    RevisionConflict,
    DeviceRequired,
    InvalidArgument,
    Unavailable,
    OutcomeUnknown,
    Ambiguous,
}

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Error {
    pub code: Code,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl Error {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }
}

/// Convert the application's typed failure once at the MCP boundary. The MCP
/// code is only a transport category; the serialized failure remains the full cause.
pub fn diagnostic(failure: velune_application_api::Failure) -> Error {
    use velune_application_api::FailureClass;
    let details = failure.into_details();
    let code = match details.class() {
        FailureClass::RejectedInput => Code::InvalidArgument,
        FailureClass::NotFound => Code::NotFound,
        FailureClass::Stale => Code::RevisionConflict,
        FailureClass::Busy => Code::Busy,
        FailureClass::Unsupported => Code::Unsupported,
        FailureClass::NeedsAuth => Code::Unauthorized,
        FailureClass::Unavailable | FailureClass::Io => Code::Unavailable,
        FailureClass::OutcomeUnknown => Code::OutcomeUnknown,
        FailureClass::Closed => Code::Closed,
        FailureClass::Defect => Code::Unavailable,
    };
    let cause = serde_json::to_value(&details).expect("failure details serialize");
    let revision = details
        .current_revision
        .map(|revision| revision.0.to_string());
    let mut transport = serde_json::json!({"cause": cause});
    if let Some(revision) = revision {
        transport["revision"] = revision.into();
    }
    Error::new(code, details.message).with_details(transport)
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

pub type Result<T = Value> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Envelope {
    Success { result: Value },
    Failure { error: Error },
}

impl From<Result> for Envelope {
    fn from(result: Result) -> Self {
        match result {
            Ok(result) => Self::Success { result },
            Err(error) => Self::Failure { error },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "arguments",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Request {
    Find(Find),
    Read(Read),
    Submit(Submit),
    Answer(Answer),
    Watch(Watch),
    Stop(Stop),
    Discover(Discover),
    Configure(Configure),
    Library(LibraryRequest),
    Conversation(Conversation),
    Schedule(Schedule),
    Attach(Attach),
    AttachFile { upload: Attach, file_id: String },
    AttachmentReceipt(AttachmentReceipt),
}

impl Request {
    pub fn device(&self) -> Result<Option<String>> {
        match self {
            Self::Find(find) => {
                referenced_device(find.device.as_deref(), find.parent.as_deref(), "parent")
            }
            Self::Read(read) => {
                referenced_device(read.device.as_deref(), Some(&read.reference), "ref")
            }
            Self::Submit(submit) => reference_device(submit.target.reference()),
            Self::Answer(answer) => reference_device(&answer.interaction_ref),
            Self::Watch(watch) => reference_device(&watch.turn_ref),
            Self::Stop(stop) => reference_device(&stop.reference),
            Self::Discover(discover) => {
                let source = match discover.kind {
                    DiscoveryKind::Provider | DiscoveryKind::Schedule => discover.source.as_deref(),
                    _ => None,
                };
                referenced_device(discover.device.as_deref(), source, "source")
            }
            Self::Configure(configure) => reference_device(configure.reference()),
            Self::Library(request) => request.device(),
            Self::Conversation(operation) => reference_device(operation.reference()),
            Self::Schedule(operation) => operation
                .reference()
                .map(reference_device)
                .transpose()
                .map(Option::flatten),
            Self::Attach(upload) | Self::AttachFile { upload, .. } => referenced_device(
                upload.device.as_deref(),
                upload.conversation_ref.as_deref(),
                "conversation_ref",
            ),
            Self::AttachmentReceipt(receipt) => referenced_device(
                receipt.device.as_deref(),
                receipt.conversation_ref.as_deref(),
                "conversation_ref",
            ),
        }
    }

    pub fn mutates(&self) -> bool {
        if let Self::Library(request) = self {
            return request.operation.writes();
        }
        matches!(
            self,
            Self::Submit(_)
                | Self::Answer(_)
                | Self::Watch(_)
                | Self::Stop(_)
                | Self::Conversation(_)
                | Self::Schedule(_)
                | Self::Attach(_)
                | Self::AttachFile { .. }
                | Self::Configure(
                    Configure::Create { .. }
                        | Configure::CreateFromCandidate { .. }
                        | Configure::Update { .. }
                )
        )
    }
}

fn referenced_device(
    device: Option<&str>,
    reference: Option<&str>,
    field: &str,
) -> Result<Option<String>> {
    let target = reference.map(reference_device).transpose()?.flatten();
    if device.zip(target.as_deref()).is_some_and(|(a, b)| a != b) {
        return Err(Error::new(
            Code::InvalidArgument,
            format!("device 与 {field} 指向不同设备"),
        ));
    }
    Ok(target.or_else(|| device.map(str::to_owned)))
}

fn reference_device(value: &str) -> Result<Option<String>> {
    if value.starts_with("agents://") {
        return Ok(None);
    }
    Ok(value.parse::<Reference>()?.device().map(str::to_owned))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum FindKind {
    Devices,
    Runtimes,
    Providers,
    Routes,
    #[cfg_attr(feature = "server", schemars(skip))]
    Config,
    Settings,
    Conversations,
    Schedules,
    BackgroundTasks,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "server", schemars(inline))]
pub struct Find<K = FindKind, F = Filters> {
    pub kind: K,
    pub device: Option<String>,
    pub parent: Option<String>,
    pub filters: Option<F>,
    pub cursor: Option<String>,
    #[cfg_attr(feature = "server", schemars(range(min = 1, max = 100)))]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Filters {
    pub text: Option<String>,
    pub archived: Option<bool>,
    pub project: Option<String>,
    pub cwd: Option<String>,
    pub runtime_id: Option<String>,
    pub agents_uri: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum View {
    Summary,
    Messages,
    Turn,
    Interaction,
    Effective,
    Output,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Read {
    /// 读取 velune://me/inbox 时选择设备，游标按设备分别保存。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(rename = "ref")]
    pub reference: String,
    pub view: Option<View>,
    pub cursor: Option<String>,
    #[cfg_attr(feature = "server", schemars(range(min = 1, max = 100)))]
    pub limit: Option<usize>,
}

impl Read {
    pub fn new(reference: String) -> Self {
        Self {
            device: None,
            reference,
            view: None,
            cursor: None,
            limit: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(untagged, deny_unknown_fields)]
pub enum Target {
    Existing {
        conversation_ref: String,
    },
    New {
        runtime_ref: String,
        cwd: Option<String>,
        project_ref: Option<String>,
    },
}

impl Target {
    pub fn reference(&self) -> &str {
        match self {
            Self::Existing { conversation_ref } => conversation_ref,
            Self::New { runtime_ref, .. } => runtime_ref,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub text: String,
    pub attachments: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum CollaborationMode {
    Default,
    Plan,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Options {
    /// 仅本轮忽略所选托管模型或路由的每日上限。周期上限、均匀使用和余额保护仍有效。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "server", schemars(extend("default" = false)))]
    pub ignore_daily_limit: bool,
    /// 填代理 effective 视图中的 models[].model。路由也可填唯一的 ASCII 短名。
    pub model: Option<String>,
    pub effort: Option<String>,
    /// 填代理 effective 视图中 permission_modes[].id。新会话省略时使用 default_permission_mode，为空时由代理决定。已有会话沿用其权限。
    pub permission_mode: Option<String>,
    pub collaboration_mode: Option<CollaborationMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "server", schemars(inline))]
pub struct Submit<T = Target> {
    pub target: T,
    pub input: Input,
    pub options: Option<Options>,
    #[serde(default = "notify_default")]
    pub notify: bool,
    pub idempotency_key: Option<String>,
    pub submission_token: Option<String>,
}

fn notify_default() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub interaction_ref: String,
    pub answers: BTreeMap<String, Vec<String>>,
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Stop {
    #[serde(rename = "ref")]
    pub reference: String,
}

pub fn unique_match(mut matches: Vec<String>) -> Result<String> {
    matches.sort();
    matches.dedup();
    match matches.len() {
        0 => Err(Error::new(Code::NotFound, "没有匹配的会话")),
        1 => Ok(matches.remove(0)),
        _ => Err(
            Error::new(Code::Ambiguous, "地址匹配多个会话，请选择规范引用")
                .with_details(serde_json::json!({ "candidates": matches })),
        ),
    }
}

pub fn page_limit(limit: Option<usize>) -> Result<usize> {
    match limit.unwrap_or(20) {
        limit @ 1..=100 => Ok(limit),
        _ => Err(Error::new(
            Code::InvalidArgument,
            "limit 须在 1 到 100 之间",
        )),
    }
}

#[cfg(test)]
mod failure_contract_tests {
    use velune_application_api::{Failure, ManagedModelUnavailableReason};

    #[test]
    fn diagnostic_preserves_the_same_failure_across_wire_and_mcp() {
        for reason in [
            ManagedModelUnavailableReason::Missing,
            ManagedModelUnavailableReason::ProviderDisabled,
            ManagedModelUnavailableReason::RouteDisabled,
            ManagedModelUnavailableReason::NoAvailableMembers,
        ] {
            let local: Failure = reason.failure();
            let wire = serde_json::to_value(&local).unwrap();
            let remote: Failure = serde_json::from_value(wire).unwrap();
            let error = crate::diagnostic(remote);
            assert_eq!(error.code, crate::Code::InvalidArgument, "{reason:?}");
            assert_eq!(error.message, local.message, "{reason:?}");
            let cause = &error.details.as_ref().unwrap()["cause"];
            assert_eq!(cause["message"], local.message, "{reason:?}");
            assert_eq!(cause["code"], local.code, "{reason:?}");
            assert_eq!(cause["phase"], "managed_model_selection", "{reason:?}");
            assert_eq!(cause["class"], "rejected_input", "{reason:?}");
            assert_eq!(cause["rejected_field"], "模型", "{reason:?}");
        }
    }
}
