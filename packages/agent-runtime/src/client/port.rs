use super::*;
use crate::transport::{OwnedFrame, WriteClass, WriteOutcome, WriteReceipt};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::atomic::{AtomicU64, Ordering},
};

mod admission;

static GENERATION: AtomicU64 = AtomicU64::new(1);
#[cfg(test)]
thread_local! { static INPUT_ENCODINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

mod encoding;

const OPERATIONS: usize = 64;
const RESERVED: usize = 8;
const PAYLOAD_BYTES: usize = 256 * 1024 * 1024;
const REPLY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PiTicket {
    pub generation: u64,
    pub session_generation: u64,
    pub sequence: u64,
}

impl PiTicket {
    /// Dialog replies echo a supplied id. All commands initiated by the port use this id.
    pub(crate) fn command_id(self) -> String {
        format!("velune-pi-{}-{}", self.generation, self.sequence)
    }
}

#[derive(Debug, Clone)]
pub enum PiOperation {
    Prompt(crate::TurnInput),
    Steer(crate::TurnInput),
    DialogReply(Value),
    ClearQueue,
    Abort,
    Compact,
    ThinkingLevel(String),
    SetModel {
        provider: Option<String>,
        model_id: String,
    },
    ProjectionSync,
    GetState,
    GetMessages,
    GetCommands,
    GetModels,
    Background(Value),
    Rewind(String),
    Fork(String),
    NewSession,
    SetName(String),
    SwitchSession(PathBuf),
    SyncSelection,
}
impl PiOperation {
    fn reserved(&self) -> bool {
        matches!(self, Self::DialogReply(_) | Self::ClearQueue | Self::Abort)
    }
    fn turn_result(&self) -> bool {
        matches!(self, Self::Prompt(_) | Self::Compact)
    }
    fn changes_scope(&self) -> bool {
        matches!(
            self,
            Self::Fork(_) | Self::NewSession | Self::SwitchSession(_) | Self::Rewind(_)
        )
    }
    fn deadline_is_local(&self) -> bool {
        match self {
            Self::GetCommands
            | Self::SetName(_)
            | Self::Background(_)
            | Self::ThinkingLevel(_)
            | Self::SetModel { .. } => true,
            Self::GetState
            | Self::GetMessages
            | Self::GetModels
            | Self::Prompt(_)
            | Self::Steer(_)
            | Self::DialogReply(_)
            | Self::ClearQueue
            | Self::Abort
            | Self::Compact
            | Self::ProjectionSync
            | Self::Rewind(_)
            | Self::Fork(_)
            | Self::NewSession
            | Self::SwitchSession(_)
            | Self::SyncSelection => false,
        }
    }

    fn command_type(&self) -> Result<&'static str> {
        Ok(match self {
            Self::Prompt(input) => {
                if input.effort.is_some() {
                    return Err(Error::Sdk(
                        "enqueue ThinkingLevel before the dependent Prompt".into(),
                    ));
                }
                "prompt"
            }
            Self::Steer(_) => "steer",
            Self::DialogReply(value) => {
                if value["type"] != "extension_ui_response"
                    || value["id"].as_str().is_none_or(str::is_empty)
                {
                    return Err(Error::InvalidCommand);
                }
                "extension_ui_response"
            }
            Self::ThinkingLevel(level) => {
                if !PI_THINKING_LEVELS.contains(&level.as_str()) {
                    return Err(Error::Sdk("Pi 不接受此推理强度".into()));
                }
                "set_thinking_level"
            }
            Self::ClearQueue => "clear_queue",
            Self::Abort => "abort",
            Self::Compact => "compact",
            Self::SetModel { .. } => "set_model",
            Self::GetState => "get_state",
            Self::GetMessages => "get_messages",
            Self::GetCommands => "get_commands",
            Self::GetModels => "get_available_models",
            Self::ProjectionSync | Self::Background(_) | Self::Rewind(_) | Self::SyncSelection => {
                "prompt"
            }
            Self::Fork(_) => "fork",
            Self::NewSession => "new_session",
            Self::SetName(_) => "set_session_name",
            Self::SwitchSession(_) => "switch_session",
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PiReceiptPhase {
    Written,
    NotSent,
    DependencyFailed(String),
    AwaitingUser(Value),
    Accepted(Value),
    Rejected(Value),
    Outcome(Value),
    Indeterminate(String),
}
#[derive(Debug, Clone)]
pub struct PiReceipt {
    pub ticket: PiTicket,
    pub wire_id: String,
    pub phase: PiReceiptPhase,
    pub physical_write: Option<crate::WriteFact>,
    pub deadline: Option<Instant>,
}
#[derive(Debug)]
pub enum PiPortItem {
    Event(Value),
    OperationEvent {
        ticket: PiTicket,
        event: Value,
        deadline: Option<Instant>,
    },
    Receipt(PiReceipt),
}

struct Operation {
    ticket: PiTicket,
    id: String,
    command: String,
    bytes: Option<Vec<u8>>,
    size: usize,
    write: Option<crate::transport::WriteReceipt>,
    written: bool,
    one_way: bool,
    reserved: bool,
    turn_result: bool,
    deadline_is_local: bool,
    write_deadline: Instant,
    response_deadline: Option<Instant>,
    failed: bool,
    dependency: Option<PiTicket>,
    expected_model: Option<(String, String)>,
    changes_scope: bool,
    outcome_seen: bool,
    physical_write: Option<crate::WriteFact>,
}

impl Operation {
    fn deadline(&self, generation: u64) -> Option<Instant> {
        if self.failed
            || self.outcome_seen
            || self.dependency.is_some()
            || self.ticket.session_generation != generation
        {
            return None;
        }
        self.response_deadline
            .into_iter()
            .chain((!self.written).then_some(self.write_deadline))
            .min()
    }

    fn is_send_setting(&self) -> bool {
        matches!(self.command.as_str(), "set_model" | "set_thinking_level")
    }

    fn install_deadline(&self) -> Option<Instant> {
        if self.deadline_is_local {
            None
        } else {
            self.response_deadline
        }
    }
}

pub(super) struct Port {
    generation: u64,
    session_generation: u64,
    next: u64,
    operations: BTreeMap<u64, Operation>,
    evidence: VecDeque<PiReceipt>,
    bytes: usize,
    failed: Option<String>,
    reported: bool,
    transition: Option<PiTicket>,
}
impl Port {
    pub(super) fn new() -> Result<Self> {
        let generation = GENERATION
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| Error::Transport("Pi generation exhausted".into()))?;
        Ok(Self {
            generation,
            session_generation: 1,
            next: 1,
            operations: BTreeMap::new(),
            evidence: VecDeque::new(),
            bytes: 0,
            failed: None,
            reported: false,
            transition: None,
        })
    }
    fn evidence(&mut self, sequence: u64, phase: PiReceiptPhase) {
        let operation = &self.operations[&sequence];
        self.evidence.push_back(PiReceipt {
            ticket: operation.ticket,
            wire_id: operation.id.clone(),
            deadline: operation.install_deadline(),
            phase,
            physical_write: operation.physical_write,
        });
    }
    fn settle_dependents(&mut self, predecessor: PiTicket, rejection: Option<&str>) {
        let dependents = self
            .operations
            .iter()
            .filter_map(|(sequence, operation)| {
                (operation.dependency == Some(predecessor)).then_some(*sequence)
            })
            .collect::<Vec<_>>();
        for sequence in dependents {
            let operation = self.operations.get_mut(&sequence).unwrap();
            if let Some(error) = rejection {
                let ticket = operation.ticket;
                self.evidence(sequence, PiReceiptPhase::DependencyFailed(error.into()));
                self.remove(sequence);
                self.settle_dependents(ticket, rejection);
            } else {
                operation.dependency = None;
                operation.write_deadline = Instant::now() + RESPONSE_TIMEOUT;
                if let Some(deadline) = &mut operation.response_deadline {
                    *deadline = operation.write_deadline;
                }
            }
        }
    }

    fn fail_operation(&mut self, sequence: u64, detail: String) {
        let Some(operation) = self.operations.get_mut(&sequence) else {
            return;
        };
        let not_sent = operation.bytes.is_some();
        let ticket = operation.ticket;
        operation.failed = true;
        self.evidence(
            sequence,
            if not_sent {
                PiReceiptPhase::NotSent
            } else {
                PiReceiptPhase::Indeterminate(detail.clone())
            },
        );
        self.settle_dependents(ticket, Some(&detail));
        if not_sent {
            self.remove(sequence);
        }
    }
    fn fail(&mut self, error: String) {
        if self.failed.is_some() {
            return;
        }
        self.failed = Some(error.clone());
        let affected = self
            .operations
            .iter()
            .filter_map(|(sequence, operation)| (!operation.failed).then_some(*sequence))
            .collect::<Vec<_>>();
        for sequence in affected {
            self.fail_operation(sequence, error.clone());
        }
    }
    fn remove(&mut self, sequence: u64) {
        if let Some(op) = self.operations.remove(&sequence) {
            self.bytes -= op.size;
        }
    }
    fn dispatchable(&self, sequence: u64, writer_busy: bool) -> bool {
        self.operations.get(&sequence).is_some_and(|op| {
            op.bytes.is_some()
                && op.dependency.is_none()
                && !op.failed
                && self.failed.is_none()
                && (op.reserved
                    || (!writer_busy
                        && self
                            .transition
                            .is_none_or(|transition| sequence <= transition.sequence)))
                && !(matches!(op.command.as_str(), "clear_queue" | "abort")
                    && self.operations.range(..sequence).any(|(_, preceding)| {
                        preceding.command == "compact" && preceding.bytes.is_some()
                    }))
        })
    }

    fn settle(&mut self) {
        let sequences = self.operations.keys().copied().collect::<Vec<_>>();
        for seq in sequences {
            let Some(outcome) = self
                .operations
                .get(&seq)
                .and_then(|op| op.write.as_ref())
                .and_then(WriteReceipt::try_outcome)
            else {
                continue;
            };
            let terminal = !matches!(outcome, WriteOutcome::ObservationTimeout { .. });
            let current =
                self.operations[&seq].ticket.session_generation == self.session_generation;
            let deadline_is_local = self.operations[&seq].deadline_is_local;
            match outcome {
                WriteOutcome::Written(completion) => {
                    let op = self.operations.get_mut(&seq).unwrap();
                    op.written = true;
                    op.physical_write = Some(crate::WriteFact::Written(completion));
                    self.evidence(seq, PiReceiptPhase::Written);
                    if !completion.met_deadline() && current && !deadline_is_local {
                        self.fail("Pi physically Written after deadline; cleanup required".into());
                    }
                }
                WriteOutcome::NotWritten(error) => {
                    let op = self.operations.get_mut(&seq).unwrap();
                    op.physical_write = Some(crate::WriteFact::NotWritten);
                    op.failed = true;
                    let ticket = op.ticket;
                    let detail = format!("Pi known not written: {error}");
                    self.evidence(seq, PiReceiptPhase::NotSent);
                    self.settle_dependents(ticket, Some(&detail));
                    if current && !deadline_is_local {
                        self.fail(detail);
                    }
                }
                WriteOutcome::Indeterminate(error) => {
                    self.operations.get_mut(&seq).unwrap().physical_write =
                        Some(crate::WriteFact::Indeterminate);
                    if current {
                        self.fail(format!("Pi physical write indeterminate: {error}"));
                    }
                }
                WriteOutcome::ObservationTimeout { .. } => {
                    if current && !deadline_is_local {
                        self.fail("Pi write not yet observed; receipt retained".into());
                    }
                }
            }
            if terminal {
                let op = self.operations.get_mut(&seq).unwrap();
                op.write = None;
                if op.one_way
                    || op.outcome_seen
                    || !op.written
                    || (deadline_is_local && op.failed && !op.is_send_setting())
                {
                    self.remove(seq);
                }
            }
        }
        self.latch(Instant::now());
    }

    fn latch(&mut self, now: Instant) {
        let expired = self
            .operations
            .iter()
            .filter_map(|(seq, op)| {
                op.deadline(self.session_generation)
                    .filter(|deadline| now >= *deadline)
                    .map(|_| *seq)
            })
            .collect::<Vec<_>>();
        for seq in expired {
            let Some(operation) = self
                .operations
                .get(&seq)
                .filter(|operation| !operation.failed)
            else {
                continue;
            };
            let detail = format!(
                "Pi {} deadline expired; delivery/outcome indeterminate",
                operation.command
            );
            let deadline_is_local = operation.deadline_is_local;
            let discard =
                operation.write.is_none() && !(operation.is_send_setting() && operation.written);
            self.fail_operation(seq, detail.clone());
            if deadline_is_local {
                if discard {
                    self.remove(seq);
                }
            } else {
                self.fail(detail);
            }
        }
    }
    fn observe_record(&mut self, value: Value, output: &mut Vec<PiPortItem>) {
        self.settle();
        self.flush_evidence(output);
        if let Some(error) = &self.failed
            && !self.reported
        {
            output.push(PiPortItem::Event(
                json!({"type":"velune_error","error":error}),
            ));
            self.reported = true;
        }
        let matched = if value["type"] == "response" && value["success"].is_boolean() {
            self.operations.iter().find_map(|(seq, op)| {
                (!op.one_way
                    && !op.outcome_seen
                    && (!op.deadline_is_local || !op.failed || op.is_send_setting())
                    && value["id"].as_str() == Some(&op.id)
                    && value["command"].as_str() == Some(&op.command))
                .then_some(*seq)
            })
        } else {
            None
        };
        if let Some(seq) = matched {
            let op = &self.operations[&seq];
            if matches!(op.command.as_str(), "prompt" | "compact") {
                output.push(PiPortItem::OperationEvent {
                    ticket: op.ticket,
                    event: value.clone(),
                    deadline: op.install_deadline(),
                });
            }
            if op.turn_result
                && value["success"] == true
                && value["data"]["disposition"] == "awaiting_user"
            {
                self.evidence(seq, PiReceiptPhase::AwaitingUser(value));
                self.flush_evidence(output);
                return;
            }
            let rejection = if value["success"] == false {
                Some(
                    value["error"]
                        .as_str()
                        .unwrap_or("Pi command rejected")
                        .to_owned(),
                )
            } else if let Some((provider, model)) = &op.expected_model
                && (value["data"]["provider"].as_str() != Some(provider.as_str())
                    || value["data"]["id"].as_str() != Some(model.as_str()))
            {
                Some(format!("Pi set_model 未确认 {provider}/{model}"))
            } else {
                None
            };
            let phase = if value["success"] == false {
                PiReceiptPhase::Rejected(value)
            } else if let Some(detail) = &rejection {
                PiReceiptPhase::Indeterminate(detail.clone())
            } else if op.turn_result {
                PiReceiptPhase::Outcome(value)
            } else {
                PiReceiptPhase::Accepted(value)
            };
            if op.changes_scope
                && (rejection.is_some()
                    || matches!(&phase, PiReceiptPhase::Accepted(response) if response["data"]["cancelled"] == true))
                && self.transition == Some(op.ticket)
            {
                self.transition = self
                    .operations
                    .values()
                    .find(|operation| operation.changes_scope && operation.ticket.sequence > seq)
                    .map(|operation| operation.ticket);
            }

            let ticket = op.ticket;
            self.evidence(seq, phase);
            self.settle_dependents(ticket, rejection.as_deref());
            if self.operations[&seq].write.is_some() {
                self.operations.get_mut(&seq).unwrap().outcome_seen = true;
            } else {
                self.remove(seq);
            }
            self.flush_evidence(output);
        } else {
            output.push(PiPortItem::Event(value));
        }
    }

    fn flush_evidence(&mut self, output: &mut Vec<PiPortItem>) {
        output.extend(self.evidence.drain(..).map(PiPortItem::Receipt));
    }
}
impl Client {
    pub fn enable_port(&mut self) -> Result<u64> {
        if self.port.is_none() {
            let mut port = Port::new()?;
            if let Some(error) = &self.terminal_error {
                port.fail(error.clone());
            }
            self.port = Some(port);
        }
        Ok(self.port.as_ref().unwrap().generation)
    }
    pub fn enqueue_pi(
        &mut self,
        operation: PiOperation,
        run_deadline: Option<Instant>,
    ) -> Result<PiTicket> {
        self.enqueue_pi_with_dependency(operation, run_deadline, None)
    }

    pub(crate) fn pi_install_failure(&mut self, deadline: Option<Instant>) -> Option<String> {
        let port = self.port.as_mut()?;
        let now = Instant::now();
        port.settle();
        if deadline.is_some_and(|deadline| now >= deadline) {
            port.fail("Pi native outcome deadline expired before owner installation".into());
        }
        if port.failed.is_some() {
            port.reported = true;
        }
        port.failed.clone()
    }

    pub(crate) fn wait_pi_progress(&mut self, deadline: Instant) {
        let Some(port) = &mut self.port else { return };
        let deadline = port
            .operations
            .values()
            .filter_map(|operation| operation.deadline(port.session_generation))
            .fold(deadline, Instant::min);
        if let Some(write) = port
            .operations
            .values()
            .find_map(|operation| operation.write.as_ref())
        {
            write.wait_for_progress(deadline);
            return;
        }
        // A poll may settle the last physical write while handling an unrelated
        // response, after skipping a queued operation. The queue can now make
        // progress without any further reader event.
        if !port.evidence.is_empty()
            || port
                .operations
                .keys()
                .any(|sequence| port.dispatchable(*sequence, false))
        {
            return;
        }
        match self
            .incoming
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(Incoming::Record(record)) => {
                if let Err(error) = self.pending.push(record) {
                    port.fail(error.to_string());
                }
            }
            Ok(Incoming::Error(error)) => port.fail(error),
            Ok(Incoming::Closed) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                port.fail("Pi RPC reader closed".into());
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }

    pub(crate) fn next_poll_deadline(&self) -> Option<Instant> {
        let port = self.port.as_ref()?;
        port.operations
            .values()
            .filter_map(|op| op.deadline(port.session_generation))
            .min()
    }

    pub fn poll_pi(&mut self) -> Vec<PiPortItem> {
        let Some(port) = self.port.as_mut() else {
            return Vec::new();
        };
        let mut output = Vec::new();
        port.settle();
        let sequences = port.operations.keys().copied().collect::<Vec<_>>();
        'dispatch: for reserved in [true, false] {
            for seq in &sequences {
                port.settle();
                let writer_busy = port
                    .operations
                    .values()
                    .any(|op| op.write.is_some() && !op.written);
                if !port.dispatchable(*seq, writer_busy)
                    || port.operations[seq].reserved != reserved
                {
                    continue;
                }
                let op = port.operations.get_mut(seq).unwrap();
                let Some(stdin) = &self.stdin else {
                    port.fail_operation(*seq, "Pi stdin unavailable".into());
                    port.fail("Pi stdin unavailable".into());
                    continue;
                };
                let bytes = op.bytes.take().unwrap();
                let class = if op.reserved {
                    WriteClass::ProtocolReplyCancel
                } else {
                    WriteClass::Ordinary
                };
                let limit = if op.reserved {
                    1024 * 1024
                } else {
                    crate::transport::writer_policy_limit()
                };
                match stdin.try_enqueue(OwnedFrame::new(bytes, limit), class, op.write_deadline) {
                    Ok(receipt) => {
                        op.write = Some(receipt);
                    }
                    Err(rejected) if rejected.error.kind() == std::io::ErrorKind::WouldBlock => {
                        op.bytes = Some(rejected.frame.bytes);
                        break 'dispatch;
                    }
                    Err(rejected) => {
                        let detail = format!("Pi write not admitted: {}", rejected.error);
                        drop(rejected);
                        let deadline_is_local = op.deadline_is_local;
                        let ticket = op.ticket;
                        port.evidence(*seq, PiReceiptPhase::NotSent);
                        port.settle_dependents(ticket, Some(&detail));
                        port.remove(*seq);
                        if !deadline_is_local {
                            port.fail(detail);
                        }
                        continue;
                    }
                }
            }
        }
        port.flush_evidence(&mut output);
        if let Some(error) = &port.failed
            && !port.reported
        {
            output.push(PiPortItem::Event(
                json!({"type":"velune_error","error":error}),
            ));
            port.reported = true;
        }
        let mut records = self.pending.drain_batch(64);
        for _ in records.len()..64 {
            match self.incoming.try_recv() {
                Ok(Incoming::Record(value)) => records.push(value),
                Ok(Incoming::Error(error)) => {
                    port.fail(error);
                    break;
                }
                Ok(Incoming::Closed) | Err(mpsc::TryRecvError::Disconnected) => {
                    port.fail("Pi RPC reader closed".into());
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        port.flush_evidence(&mut output);
        if let Some(error) = &port.failed
            && !port.reported
        {
            output.push(PiPortItem::Event(
                json!({"type":"velune_error","error":error}),
            ));
            port.reported = true;
        }
        if records.len() == 64 {
            self.readiness.notify();
        }
        for value in records {
            port.observe_record(value, &mut output);
        }
        if !port.operations.values().any(|op| op.write.is_some())
            && port
                .operations
                .keys()
                .any(|sequence| port.dispatchable(*sequence, false))
        {
            self.readiness.notify();
        }
        output
    }
}

#[cfg(all(test, unix))]
mod tests;
