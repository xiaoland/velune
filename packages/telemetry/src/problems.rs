mod configuration;
mod journal;
mod legacy;
mod reducer;
mod runtime;
pub(crate) use runtime::ProblemRuntime;

use crate::{ClientTelemetry, Error, Result};
use serde::{Deserialize, Serialize};
use velune_application_api::{
    FailureClass, FailureDetails, LocalizedText, RecoveryAction, UserFacing,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiagnosticProblem {
    pub id: String,
    pub occurred_at_unix_ms: i64,
    pub source: String,
    pub detail: String,
    pub code: Option<String>,
    pub phase: Option<String>,
    pub operation_id: Option<String>,
    pub peer_id: Option<String>,
    pub activity_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logical_conversation_id_sha256: Option<String>,
    pub resolved_at_unix_ms: Option<i64>,
    #[serde(default, rename = "class")]
    pub failure_class: FailureClass,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<LocalizedText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<LocalizedText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<Vec<RecoveryAction>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shutdown_work_ids: Vec<String>,
}

impl DiagnosticProblem {
    fn inherit_context(&mut self, prior: &Self) {
        if self.runtime_id.is_none() {
            self.runtime_id.clone_from(&prior.runtime_id);
        }
        if self.logical_conversation_id_sha256.is_none() {
            self.logical_conversation_id_sha256
                .clone_from(&prior.logical_conversation_id_sha256);
        }
        if self.title.is_none() {
            self.title.clone_from(&prior.title);
        }
        if self.explanation.is_none() {
            self.explanation.clone_from(&prior.explanation);
        }
        if self.recovery.is_none() {
            self.recovery.clone_from(&prior.recovery);
        }
        if self.shutdown_work_ids.is_empty() {
            self.shutdown_work_ids.clone_from(&prior.shutdown_work_ids);
        }
    }
}

/// Stable identity and readable context supplied by the activity owner.
#[derive(Clone, Debug, Serialize, Deserialize, uniffi::Record)]
pub struct ProblemActivity {
    pub id: String,
    pub operation: LocalizedText,
    pub subject: String,
    pub conversation_id: Option<String>,
    pub peer_id: Option<String>,
}

/// Attempts are positive, monotonically increasing within an activity.
/// Allocate once when the attempt starts, and reuse for every delivery.
#[derive(Clone, Debug, Serialize, Deserialize, uniffi::Enum)]
pub enum ProblemEvent {
    Failed {
        activity: ProblemActivity,
        attempt: u64,
        failure: FailureDetails,
        occurred_at_unix_ms: i64,
        operation_id: Option<String>,
        #[serde(default)]
        user_facing: Option<UserFacing>,
    },
    /// A host status returned by an actual read. The opaque status identity is
    /// used only for replay detection, never as an attempt watermark.
    Observed {
        activity: ProblemActivity,
        attempt: u64,
        observation_id: String,
        failure: Option<FailureDetails>,
        occurred_at_unix_ms: i64,
    },
    Recovered {
        activity_id: String,
        through_attempt: u64,
        occurred_at_unix_ms: i64,
    },
    Dismissed {
        record_id: String,
        through_attempt: u64,
        occurred_at_unix_ms: i64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
pub enum ProblemStatus {
    Open,
    Recovered,
    Superseded,
    Dismissed,
}

/// The core supplies the entire lifecycle and presentation context.
#[derive(Clone, Debug, Serialize, Deserialize, uniffi::Record)]
pub struct ProblemRecord {
    pub id: String,
    pub activity: ProblemActivity,
    pub attempt: u64,
    pub failure: FailureDetails,
    pub user_facing: UserFacing,
    pub first_occurred_at_unix_ms: i64,
    pub last_occurred_at_unix_ms: i64,
    pub occurrences: u64,
    pub status: ProblemStatus,
    pub ended_at_unix_ms: Option<i64>,
    pub operation_id: Option<String>,
}

/// A committed read boundary. Install snapshots in revision order even if
/// asynchronous reads complete out of order.
#[derive(Clone, Debug, Serialize, Deserialize, uniffi::Record)]
pub struct ProblemSnapshot {
    pub revision: u64,
    pub records: Vec<ProblemRecord>,
}

impl ClientTelemetry {
    /// Allocate a scope-wide watermark from a durably reserved range at operation start.
    pub fn begin_problem_attempt(&self, scope: &str) -> Result<u64> {
        self.allocate_problem_attempt(scope)
    }

    /// Atomically commit one problem event and return the resulting visible records.
    pub fn apply_problem_event(&self, scope: &str, event: ProblemEvent) -> Result<ProblemSnapshot> {
        event.validate()?;
        let import_raw = !matches!(
            &event,
            ProblemEvent::Recovered { .. } | ProblemEvent::Observed { failure: None, .. }
        );
        self.problem_transaction_with_raw(scope, import_raw, |state| state.apply(event))
    }

    pub fn problem_records(&self, scope: &str) -> Result<ProblemSnapshot> {
        self.problem_transaction(scope, |_| Ok(()))
    }

    // Legacy host observations and compatibility readers. Native clients use ProblemEvent.
    pub fn record_problem(&self, scope: &str, problem: DiagnosticProblem) -> Result<()> {
        if problem.id.trim().is_empty() || problem.source.trim().is_empty() {
            return Err(Error::InvalidProblemEvent);
        }
        if serde_json::to_vec(&problem)?.len() > journal::MAX_EVENT_BYTES {
            return Err(Error::ProblemEventTooLarge);
        }
        self.problem_transaction(scope, |state| state.record_legacy(problem, None, None))?;
        Ok(())
    }

    pub fn resolve_problems(&self, scope: &str, ids: Vec<String>) -> Result<()> {
        self.problem_transaction(scope, |state| state.finish_legacy(ids, false, now()))?;
        Ok(())
    }

    pub fn dismiss_problems(&self, scope: &str, ids: Vec<String>) -> Result<()> {
        self.problem_transaction(scope, |state| state.finish_legacy(ids, true, now()))?;
        Ok(())
    }

    pub fn problems(&self, scope: &str) -> Result<Vec<DiagnosticProblem>> {
        self.with_problem_state(scope, |state| {
            let mut result = state.diagnostics()?;
            if let Some(health) = self
                .local_log_health()
                .filter(|health| health.dropped_records > 0 || health.failed_writes > 0)
            {
                result.push(legacy::storage_health(health));
            }
            Ok(result)
        })
    }
}

impl ProblemEvent {
    fn validate(&self) -> Result<()> {
        let nonempty = |text: &str| !text.trim().is_empty();
        let valid = match self {
            Self::Failed {
                activity,
                attempt,
                failure,
                ..
            } => {
                *attempt > 0
                    && nonempty(&activity.id)
                    && nonempty(&activity.operation.template)
                    && nonempty(&activity.subject)
                    && nonempty(&failure.code)
                    && nonempty(&failure.phase)
                    && nonempty(&failure.message)
            }
            Self::Observed {
                activity,
                attempt,
                observation_id,
                failure,
                ..
            } => {
                *attempt > 0
                    && nonempty(&activity.id)
                    && nonempty(&activity.operation.template)
                    && nonempty(&activity.subject)
                    && nonempty(observation_id)
                    && failure.as_ref().is_none_or(|f| {
                        nonempty(&f.code) && nonempty(&f.phase) && nonempty(&f.message)
                    })
            }
            Self::Recovered {
                activity_id,
                through_attempt,
                ..
            } => *through_attempt > 0 && nonempty(activity_id),
            Self::Dismissed {
                record_id,
                through_attempt,
                ..
            } => *through_attempt > 0 && nonempty(record_id),
        };
        if !valid {
            return Err(Error::InvalidProblemEvent);
        }
        if serde_json::to_vec(self)?.len() > journal::MAX_EVENT_BYTES {
            return Err(Error::ProblemEventTooLarge);
        }
        Ok(())
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests;

#[test]
fn mcp_expected_errors_do_not_create_user_problems() {
    use crate::*;
    let root = tempfile::tempdir().unwrap();
    let owner = ClientTelemetry::open_service(
        root.path(),
        TelemetryIdentity::new("test", "fixture").unwrap(),
        None,
    )
    .unwrap();
    let fail = |stage, code| {
        let mut op = owner.mcp_call(
            McpEntrypoint::Collaboration,
            McpToolName::Read,
            McpIntentStatus::Missing,
        );
        op.complete_mcp(Outcome::Failure, Some((stage, code)), None);
        assert!(owner.flush());
    };
    fail(
        McpErrorStage::SchemaValidation,
        McpErrorCode::InvalidArgument,
    );
    fail(McpErrorStage::Execution, McpErrorCode::Forbidden);
    assert!(owner.problems("test").unwrap().is_empty());
    fail(McpErrorStage::Persistence, McpErrorCode::Unavailable);
    assert_eq!(owner.problems("test").unwrap().len(), 1);
    owner.shutdown().unwrap();
}
