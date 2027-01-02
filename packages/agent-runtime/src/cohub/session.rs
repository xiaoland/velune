use super::{config::CohubConfig, history::HISTORY_TIMEOUT};
use crate::{
    LiveConversation, LiveResult, TurnInput,
    conversation::{
        Activity, ConversationActions, ConversationInitiator, ConversationSnapshot,
        ConversationSummary, ConversationTitle, ExecutionKind, ExecutionRecord, Executions,
        FollowUp, Message, MessageIdentityConfirmation, MessageRole, QueuedMessage, RunState,
        RuntimeInteraction, RuntimeInteractionReply, TurnSettings, conversation_title,
        first_user_text,
    },
    creation::{DataRetention, Retained},
    native::{Error, Result},
    transcript::{TranscriptEvent, TranscriptProjection},
    transport::{self, DeferredRecords, WriteClass, WriteOutcome, WriteReceipt},
    work::WorkStatus,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read},
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

mod prompts;
mod rpc;
mod stream;

const MAX_STDERR_BYTES: usize = 512 * 1024;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(20);
const STAGE_FILES_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug)]
enum Incoming {
    Record(Value),
    Error(String),
    Closed,
}

pub enum CohubPromptKind<'a> {
    Direct,
    Queue { model: Option<&'a str> },
    Steer,
}

#[derive(Clone, Copy, Debug, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CohubPromptSource {
    Human,
    #[default]
    PublicApi,
}

