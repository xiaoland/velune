//! Client bindings. Lifecycle owns handles, dispatch selects the backend, and each feature owns its exported methods.

#[cfg(all(target_os = "android", feature = "remote"))]
mod android;
mod diagnostics;
mod linked_file;
pub use linked_file::*;
mod markdown;
mod telemetry;
mod transcript_files;
pub use telemetry::*;
#[cfg(feature = "remote")]
mod remote;
#[cfg(feature = "remote")]
mod remote_state;
#[cfg(feature = "remote")]
pub use remote_state::*;
#[cfg(feature = "remote-diagnostics")]
mod transport_probe;
#[cfg(feature = "remote-diagnostics")]
mod transport_trace;
#[cfg(feature = "remote")]
pub use remote::*;
#[cfg(feature = "remote-diagnostics")]
pub use transport_probe::*;
#[cfg(feature = "remote-diagnostics")]
pub use transport_trace::*;

use std::sync::Arc;
#[cfg(not(feature = "local-runtime"))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
#[cfg(feature = "local-runtime")]
use velune_application::{ApplicationService, Error, Options};
use velune_application_api::conversation::{EditPlacement, RuntimeInteractionReply};
use velune_application_api::*;

uniffi::setup_scaffolding!();
uniffi::use_remote_type!(velune_application_api::ModelRoute);
uniffi::use_remote_type!(velune_application_api::QuotaLimit);

mod user_facing;

#[derive(uniffi::Object)]
pub struct VeluneSendCancellation {
    #[cfg(feature = "local-runtime")]
    local: velune_application::SubmissionCancellation,
    #[cfg(not(feature = "local-runtime"))]
    cancelled: AtomicBool,
}

#[uniffi::export]
impl VeluneSendCancellation {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            #[cfg(feature = "local-runtime")]
            local: Default::default(),
            #[cfg(not(feature = "local-runtime"))]
            cancelled: AtomicBool::new(false),
        })
    }
    pub fn cancel(&self) {
        #[cfg(feature = "local-runtime")]
        self.local.cancel();
        #[cfg(not(feature = "local-runtime"))]
        self.cancelled.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        #[cfg(feature = "local-runtime")]
        return self.local.is_cancelled();
        #[cfg(not(feature = "local-runtime"))]
        self.cancelled.load(Ordering::Acquire)
    }
}

#[cfg(all(target_os = "macos", feature = "local-runtime"))]
#[derive(uniffi::Record)]
pub struct NativeUserMessageWake {
    pub conversation_id: Option<String>,
}

#[cfg(all(target_os = "macos", feature = "local-runtime"))]
#[derive(uniffi::Object)]
pub struct VeluneNativeUserMessageEvents {
    events: velune_application::NativeUserMessageEvents,
}

#[cfg(all(target_os = "macos", feature = "local-runtime"))]
#[uniffi::export]
impl VeluneNativeUserMessageEvents {
    pub async fn next(&self) -> Option<NativeUserMessageWake> {
        Some(NativeUserMessageWake {
            conversation_id: self.events.next().await?.conversation_id,
        })
    }
}

macro_rules! request {
    ($owner:ident, $name:literal, $variant:ident { $($field:ident),* $(,)? };
        cancellation = $cancel:expr, mismatch = $mismatch:literal) => {{
        let command = Command::$variant { $($field),* };
        match $owner.request_cancellable(concat!("bindings.", $name), command, $cancel)? {
            Response::$variant(value) => Ok(value),
            _ => Err(BindingError::contract($mismatch)),
        }
    }};
    ($owner:ident, $name:literal, $variant:ident $( { $($field:ident),* } )? => $response:ident) => {
        match $owner.request(concat!("bindings.", $name), Command::$variant $( { $($field),* } )?)? {
            Response::$response(value) => Ok(value),
            _ => Err(BindingError::mismatched_response(
                concat!("bindings.", $name), "应用返回了不匹配的具名结果",
            )),
        }
    };
    ($owner:ident, $name:literal, $variant:ident $( { $($field:ident),* } )?) => {
        request!($owner, $name, $variant $( { $($field),* } )? => $variant)
    };
    ($owner:ident, $name:literal, $variant:ident $( { $($field:ident),* } )?; unit) => {
        match $owner.request(concat!("bindings.", $name), Command::$variant $( { $($field),* } )?)? {
            Response::$variant => Ok(()),
            _ => Err(BindingError::mismatched_response(
                concat!("bindings.", $name), "应用返回了不匹配的具名结果",
            )),
        }
    };
}

