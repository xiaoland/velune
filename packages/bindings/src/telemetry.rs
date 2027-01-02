use crate::BindingError;
use std::{path::Path, sync::Arc};
use velune_application_api::{
    ComposerPlan, ComposerRuntimeChoice, ComposerTargetBasis, ComposerTargetChoices,
    ConfigurationSnapshot, Failure, FailureClass, PreparedComposerTarget, RuntimeComposerChoices,
    RuntimeModelCatalog,
};
use velune_telemetry::{
    TelemetryExportHealth, TelemetryPreference, TelemetryPreparation, TelemetryProfile,
    TelemetrySnapshot, TelemetryTestResult,
};

#[cfg(test)]
mod composer_tests;
#[cfg(test)]
mod problem_tests;

#[derive(Clone, uniffi::Record)]
pub struct BindingTelemetryOptions {
    pub home_directory: String,
    pub platform: String,
    pub version: String,
    pub development_profile: Option<String>,
    pub run_id: Option<String>,
    pub local_logs: bool,
}
impl From<velune_telemetry::Error> for BindingError {
    fn from(error: velune_telemetry::Error) -> Self {
        use velune_telemetry::Error::*;
        let (code, class) = match error {
            Closed => return BindingError::closed(),
            Conflict => ("telemetry_revision_conflict", FailureClass::Stale),
            NoPreparation => ("invalid_operation", FailureClass::Stale),
            Transport | Unavailable => ("invalid_operation", FailureClass::Unavailable),
            Io(_) => ("invalid_operation", FailureClass::Io),
            _ => ("invalid_operation", FailureClass::Defect),
        };
        let mut failure = Failure::new(class, error.to_string()).with_code(code);
        failure.phase = "telemetry_config".into();
        failure.into()
    }
}

fn preference_failure(error: velune_telemetry::Error) -> BindingError {
    use velune_telemetry::Error::*;
    let field = match error {
        InvalidEndpoint => "遥测地址",
        InvalidSampling => "遥测采样率",
        InvalidHeaders => "遥测认证头",
        TooLarge => "遥测配置",
        MissingProfile => "遥测接收端",
        _ => return error.into(),
    };
    let failure = Failure::rejected_input(field, error.to_string());
    BindingError::from(failure).with_title("bindings.telemetry.save")
}

#[derive(uniffi::Object)]
pub struct VeluneTelemetry {
    pub(crate) owner: Arc<velune_telemetry::ClientTelemetry>,
}
#[uniffi::export]
impl VeluneTelemetry {
    /// Resolve locally under this client's diagnostic dispatcher, even for a remote conversation.
    pub fn prepare_composer_plan(
        &self,
        prepared: PreparedComposerTarget,
        choices: Option<ComposerTargetChoices>,
        catalog: Option<RuntimeModelCatalog>,
        reuse_preference: bool,
    ) -> Option<ComposerPlan> {
        tracing::dispatcher::with_default(&self.owner.dispatch(), || {
            velune_application_api::prepare_composer_plan(
                prepared,
                choices,
                catalog,
                reuse_preference,
            )
        })
    }

    pub fn prepare_window_composer_plan(
        &self,
        prepared: PreparedComposerTarget,
        choices: Option<ComposerTargetChoices>,
        catalog: Option<RuntimeModelCatalog>,
        window: Option<ComposerRuntimeChoice>,
        application: Option<RuntimeComposerChoices>,
        reuse_preference: bool,
    ) -> Option<ComposerPlan> {
        tracing::dispatcher::with_default(&self.owner.dispatch(), || {
            velune_application_api::prepare_window_composer_plan(
                prepared,
                choices,
                catalog,
                window,
                application,
                reuse_preference,
            )
        })
    }

    pub fn resolve_composer_plan(
        &self,
        basis: ComposerTargetBasis,
        choices: ComposerTargetChoices,
        catalog: Option<RuntimeModelCatalog>,
        reuse_preference: bool,
    ) -> Option<ComposerPlan> {
        tracing::dispatcher::with_default(&self.owner.dispatch(), || {
            velune_application_api::resolve_composer_plan(basis, choices, catalog, reuse_preference)
        })
    }

    pub fn begin_problem_attempt(&self, scope: String) -> Result<u64, BindingError> {
        Ok(self.owner.begin_problem_attempt(&scope)?)
    }

    pub fn reconcile_configuration_problems(
        &self,
        scope: String,
        peer_id: String,
        device_name: String,
        attempt: u64,
        snapshot: ConfigurationSnapshot,
        occurred_at_unix_ms: i64,
    ) -> Result<velune_telemetry::ProblemSnapshot, BindingError> {
        Ok(self.owner.reconcile_configuration_problems(
            &scope,
            peer_id,
            device_name,
            attempt,
            snapshot,
            occurred_at_unix_ms,
        )?)
    }

