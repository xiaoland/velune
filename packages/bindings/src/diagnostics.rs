use crate::BindingError;
#[cfg(feature = "local-runtime")]
use std::path::Path;
use std::{sync::Arc, time::Instant};
use velune_application_api::{
    Command, DISPLAYED_ACTIVITY_CONFLICT, Failure, FailureClass, FailureDiagnostics,
    RecoveryContext, UserFacing,
};

pub(crate) enum RequestFailure {
    Binding(BindingError),
    Application(Failure),
}

impl From<BindingError> for RequestFailure {
    fn from(error: BindingError) -> Self {
        Self::Binding(error)
    }
}

impl From<Failure> for RequestFailure {
    fn from(error: Failure) -> Self {
        Self::Application(error)
    }
}

fn diagnostic_identifier<'a>(value: &'a serde_json::Value, keys: &[&str]) -> Option<&'a str> {
    fn collect<'a>(
        value: &'a serde_json::Value,
        keys: &[&str],
        found: &mut std::collections::BTreeSet<&'a str>,
    ) {
        match value {
            serde_json::Value::Object(fields) => {
                for (key, value) in fields {
                    if keys.contains(&key.as_str())
                        && let Some(id) = value.as_str().filter(|id| !id.is_empty())
                    {
                        found.insert(id);
                    }
                    collect(value, keys, found);
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    collect(value, keys, found);
                }
            }
            _ => {}
        }
    }
    let mut found = std::collections::BTreeSet::new();
    collect(value, keys, &mut found);
    (found.len() == 1).then(|| *found.first().unwrap())
}

#[derive(Clone)]
pub(crate) struct Diagnostics {
    pub(crate) telemetry: Arc<velune_telemetry::ClientTelemetry>,
}
impl Diagnostics {
    #[cfg(any(feature = "local-runtime", feature = "remote"))]
    pub(crate) fn with_telemetry(telemetry: Arc<velune_telemetry::ClientTelemetry>) -> Self {
        Self { telemetry }
    }
    #[cfg(feature = "local-runtime")]
    pub(crate) fn open(home: &Path) -> Result<Self, BindingError> {
        let platform = if cfg!(target_os = "macos") {
            "macos"
        } else if cfg!(target_os = "windows") {
            "windows"
        } else {
            "host"
        };
        let identity =
            velune_telemetry::TelemetryIdentity::new(platform, env!("CARGO_PKG_VERSION"))?;
        Ok(Self::with_telemetry(
            velune_telemetry::ClientTelemetry::open(home, identity, true, None)?,
        ))
    }
    #[cfg(any(feature = "local-runtime", feature = "remote"))]
    pub(crate) fn run<T>(
        &self,
        operation: &'static str,
        body: impl FnOnce() -> Result<T, BindingError>,
    ) -> Result<T, BindingError> {
        self.run_context(operation, None, body)
    }
    pub(crate) fn run_context<T>(
        &self,
        operation: &'static str,
        parent: Option<&velune_telemetry::TraceCarrier>,
        body: impl FnOnce() -> Result<T, BindingError>,
    ) -> Result<T, BindingError> {
        self.observe(operation, parent, None, None, || body().map_err(Into::into))
    }

    pub(crate) fn run_request<T>(
        &self,
        operation: &'static str,
        body: impl FnOnce() -> Result<T, RequestFailure>,
    ) -> Result<T, BindingError> {
        self.observe(operation, None, None, None, body)
    }

    pub(crate) fn run_command<T>(
        &self,
        operation: &'static str,
        parent: Option<&velune_telemetry::TraceCarrier>,
        command: Command,
        body: impl FnOnce(Command) -> Result<T, RequestFailure>,
    ) -> Result<T, BindingError> {
        let input = command.diagnostic_input();
        let target = command.traits().diagnostic_target().map(|target| {
            (
                target.runtime_id.to_owned(),
                target.conversation_id.map(str::to_owned),
            )
        });
        self.observe(operation, parent, Some(input), target, || body(command))
    }

