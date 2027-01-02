use super::*;

pub(super) struct WakeDiagnostic {
    pub(super) conversation_id_sha256: String,
    pub(super) runtime_id: String,
    pub(super) source_id: String,
    pub(super) sequence: u64,
    pub(super) turn_operation_id: Option<String>,
}

impl WakeDiagnostic {
    pub(super) fn emit(&self, phase: &'static str, reason: &'static str) {
        tracing::info!(target: "velune_application", event = "reminder_delivery",
            phase, reason, runtime_id = %self.runtime_id,
            logical_conversation_id_sha256 = %self.conversation_id_sha256,
            source_id = %self.source_id, reminder_sequence = self.sequence,
            turn_operation_id = self.turn_operation_id.as_deref(), item_count = 1u64);
    }

    pub(super) fn complete(&self, result: Result<(), &RuntimeError>) {
        match result {
            Ok(()) => self.emit("delivered", "submission_accepted"),
            Err(error) if error.delivery_accepted() => {
                self.emit("delivered", "accepted_with_failure")
            }
            Err(error) => self.emit("failed", error.class().as_str()),
        }
    }
}

impl CoreRuntime {
    pub(in crate::local) fn record_wake_completion(
        &mut self,
        ticket: execution_workers::ExecutionTicket,
        result: &Result<execution_workers::ExecutionSuccess, RuntimeError>,
    ) {
        use execution_workers::ExecutionSuccess;
        let Some(diagnostic) = self.collaboration.wake_diagnostics.remove(&ticket) else {
            return;
        };
        match result {
            Ok(ExecutionSuccess::Cohub {
                receipt: Some(crate::SubmissionReceipt::Queued { .. }),
                ..
            }) => {
                diagnostic.emit("queued", "native_queue");
            }
            Ok(success) => {
                diagnostic.complete(success.submission_failure().as_ref().map_or(Ok(()), Err))
            }
            Err(error) => diagnostic.complete(Err(error)),
        }
    }
}

#[cfg(test)]
#[test]
fn reminder_receipt_logs_are_locatable_and_failures_are_not_delivered() {
    let root = velune_test_support::TempRoot::new("wake-log-contract");
    let telemetry = velune_telemetry::ClientTelemetry::open(
        root.path(),
        velune_telemetry::TelemetryIdentity::new("test", "synthetic").unwrap(),
        true,
        None,
    )
    .unwrap();
    let diagnostic = WakeDiagnostic {
        conversation_id_sha256: velune_telemetry::diagnostic_id("fixture-session"),
        runtime_id: "fixture-runtime".into(),
        source_id: velune_telemetry::diagnostic_id("fixture-source"),
        sequence: 7,
        turn_operation_id: Some("fixture-turn".into()),
    };
    tracing::dispatcher::with_default(&telemetry.dispatch(), || {
        diagnostic.complete(Ok(()));
        diagnostic.complete(Err(&RuntimeError::busy()));
    });
    assert!(telemetry.flush());
    let fields: Vec<_> = std::fs::read_dir(root.join("logs"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .flat_map(|path| {
            std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .collect::<Vec<_>>()
        })
        .filter(|row| row["fields"]["event"] == "reminder_delivery")
        .collect();
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0]["fields"]["phase"], "delivered");
    assert_eq!(fields[1]["fields"]["phase"], "failed");
    for row in fields {
        let fields = &row["fields"];
        assert_eq!(fields["runtime_id"], diagnostic.runtime_id);
        assert_eq!(
            fields["logical_conversation_id_sha256"],
            diagnostic.conversation_id_sha256
        );
        assert_eq!(fields["source_id"], diagnostic.source_id);
        assert_eq!(fields["reminder_sequence"], 7);
        assert_eq!(fields["turn_operation_id"], "fixture-turn");
        assert_eq!(fields["item_count"], 1);
        assert!(fields["reason"].is_string());
    }
    telemetry.shutdown().unwrap();
}