    pub fn apply_problem_event(
        &self,
        scope: String,
        event: velune_telemetry::ProblemEvent,
    ) -> Result<velune_telemetry::ProblemSnapshot, BindingError> {
        Ok(self.owner.apply_problem_event(&scope, event)?)
    }

    pub fn problem_records(
        &self,
        scope: String,
    ) -> Result<velune_telemetry::ProblemSnapshot, BindingError> {
        Ok(self.owner.problem_records(&scope)?)
    }

    // Transitional projections; remove after the 7b client migration.
    pub fn problems(
        &self,
        scope: String,
    ) -> Result<Vec<velune_telemetry::DiagnosticProblem>, BindingError> {
        Ok(self.owner.problems(&scope)?)
    }
    pub fn record_problem(
        &self,
        scope: String,
        problem: velune_telemetry::DiagnosticProblem,
    ) -> Result<(), BindingError> {
        Ok(self.owner.record_problem(&scope, problem)?)
    }
    pub fn resolve_problems(&self, scope: String, ids: Vec<String>) -> Result<(), BindingError> {
        Ok(self.owner.resolve_problems(&scope, ids)?)
    }
    pub fn dismiss_problems(&self, scope: String, ids: Vec<String>) -> Result<(), BindingError> {
        Ok(self.owner.dismiss_problems(&scope, ids)?)
    }
    #[uniffi::constructor]
    pub fn open(options: BindingTelemetryOptions) -> Result<Arc<Self>, BindingError> {
        let mut identity =
            velune_telemetry::TelemetryIdentity::new(&options.platform, &options.version)?;
        if options.run_id.as_ref().is_some_and(|id| {
            id.len() > 128 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }) {
            return Err(BindingError::invalid("开发运行编号无效"));
        }
        identity.run_id = options.run_id;
        let owner = velune_telemetry::ClientTelemetry::open(
            Path::new(&options.home_directory),
            identity,
            options.local_logs,
            options.development_profile.as_deref().map(Path::new),
        )?;
        Ok(Arc::new(Self { owner }))
    }
    pub fn snapshot(&self) -> Result<TelemetrySnapshot, BindingError> {
        Ok(self.owner.snapshot()?)
    }
    pub fn observe_status(&self) -> Arc<VeluneTelemetryStatusObserver> {
        Arc::new(VeluneTelemetryStatusObserver(self.owner.observe_status()))
    }
    pub fn profile_for_editing(&self) -> Result<Option<TelemetryProfile>, BindingError> {
        Ok(self.owner.saved_profile()?)
    }
    pub fn saved_settings(&self) -> Result<velune_telemetry::TelemetrySettings, BindingError> {
        Ok(self.owner.saved_settings()?)
    }
    pub fn pending_activation(
        &self,
        revision: u64,
    ) -> Result<Option<TelemetryPreparation>, BindingError> {
        Ok(self.owner.pending_activation(revision)?)
    }
    pub fn prepare_saved(&self) -> Result<TelemetryPreparation, BindingError> {
        Ok(self.owner.prepare_saved()?)
    }
    pub fn prepare(
        &self,
        expected_revision: u64,
        preference: TelemetryPreference,
        profile: Option<TelemetryProfile>,
    ) -> Result<TelemetryPreparation, BindingError> {
        self.owner
            .prepare(expected_revision, preference, profile)
            .map_err(preference_failure)
    }
    pub fn commit(&self, preparation_id: String) -> Result<u64, BindingError> {
        Ok(self.owner.commit(&preparation_id)?)
    }
    pub fn confirm_native(&self, revision: u64, active: bool) -> Result<(), BindingError> {
        Ok(self.owner.confirm_native(revision, active)?)
    }
    pub fn cancel_preparation(&self, preparation_id: String) -> Result<(), BindingError> {
        Ok(self.owner.cancel_preparation(&preparation_id)?)
    }
    pub fn send_test(
        &self,
        profile: TelemetryProfile,
    ) -> Result<TelemetryTestResult, BindingError> {
        Ok(self.owner.send_test(&profile)?)
    }
    pub fn flush(&self) -> bool {
        self.owner.flush()
    }
    pub fn report_native_drops(
        &self,
        revision: u64,
        signal: String,
        count: u64,
    ) -> Result<(), BindingError> {
        Ok(self.owner.report_native_drops(revision, &signal, count)?)
    }
    pub fn report_native_export(
        &self,
        revision: u64,
        health: TelemetryExportHealth,
    ) -> Result<(), BindingError> {
        Ok(self.owner.report_native_export(revision, health)?)
    }
    pub fn shutdown(&self) -> Result<(), BindingError> {
        Ok(self.owner.shutdown()?)
    }
}

#[derive(uniffi::Object)]
pub struct VeluneTelemetryStatusObserver(velune_telemetry::StatusObserver);

#[uniffi::export]
impl VeluneTelemetryStatusObserver {
    pub fn cancel(&self) {
        self.0.cancel();
    }
    pub fn next_change(&self) -> Result<TelemetrySnapshot, BindingError> {
        Ok(self.0.next_change()?)
    }
}
