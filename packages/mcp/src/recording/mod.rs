//! The journal owns detailed content. Only finite dimensions enter telemetry.
mod summary;
use crate::{
    Code, Error, Result,
    server::{
        Validation,
        feedback::{Feedback, Receipt, Storage},
    },
};
use serde_json::{Value, json};
use std::{io, sync::Arc, time::Instant};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use velune_telemetry::{
    ClientTelemetry, JournalError, McpErrorCode, McpErrorStage, McpFeedback, McpFeedbackCategory,
    McpFeedbackSeverity, McpIntentStatus, McpRecordingFailureReason as Reason, McpToolName,
    Operation, Outcome,
};
pub use velune_telemetry::{LocalJournal, McpEntrypoint};

#[derive(Clone)]
pub struct Recorder {
    entry: McpEntrypoint,
    journal: Option<LocalJournal>,
    telemetry: Arc<std::sync::RwLock<Option<Arc<ClientTelemetry>>>>,
}

impl Recorder {
    /// The host shares one journal between IPC and collaboration. Either sink can
    /// be unavailable independently, including during telemetry activation.
    pub fn new(
        entry: McpEntrypoint,
        journal: Option<LocalJournal>,
        telemetry: Option<Arc<ClientTelemetry>>,
    ) -> Self {
        Self {
            entry,
            journal,
            telemetry: Arc::new(std::sync::RwLock::new(telemetry)),
        }
    }
    pub fn for_entry(&self, entry: McpEntrypoint) -> Self {
        Self {
            entry,
            ..self.clone()
        }
    }
    pub fn set_telemetry(&self, owner: Arc<ClientTelemetry>) {
        *self.telemetry.write().unwrap_or_else(|e| e.into_inner()) = Some(owner);
    }
    pub fn shutdown(&self) -> io::Result<()> {
        self.journal
            .as_ref()
            .map(LocalJournal::shutdown)
            .transpose()
            .map(|_| ())
    }
    pub(crate) fn begin(
        &self,
        name: &str,
        status: &str,
        intent: Option<&str>,
        args: &Value,
    ) -> Call<'_> {
        let start = Instant::now();
        let tool = McpToolName::parse(name).unwrap_or(McpToolName::Unknown);
        let operation = self
            .telemetry
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .as_ref()
            .map(|owner| owner.mcp_call(self.entry, tool, McpIntentStatus::parse(status).unwrap()));
        let id = operation
            .as_ref()
            .map(|o| o.operation_id.clone())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let mut bytes = [0; 16];
                getrandom::fill(&mut bytes)
                    .ok()
                    .map(|_| format!("{:032x}", u128::from_be_bytes(bytes)))
            });
        let mut truncated = false;
        let intent = intent.map(|s| summary::text(s, 512, &mut truncated));
        let record = json!({
            "schema_version":1,"call_id":id,"started_at":OffsetDateTime::now_utc().format(&Rfc3339).ok(),
            "entrypoint":self.entry.as_str(),"tool":tool.as_str(),"intent_status":status,"intent":intent,
            "arguments":summary::arguments(args),"result":null,"error":null,"feedback":null,"truncated":truncated
        });
        Call {
            recorder: self,
            start,
            record,
            operation,
            submitted: false,
        }
    }
}

fn recording_reason(kind: io::ErrorKind) -> Reason {
    match kind {
        io::ErrorKind::WouldBlock => Reason::QueueFull,
        io::ErrorKind::TimedOut => Reason::Timeout,
        io::ErrorKind::PermissionDenied => Reason::Permission,
        io::ErrorKind::BrokenPipe => Reason::Closed,
        _ => Reason::Io,
    }
}

pub(crate) struct Call<'a> {
    recorder: &'a Recorder,
    start: Instant,
    record: Value,
    operation: Option<Operation>,
    submitted: bool,
}

fn code(value: Code) -> McpErrorCode {
    McpErrorCode::parse(json!(value).as_str().unwrap()).unwrap_or(McpErrorCode::Internal)
}