struct Request {
    id: String,
    write: WriteReceipt,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CohubPromptTicket(u64);

pub struct CohubPromptReceipt {
    pub turn_id: String,
    pub queued: bool,
}

struct PromptInput {
    ticket: CohubPromptTicket,
    direct: bool,
    command: Value,
    files: Vec<PathBuf>,
}

struct PendingPrompt {
    ticket: CohubPromptTicket,
    direct: bool,
    request: Request,
    after_staging: Option<(Value, usize)>,
}

impl PendingPrompt {
    fn timeout(&self) -> Duration {
        if self.after_staging.is_some() {
            STAGE_FILES_TIMEOUT
        } else {
            RESPONSE_TIMEOUT
        }
    }
}

struct StderrCapture {
    bytes: Vec<u8>,
    truncated: bool,
    done: bool,
}

type SharedStderr = Arc<(Mutex<StderrCapture>, Condvar)>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RpcSnapshot {
    messages: Vec<Message>,
    executions: Executions,
    #[serde(flatten)]
    update: StreamUpdate,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StreamUpdate {
    native_id: Option<String>,
    space_id: Option<String>,
    session_id: Option<String>,
    title: Option<String>,
    updated_at_unix_ms: Option<i64>,
    #[serde(default)]
    content_version: Option<velune_conversation::ContentVersion>,
    created_at_unix_ms: Option<i64>,
    #[serde(default)]
    fork_parent_id: Option<String>,
    #[serde(default)]
    initiator: Option<ConversationInitiator>,
    turn_id: Option<String>,
    turn_kind: Option<ExecutionKind>,
    user_message: Option<Message>,
    live_assistant_message: Option<Message>,
    turn_error_message: Option<Message>,
    transient_error_message: Option<Message>,
    turn_running: bool,
    active_turn_status: Option<String>,
    #[serde(default)]
    queued_messages: Vec<QueuedMessage>,
    #[serde(default)]
    pending_interactions: Vec<RuntimeInteraction>,
    #[serde(default)]
    message_identity_confirmations: Vec<MessageIdentityConfirmation>,
    #[serde(default)]
    retained_usage: std::collections::BTreeMap<String, crate::conversation::TurnUsage>,
    session_cost_micro_usd: Option<u64>,
    #[serde(default)]
    observed_costs: std::collections::BTreeMap<String, u64>,
    head_sequence: Option<u64>,
}

pub struct CohubResumeSeed {
    conversation: ConversationSummary,
    basis: super::history::CohubResumeBasis,
    queued: Vec<QueuedMessage>,
    session_cost: Option<u64>,
    current_model: Option<String>,
}

impl CohubResumeSeed {
    pub fn from_snapshot(
        history: &ConversationSnapshot,
        basis: Option<&super::history::CohubResumeBasis>,
    ) -> Self {
        let mut basis = basis.cloned().unwrap_or_default();
        let mut settled: std::collections::BTreeSet<_> =
            std::mem::take(&mut basis.settled_turn_ids)
                .into_iter()
                .collect();
        for record in &history.executions.records {
            let Some(id) = record.id.strip_prefix("cohub-turn:") else {
                continue;
            };
            // The server tracks settlement by input ID, including inputs
            // that were merged and therefore have no separate execution.
            settled.extend(
                record
                    .message_ids
                    .iter()
                    .filter_map(|member| member.strip_prefix("cohub-user:"))
                    .filter(|member| *member != id)
                    .map(str::to_owned),
            );
            if record.outcome.is_some() {
                settled.insert(id.to_owned());
            } else if record.membership != crate::conversation::ExecutionMembership::Partial
                && matches!(history.run_state, RunState::Running | RunState::Stopping)
            {
                basis.active_turn_id.get_or_insert_with(|| id.to_owned());
            }
        }
        basis.settled_turn_ids = settled.into_iter().collect();
        match history.run_state {
            RunState::Running => {
                basis
                    .active_turn_status
                    .get_or_insert_with(|| "running".into());
            }
            RunState::Stopping => {
                basis.active_turn_status = Some("abort_requested".into());
            }
            _ => {
                basis.active_turn_status = None;
                basis.active_turn_id = None;
            }
        }
        let current_model = history
            .messages
            .iter()
            .rev()
            .find(|message| message.role == MessageRole::User)
            .and_then(|message| {
                match message.turn_settings.as_ref()?.model_selection.as_ref()? {
                    crate::conversation::ModelSelection::Native { model_id, .. } => {
                        Some(model_id.clone())
                    }
                    _ => None,
                }
            });
        let session_cost = history
            .messages
            .iter()
            .rev()
            .find_map(|message| message.turn_usage.as_ref()?.session_cost_micro_usd)
            .or_else(|| {
                basis
                    .accounted_costs
                    .values()
                    .copied()
                    .reduce(u64::saturating_add)
            });
        Self {
            conversation: history.conversation.clone(),
            basis,
            queued: history.follow_up.queue.clone(),
            session_cost,
            current_model,
        }
    }

    fn bridge_value(&self) -> Value {
        let mut value = serde_json::to_value(&self.basis).expect("Cohub resume basis");
        value["title"] = json!(match &self.conversation.title {
            ConversationTitle::Native(title) => Some(title),
            _ => None,
        });
        value["queuedMessages"] = json!(self.queued);
        value["sessionCostMicroUsd"] = json!(self.session_cost);
        value["currentModelKey"] = json!(self.current_model);
        value
    }
}

pub struct CohubSession {
    child: crate::process_tree::ProcessTree,
    stdin: Option<crate::transport::PipeWriter>,
    pub(crate) readiness: crate::transport::Readiness,
    incoming: Receiver<Incoming>,
    pending: DeferredRecords,
    queued_prompts: VecDeque<PromptInput>,
    pending_prompts: VecDeque<PendingPrompt>,
    prompt_results: Vec<(CohubPromptTicket, Result<CohubPromptReceipt>)>,
    prompt_deadline: Option<Instant>,
    next_prompt_ticket: u64,
    next_id: u64,
    stderr: SharedStderr,
    terminal_error: Option<String>,
    projection: TranscriptProjection,
    base_messages: Vec<Message>,
    base_executions: Executions,
    dirty_message: usize,
    dirty_execution: usize,
    snapshot: Option<ConversationSnapshot>,
    conversation: Option<ConversationSummary>,
    draft_initiator: Option<ConversationInitiator>,
    runtime_id: String,
    turn_agent: Option<(String, String)>,
    prompt_scope: (Option<String>, Option<String>),
    model_selection: Option<String>,
    space_id: Option<String>,
    session_id: Option<String>,
    native_id: Option<String>,
    deferred_native_id: Option<String>,
    turn_running: bool,
    historical_active_turn: Option<String>,
    revision: u64,
    retained_usage: std::collections::BTreeMap<String, crate::conversation::TurnUsage>,
    session_cost_micro_usd: Option<u64>,
    observed_costs: std::collections::BTreeMap<String, u64>,
    head_sequence: Option<u64>,
}

mod open;
pub use open::CohubOpen;

impl CohubSession {
    pub fn native_id(&self) -> Option<&str> {
        self.native_id.as_deref()
    }

    pub fn reported_native_id(&self) -> Option<&str> {
        self.native_id().or(self.deferred_native_id.as_deref())
    }

    pub fn space_id(&self) -> Option<&str> {
        self.space_id.as_deref()
    }

    pub fn set_prompt_scope(&mut self, space: Option<&str>, registration: Option<&str>) {
        self.prompt_scope = (space.map(str::to_owned), registration.map(str::to_owned));
    }

    pub fn set_turn_agent(&mut self, agent: Option<(String, String)>) {
        self.turn_agent = agent;
    }

    pub fn connection_failed(&self) -> bool {
        self.terminal_error.is_some()
    }

    pub fn record_draft_initiator(&mut self, initiator: ConversationInitiator) -> bool {
        if self.native_id.is_some() {
            return false;
        }
        self.draft_initiator = Some(initiator);
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.conversation.initiator = Some(initiator);
        }
        true
    }

    pub fn created_initiator(&self) -> Option<(&str, ConversationInitiator)> {
        Some((self.native_id.as_deref()?, self.draft_initiator?))
    }

    pub fn clear_created_initiator(&mut self) {
        self.draft_initiator = None;
    }
}

impl crate::BackgroundWork for CohubSession {
    fn work_status(&self) -> WorkStatus {
        WorkStatus::Untracked
    }
}

impl LiveConversation for CohubSession {
    fn register_waker(&self, waker: &std::task::Waker) {
        self.readiness.register(waker);
    }