mod analytics;
mod attachments;
mod authentication;
mod background;
mod browser;
mod catalog;
mod changes;
mod collaboration;
mod composer;
mod dispatch;
mod edited_message;
mod handoff;
mod history;
mod lifecycle;
mod preferences;
mod providers;
mod quota_display;
mod resources;
mod runtimes;
mod turns;
mod working_changes;
mod workspaces;

#[cfg(feature = "local-runtime")]
pub use catalog::default_codex_client_version;
pub use catalog::{
    acp_auto_compaction_accepts, acp_session_model, api_account_service_name,
    can_bind_acp_auto_compaction_option, is_acp_auto_compaction_option, provider_billing_service,
    provider_quota_sources, provider_subscription_template, provider_templates,
    runtime_default_permission, runtime_model_auto_compactions, runtime_new_conversation_choice,
    runtime_start_choice, runtime_with_default_permission, runtime_with_new_conversation_choice,
};
pub use edited_message::*;
pub use handoff::BindingQueuedHandoffSummary;
pub use history::BindingMessageReference;
#[cfg(feature = "remote")]
use lifecycle::validate_client_view_id;
pub use quota_display::{
    project_quota_group, quota_balance_name, quota_ceiling_text, quota_credits_text,
    quota_limit_option, quota_origin_label, quota_status_display, quota_status_text,
    quota_window_name,
};
pub use workspaces::*;

#[derive(Clone, uniffi::Record)]
pub struct BindingOptions {
    pub home_directory: String,
    pub resources_directory: String,
}

#[derive(Clone)]
enum Backend {
    #[cfg(feature = "local-runtime")]
    Local(ApplicationService),
    #[cfg(feature = "remote")]
    Remote(Arc<remote::RemoteApplication>),
}

impl Backend {
    fn is_remote(&self) -> bool {
        match *self {
            #[cfg(feature = "local-runtime")]
            Self::Local(_) => false,
            #[cfg(feature = "remote")]
            Self::Remote(_) => true,
        }
    }
}

enum ShutdownMode {
    Idle,
    StoppingWork,
    StoppingWorkForRestart,
}