    fn observe<T>(
        &self,
        operation: &'static str,
        parent: Option<&velune_telemetry::TraceCarrier>,
        input: Option<serde_json::Value>,
        target: Option<(String, Option<String>)>,
        body: impl FnOnce() -> Result<T, RequestFailure>,
    ) -> Result<T, BindingError> {
        let mut observation = self.telemetry.operation(operation, parent);
        if operation == "bindings.remote.connect" && parent.is_none() {
            observation.correlation_gap(velune_telemetry::CorrelationGap::MissingParent);
        }
        let parameters = input
            .as_ref()
            .map(|input| input.get("parameters").unwrap_or(input));
        let id = |keys: &[&str]| {
            keys.iter().find_map(|key| {
                parameters?
                    .get(*key)?
                    .as_str()
                    .filter(|value| !value.is_empty())
            })
        };
        let context = RecoveryContext {
            conversation_id: id(&[
                "conversation_id",
                "conversationId",
                "source_conversation_id",
            ]),
            target: id(&[
                "target_runtime_id",
                "runtime_id",
                "runtimeId",
                "provider_id",
                "providerId",
            ]),
        };
        let conversation_id = target
            .as_ref()
            .and_then(|(_, id)| id.as_deref())
            .or(context.conversation_id)
            .or_else(|| {
                diagnostic_identifier(
                    parameters?,
                    &[
                        "conversation_id",
                        "conversationId",
                        "conversationID",
                        "source_conversation_id",
                        "sourceConversationId",
                        "sourceConversationID",
                    ],
                )
            });
        let runtime_id = target
            .as_ref()
            .map(|(runtime, _)| runtime.as_str())
            .or(context.target)
            .or_else(|| {
                diagnostic_identifier(
                    parameters?,
                    &[
                        "runtime_id",
                        "runtimeId",
                        "runtimeID",
                        "target_runtime_id",
                        "targetRuntimeId",
                        "targetRuntimeID",
                    ],
                )
            });
        observation.session_identity(conversation_id, runtime_id);
        let conversation_id_sha256 = conversation_id.map(velune_telemetry::diagnostic_id);
        let operation_id = observation.operation_id.clone();
        let result = observation.run(|| {
            let started = Instant::now();
            body().map_err(|failure| {
                let (error, diagnostics) = match failure {
                    RequestFailure::Binding(error) => (error, FailureDiagnostics::default()),
                    RequestFailure::Application(mut failure) => {
                        let diagnostics = std::mem::take(&mut failure.diagnostics);
                        (failure.into(), diagnostics)
                    }
                };
                let BindingError::Diagnostic {
                    code,
                    phase,
                    detail,
                    request_id,
                    failure_class: class,
                    user_facing: mut copy,
                    ..
                } = error;
                copy.title = crate::user_facing::operation_title(operation);
                if copy.recovery.is_empty()
                    && matches!(
                        class,
                        FailureClass::Busy | FailureClass::NeedsAuth | FailureClass::OutcomeUnknown
                    )
                {
                    copy.recovery =
                        UserFacing::for_class(copy.title.clone(), class, None, context).recovery;
                }
                copy.apply_outcome(class, &code, &phase, context);
                if code != DISPLAYED_ACTIVITY_CONFLICT {
                    let user_facing = serde_json::to_string(&copy).expect("serialize user-facing text");
                    let origin = diagnostics.origin();
                    let chain = diagnostics.chain_json(&detail);
                    let shutdown_work_ids = (!diagnostics.shutdown_work_ids().is_empty())
                        .then(|| serde_json::to_string(diagnostics.shutdown_work_ids()).expect("serialize shutdown work IDs"));
                    let input = input.as_ref().map(serde_json::Value::to_string);
                    tracing::event!(
                        name: "operation_failed", target: "velune_bindings", tracing::Level::ERROR,
                        event = "operation_failed", velune.event.name = "operation_failed",
                        velune.operation.id = operation_id.as_str(), velune.operation = operation,
                        code = code.as_str(), phase = phase.as_str(), detail = detail.as_str(),
                        logical_conversation_id_sha256 = conversation_id_sha256.as_deref(), runtime_id, item_count = 1u64,
                        error.type = class.as_str(), velune.problem.user_facing = user_facing.as_str(),
                        code.file.path = origin.map(std::panic::Location::file),
                        code.line.number = origin.map(|location| u64::from(location.line())),
                        error.chain = chain.as_str(), operation.input = input.as_deref(),
                        velune.problem.shutdown_work_ids = shutdown_work_ids.as_deref(),
                        elapsed_ms = started.elapsed().as_millis() as u64
                    );
                }
                BindingError::Diagnostic {
                    code,
                    phase,
                    detail,
                    operation_id,
                    request_id,
                    failure_class: class,
                    user_facing: copy,
                }
            })
        });
        let outcome = match &result {
            Ok(_) => velune_telemetry::Outcome::Success,
            Err(BindingError::Diagnostic {
                code,
                failure_class,
                request_id,
                ..
            }) => {
                if let Some(request) = request_id {
                    observation.request_identity(
                        &request.incarnation,
                        &request.client,
                        request.sequence,
                    );
                }
                if code == DISPLAYED_ACTIVITY_CONFLICT {
                    observation.complete_expected_conflict();
                    return result;
                }
                observation.failure_class(*failure_class);
                if *failure_class == FailureClass::OutcomeUnknown {
                    velune_telemetry::Outcome::Unknown
                } else {
                    velune_telemetry::Outcome::Failure
                }
            }
        };
        observation.complete(outcome);
        result
    }
}

#[cfg(all(test, feature = "local-runtime"))]
mod tests;