impl Call<'_> {
    fn prepare(&mut self, outcome: &str) {
        self.record["duration_ms"] = json!(self.start.elapsed().as_millis());
        self.record["outcome"] = json!(outcome);
        // Fixed summary keys and capped strings fit within the journal's 32 KiB limit.
        self.submitted = true;
    }
    fn append(&mut self, outcome: &str) {
        self.prepare(outcome);
        let metric = self
            .operation
            .as_ref()
            .and_then(Operation::mcp_recording_failures);
        let result = match (&self.recorder.journal, metric.clone()) {
            (Some(j), Some(counter)) => j.try_append_observed(&self.record, move |kind| {
                counter.report(recording_reason(kind))
            }),
            (Some(j), None) => j.try_append(&self.record),
            (None, _) => Err(io::ErrorKind::BrokenPipe.into()),
        };
        if let (Err(e), Some(counter)) = (result, metric) {
            counter.report(recording_reason(e.kind()));
        }
    }

    pub(crate) fn unknown(&mut self) {
        self.record["error"] = json!({"stage":"dispatch","code":"invalid_params","rpc_code":-32602,"message":"未知 Velune 工具"});
        self.append("error");
        if let Some(op) = &mut self.operation {
            op.complete_mcp(
                Outcome::Failure,
                Some((McpErrorStage::Dispatch, McpErrorCode::InvalidParams)),
                None,
            );
        }
    }

    pub(crate) fn finish(&mut self, result: &Result, validation: Option<&Validation>) {
        let (outcome, error) = match result {
            Ok(v) => {
                self.record["result"] = summary::result(v);
                self.append("success");
                (Outcome::Success, None)
            }
            Err(e) => {
                let stage = match validation {
                    Some(v) if v.path == "intent" => McpErrorStage::IntentValidation,
                    Some(_) => McpErrorStage::SchemaValidation,
                    None => McpErrorStage::Execution,
                };
                // Backends may echo arbitrary inputs, including credentials without a prefix.
                let message = if validation.is_some() {
                    e.message.as_str()
                } else {
                    code(e.code).as_str()
                };
                self.record["error"] = json!({"stage":stage.as_str(),"code":e.code,"message":message,"validation":validation});
                self.append("error");
                (Outcome::Failure, Some((stage, code(e.code))))
            }
        };
        if let Some(op) = &mut self.operation {
            op.complete_mcp(outcome, error, None);
        }
    }

    pub(crate) async fn feedback(&mut self, mut f: Feedback) -> Result<Receipt> {
        let mut truncated = self.record["truncated"] == true;
        f.message = summary::text(&f.message, 2000, &mut truncated);
        f.expected = f.expected.map(|s| summary::text(&s, 1000, &mut truncated));
        f.error_code = f.error_code.as_deref().map(|s| {
            McpErrorCode::parse(s)
                .map_or("unknown", McpErrorCode::as_str)
                .to_owned()
        });
        let tool = f
            .tool
            .as_deref()
            .map(|s| McpToolName::parse(s).unwrap_or(McpToolName::Unknown))
            .unwrap_or(McpToolName::Unspecified);
        f.tool = f.tool.map(|_| tool.as_str().to_owned());
        self.record["feedback"] = json!(f);
        self.record["truncated"] = json!(truncated);
        let feedback = &self.record["feedback"];
        let category = McpFeedbackCategory::parse(feedback["category"].as_str().unwrap()).unwrap();
        let severity = McpFeedbackSeverity::parse(feedback["severity"].as_str().unwrap()).unwrap();
        let id = self.record["call_id"].as_str().map(|id| format!("fb_{id}"));
        self.record["result"] = json!({"feedback_id":id});
        // Once submitted, even a cancelled waiter must not enqueue a second row.
        self.prepare("received");
        let saved = match (&self.recorder.journal, id) {
            (Some(writer), Some(feedback_id)) => {
                writer.persist_durable(&self.record).await.map(|_| Receipt {
                    feedback_id,
                    recorded: true,
                    storage: Storage::Local,
                })
            }
            _ => Err(JournalError::NotWritten(io::ErrorKind::BrokenPipe.into())),
        };
        let result = saved.map_err(|e| {
            if let Some(counter) = self
                .operation
                .as_ref()
                .and_then(Operation::mcp_recording_failures)
            {
                counter.report(recording_reason(e.kind()));
            }
            feedback_error(e)
        });
        if let Some(op) = &mut self.operation {
            let outcome = match &result {
                Ok(_) => Outcome::Success,
                Err(e) if e.code == Code::OutcomeUnknown => Outcome::Unknown,
                _ => Outcome::Failure,
            };
            op.complete_mcp(
                outcome,
                result
                    .as_ref()
                    .err()
                    .map(|e| (McpErrorStage::Persistence, code(e.code))),
                Some(McpFeedback {
                    category,
                    severity,
                    tool,
                    recorded: result.is_ok(),
                }),
            );
        }
        result
    }
}
impl Drop for Call<'_> {
    fn drop(&mut self) {
        if !self.submitted {
            self.append("cancelled");
        }
        if let Some(op) = &mut self.operation {
            op.complete(Outcome::Cancelled);
        }
    }
}

fn feedback_error(e: JournalError) -> Error {
    match e {
        JournalError::Busy => Error::new(Code::Busy, "本地反馈队列已满。"),
        JournalError::Unconfirmed(_) => Error::new(
            Code::OutcomeUnknown,
            "暂未确认反馈是否已保存，请勿自动重复提交。",
        ),
        JournalError::NotWritten(_) => {
            Error::new(Code::Unavailable, "当前 MCP 服务无法保存本地反馈。")
        }
    }
}

#[test]
fn sync_failure_must_not_invite_feedback_replay() {
    let failure = || io::Error::other("disk fault");
    assert_eq!(
        feedback_error(JournalError::Unconfirmed(failure())).code,
        Code::OutcomeUnknown
    );
    assert_eq!(
        feedback_error(JournalError::NotWritten(failure())).code,
        Code::Unavailable
    );
}