    fn confirmed_conversation_id(&self) -> Option<std::borrow::Cow<'_, str>> {
        let native = self.reported_native_id().filter(|id| !id.is_empty())?;
        Some(format!("{}:{native}", self.runtime_id).into())
    }

    fn snapshot(&self) -> Option<&ConversationSnapshot> {
        self.snapshot.as_ref()
    }

    fn owned_snapshot(
        &self,
    ) -> std::result::Result<Option<Retained<ConversationSnapshot>>, crate::LiveError> {
        Ok(self
            .snapshot
            .clone()
            .map(|snap| Retained::from_parts(snap, DataRetention::default())))
    }

    fn turn_running(&self) -> bool {
        self.turn_running
    }

    fn supports_reopen(&self) -> bool {
        self.native_id.is_some()
    }

    fn survives_host_exit(&self) -> bool {
        true
    }

    fn has_pending_requests(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot
                .pending_interactions
                .iter()
                .any(RuntimeInteraction::requires_live_reply)
        })
    }

    fn set_conversation(&mut self, conversation: Retained<ConversationSummary>) {
        let (summary, _) = conversation.into_parts();
        self.conversation = Some(summary.clone());
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.conversation = summary;
        }
    }

    fn rename(&mut self, title: &str) -> LiveResult {
        self.request_with_timeout(
            json!({ "type": "rename", "title": title }),
            RESPONSE_TIMEOUT,
        )?;
        self.drain_events()?;
        Ok(())
    }

    fn next_poll_deadline(&self) -> Option<Instant> {
        let prompt = self.pending_prompts.front()?;
        let deadline = self.prompt_deadline.expect("head Cohub prompt deadline");
        Some(if prompt.request.write.try_outcome().is_none() {
            deadline.min(prompt.request.write.deadline())
        } else {
            deadline
        })
    }

    fn poll(&mut self) -> LiveResult {
        let result = self
            .drain_frames(false)
            .and_then(|()| self.check_prompt_progress());
        if let Err(error) = result {
            let unresolved = !self.pending_prompts.is_empty() || !self.queued_prompts.is_empty();
            if !unresolved && let Some((_, result @ Ok(_))) = self.prompt_results.last_mut() {
                *result = Err(Error::with_code(
                    error.to_string(),
                    "submission_accepted_refresh_failed",
                ));
            }
            if unresolved {
                let cause = self.terminate(Some(error.to_string()));
                self.fail_pending_prompts(&cause);
                // Retain any authoritative snapshots received before the failure.
                let _ = self.apply_pending_events();
            }
            if self.prompt_results.is_empty() {
                return Err(error.into());
            }
        } else {
            self.dispatch_prompts();
        }
        Ok(())
    }

    fn send(&mut self, _: &TurnInput) -> LiveResult {
        Err("Cohub 输入必须通过提交票据发送".into())
    }

    fn cancel(&mut self) -> LiveResult {
        // Send any earlier staged prompts before the stop frame.
        self.dispatch_before_cancel()?;
        self.request_with_timeout(json!({ "type": "cancel" }), RESPONSE_TIMEOUT)?;
        self.drain_events()?;
        Ok(())
    }

    fn shutdown(&mut self) -> LiveResult {
        self.detach()
    }

    fn detach(&mut self) -> LiveResult {
        let _ = self.request_with_timeout(json!({ "type": "shutdown" }), Duration::from_secs(3));
        self.stdin.take();
        self.child.stop();
        Ok(())
    }

    fn can_steer(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.run_state == RunState::Running)
    }

    fn reply(&mut self, interaction_id: &str, reply: RuntimeInteractionReply) -> LiveResult {
        self.request_with_timeout(
            json!({
                "type": "reply_interaction",
                "interactionId": interaction_id,
                "reply": reply,
            }),
            RESPONSE_TIMEOUT,
        )?;
        Ok(())
    }
}

impl Drop for CohubSession {
    fn drop(&mut self) {
        self.stdin.take();
        self.child.stop();
    }
}

#[cfg(all(test, unix))]
mod delivery_tests;