#[derive(uniffi::Object)]
pub struct VeluneApplication {
    application: Arc<Mutex<Option<Backend>>>,
    client_view: ClientView,
    trace_carrier: Option<velune_telemetry::TraceCarrier>,
    composer_authority: Option<Arc<VeluneApplication>>,
    diagnostics: diagnostics::Diagnostics,
    resource_catalog_install: Arc<Mutex<resources::CatalogInstall>>,
    model_catalog_install: Arc<Mutex<composer::ModelCatalogInstall>>,
    #[cfg(all(feature = "local-runtime", feature = "remote"))]
    remote_service: Arc<Mutex<Option<Arc<remote::ServiceOwner>>>>,
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum BindingError {
    #[error("{detail}（诊断编号：{operation_id}）")]
    Diagnostic {
        detail: String,
        code: String,
        phase: String,
        operation_id: String,
        request_id: Option<Box<RequestId>>,
        failure_class: FailureClass,
        user_facing: Box<UserFacing>,
    },
}

#[cfg(feature = "local-runtime")]
impl From<Error> for BindingError {
    fn from(error: Error) -> Self {
        Failure::from(error).into()
    }
}

#[uniffi::export]
pub fn executable_health_failure(
    health: velune_application_api::HarnessExecutableHealth,
) -> Option<FailureDetails> {
    health.diagnostic().map(Failure::into_details)
}

#[uniffi::export]
pub fn executable_health_observation_key(
    health: velune_application_api::HarnessExecutableHealth,
) -> Option<String> {
    match health {
        velune_application_api::HarnessExecutableHealth::Unavailable { reason, .. } => {
            reason.observation_key()
        }
        _ => None,
    }
}

// For failures that reach a client inside a record rather than as an error, e.g. management receipts.
// The title is generic so the client's own label names the operation.
#[uniffi::export]
pub fn classify_failure(failure: FailureDetails) -> FailureClass {
    failure.class()
}

#[uniffi::export]
pub fn failure_user_facing(failure: FailureDetails) -> UserFacing {
    UserFacing::for_failure(
        &failure,
        user_facing::operation_title(""),
        RecoveryContext::default(),
    )
}

impl From<Failure> for BindingError {
    fn from(error: Failure) -> Self {
        let failure_class = error.class();
        let user_facing = UserFacing::for_failure(
            &error,
            user_facing::operation_title(""),
            RecoveryContext::default(),
        );
        let details = error.into_details();
        Self::Diagnostic {
            failure_class,
            user_facing: Box::new(user_facing),
            detail: details.message,
            code: details.code,
            phase: details.phase,
            operation_id: String::new(),
            request_id: None,
        }
    }
}

#[uniffi::export]
pub fn first_turn_result(outcome: FirstTurnOutcome) -> Result<SnapshotResult, BindingError> {
    match outcome {
        FirstTurnOutcome::Sent { result }
        | FirstTurnOutcome::NotSent {
            result: Some(result),
            ..
        }
        | FirstTurnOutcome::Unknown {
            result: Some(result),
            ..
        } => Ok(*result),
        FirstTurnOutcome::Accepted { failure }
        | FirstTurnOutcome::NotSent { failure, .. }
        | FirstTurnOutcome::Unknown { failure, .. } => {
            Err(BindingError::from(failure).with_title("bindings.send_turn"))
        }
    }
}

impl BindingError {
    fn new(class: FailureClass, code: &str, detail: impl Into<String>) -> Self {
        Failure::new(class, detail).with_code(code).into()
    }

    fn closed() -> Self {
        Self::new(FailureClass::Closed, "application_closed", "本地核心已关闭")
    }

    fn unavailable() -> Self {
        Self::new(
            FailureClass::Unavailable,
            "application_unavailable",
            "本地核心不可用",
        )
    }

    fn invalid(detail: impl Into<String>) -> Self {
        Self::new(FailureClass::Defect, "invalid_operation", detail)
    }

    fn contract(detail: impl Into<String>) -> Self {
        Self::new(FailureClass::Defect, "contract_failed", detail)
    }

    fn unsupported(detail: impl Into<String>) -> Self {
        Self::new(FailureClass::Unsupported, "unsupported_operation", detail)
    }

    fn with_title(mut self, operation: &str) -> Self {
        let Self::Diagnostic { user_facing, .. } = &mut self;
        user_facing.title = user_facing::operation_title(operation);
        self
    }

    #[cfg(feature = "remote")]
    fn with_request_id(mut self, request: Option<RequestId>) -> Self {
        let Self::Diagnostic { request_id, .. } = &mut self;
        *request_id = request.map(Box::new);
        self
    }

    fn mismatched_response(operation: &str, detail: &str) -> Self {
        Self::contract(detail).with_title(operation)
    }

    fn composer_target_changed() -> Self {
        Self::new(
            FailureClass::Stale,
            "contract_failed",
            "准备期间目标执行身份发生变化，请重试",
        )
        .with_title("bindings.prepare_composer_target")
    }
}

#[cfg(all(test, unix, feature = "local-runtime"))]
mod client_view_tests;
#[cfg(all(test, unix, feature = "local-runtime"))]
mod cohub_address_tests;
#[cfg(all(test, feature = "local-runtime"))]
mod edited_target_tests;
#[cfg(all(test, unix, feature = "local-runtime"))]
mod restart_shutdown_tests;

#[cfg(all(test, unix, feature = "external-control"))]
mod runtime_catalog_tests;
