#[cfg(test)]
use crate::conversation::RunState;
use crate::conversation::{AutoCompactionSetting, ModelAutoCompaction, ModelSelection};
use crate::conversation::{ConversationSnapshot, ConversationSummary, EditPlacement, TurnOutcome};
use crate::send_plan::{LiveChanges, RelaunchCause, SendHold, SendPlan, SendSettings};
use crate::{
    Client, Config, Error, LiveConversation, PiOperation, PiPortItem, PiProjection, PiReceiptPhase,
    PiTicket, Result, TurnInput,
};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use std::{collections::BTreeMap, path::Path};

mod control;
mod submission;

mod background;
mod confirmation;
mod history;
mod receipts;

const EDIT_OPERATION_TIMEOUT: Duration = Duration::from_secs(5);

pub struct PiSession {
    config: Config,
    running: Option<Running>,
    background: background::BackgroundWork,
    conversation_data: Option<crate::creation::DataRetention>,
}

enum PendingAction {
    Control,
    ClearQueue,
    Abort(Option<String>),
    Steer,
    DialogReply,
    Prompt,
    SendSetting,
    DiscoverBackground,
    Background(u64),
    HistoryMetadata(HistoryRequest),

    Branch,
    Rewind(String),
    Rename(String),
}

#[derive(Clone)]
struct HistoryRequest {
    runtime_id: String,
    model_record_key: Option<String>,
    snapshot: HistorySnapshot,
    preserve_title: bool,
    deadline: Option<std::time::Instant>,
}

#[derive(Clone)]
enum HistorySnapshot {
    Awaiting,
    Installed,
    Deferred,
    Invalid(String),
}

struct Running {
    client: Client,
    confirmed_model: Option<(String, String)>,
    pending: BTreeMap<PiTicket, PendingAction>,
    edit_wait: Option<EditWait>,
    control_wait: Option<ControlWait>,
    edit_fallback: Option<PiTicket>,
    rewind: Option<Value>,
    history_pending: bool,
    history_completed: bool,
    background_frame_revision: u64,
    projection: PiProjection,
    dialogs: crate::pi_dialogs::Dialogs,
    interaction_sequence: u64,
}

/// Positive delivery evidence survives a subsequent transport error or session change.
enum Confirmation {
    Pending,
    Prompt { wire_id: String },
    Accepted,
}

struct EditWait {
    ticket: PiTicket,
    installed_generation: u64,
    confirmation: Confirmation,
    result: Option<Result<()>>,
}

enum ControlKind {
    Reply,
    Cancel { queue_cleared: bool },
}

struct ControlWait {
    wait: EditWait,
    native: PiTicket,
    kind: ControlKind,
    observed_activity: Option<String>,
}

impl Running {
    fn native_scope_changed(&mut self) -> Result<()> {
        self.client.advance_pi_session_generation()?;
        self.projection.discard_unconfirmed_compactions();
        self.pending.clear();
        self.confirmed_model = None;
        self.edit_fallback = None;
        self.history_pending = false;
        self.history_completed = false;
        self.dialogs.clear();
        self.publish_dialogs();
        Ok(())
    }

    fn background_request_pending(&self) -> bool {
        self.pending.values().any(|action| {
            matches!(
                action,
                PendingAction::Background(_) | PendingAction::DiscoverBackground
            )
        })
    }

    fn publish_dialogs(&mut self) {
        if let Some(snapshot) = &mut self.projection.snapshot {
            let interactions = self.dialogs.interactions();
            if snapshot.pending_interactions != interactions {
                if interactions.iter().any(|interaction| {
                    interaction.requires_live_reply()
                        && !snapshot
                            .pending_interactions
                            .iter()
                            .any(|old| old.id == interaction.id)
                }) {
                    self.interaction_sequence += 1;
                }
                snapshot.pending_interactions = interactions;
                snapshot.revision += 1;
            }
        }
    }

    fn awaiting_prompt(&self) -> bool {
        self.pending
            .values()
            .any(|action| matches!(action, PendingAction::Prompt))
    }

    fn busy(&self) -> bool {
        !self.client.pi_cleanup_required()
            && self.projection.can_sync_history()
            && (self.awaiting_prompt() || self.projection.turn_running())
    }

    fn apply_event(&mut self, event: &Value) {
        if event["type"] == "extension_ui_request"
            && event["method"] == "setStatus"
            && event["statusKey"] == "velune.rewind"
        {
            self.rewind = Some(event.clone());
        }
        self.dialogs.observe(event);
        self.dialogs.expire();
        self.projection.apply_event(event);
        if self.client.pi_cleanup_required() || !self.projection.can_sync_history() {
            self.dialogs.clear();
        } else if event["type"] == "agent_settled"
            && event["aborted"] != true
            && self.projection.turn_ended()
            && self.awaiting_prompt()
        {
            self.projection.show_running();
        }
        self.publish_dialogs();
    }
}

impl PiSession {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            running: None,
            background: Default::default(),
            conversation_data: None,
        }
    }

    pub fn session_file(&self) -> Option<&Path> {
        self.running
            .as_ref()
            .and_then(|running| running.projection.session_file())
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn config_mut(&mut self) -> &mut Config {
        &mut self.config
    }

    pub fn start(&mut self, mut client: Client, mut projection: PiProjection) {
        if let Err(error) = client.enable_port() {
            projection.apply_event(&json!({"type":"velune_error","error":error.to_string()}));
        }
        self.reset_background_session();
        self.running = Some(Running {
            client,
            confirmed_model: None,
            pending: BTreeMap::new(),
            edit_wait: None,
            control_wait: None,
            edit_fallback: None,
            rewind: None,
            history_pending: false,
            history_completed: false,
            background_frame_revision: 0,
            projection,
            dialogs: Default::default(),
            interaction_sequence: 0,
        });
        self.refresh_background_tasks();
    }

    pub fn stop(&mut self) -> Result<()> {
        let result = self.shutdown();
        self.config.working_dir = None;
        self.config.session = None;
        result
    }

    pub fn shutdown(&mut self) -> Result<()> {
        match self.running.take() {
            Some(mut running) => running.client.cleanup_blocking(),
            None => Ok(()),
        }
    }

    pub fn requires_failure_cleanup(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.client.pi_cleanup_required())
    }

    pub fn turn_running(&self) -> bool {
        self.running.as_ref().is_some_and(|running| running.busy())
    }

    pub fn interaction_sequence(&self) -> u64 {
        self.running
            .as_ref()
            .map_or(0, |running| running.interaction_sequence)
    }

    pub fn snapshot(&self) -> Option<&ConversationSnapshot> {
        self.projection()
            .and_then(|projection| projection.snapshot.as_ref())
    }

    pub fn startup_model(&self) -> Option<(&velune_conversation::ModelSelection, bool, i64)> {
        self.running.as_ref()?.client.startup_model()
    }

    pub fn projection(&self) -> Option<&PiProjection> {
        self.running.as_ref().map(|running| &running.projection)
    }

    pub fn turn_failed(&self) -> bool {
        self.projection().is_some_and(PiProjection::turn_failed)
    }

    pub fn restore_context(&mut self, source: &ConversationSnapshot) {
        if let Some(running) = &mut self.running
            && let Some(snapshot) = &mut running.projection.snapshot
        {
            snapshot
                .executions
                .restore(&source.executions, &snapshot.messages);
            snapshot.conversation = source.conversation.clone();
            snapshot.retained_reply_ids = source.retained_reply_ids.clone();
            for id in &source.work_notification_ids {
                if snapshot.messages.iter().any(|message| &message.id == id)
                    && !snapshot.work_notification_ids.contains(id)
                {
                    snapshot.work_notification_ids.push(id.clone());
                }
            }
        }
    }

    pub fn set_conversation(
        &mut self,
        conversation: crate::creation::Retained<ConversationSummary>,
    ) {
        let (conversation, data) = conversation.into_parts();
        if let Some(running) = &mut self.running {
            running.projection.set_conversation(conversation);
            self.conversation_data = Some(data);
        }
    }

    pub fn owned_snapshot(&self) -> Result<crate::creation::Retained<ConversationSnapshot>> {
        let data = self
            .conversation_data
            .as_ref()
            .map(crate::creation::DataRetention::try_clone)
            .transpose()
            .map_err(Error::Io)?
            .unwrap_or_default();
        let snapshot = self
            .snapshot()
            .ok_or_else(|| Error::Sdk("Pi 会话尚未打开".into()))?;
        Ok(crate::creation::Retained::from_parts(
            snapshot.clone(),
            data,
        ))
    }

    pub fn invalidate_history(&mut self) {
        if let Some(running) = &mut self.running {
            running.projection.invalidate_history();
        }
    }

    pub(crate) fn register_waker(&self, waker: &std::task::Waker) {
        if let Some(running) = &self.running {
            running.client.readiness.register(waker);
        }
    }

    pub(crate) fn background_output_revision(&self) -> u64 {
        self.background.task_reads.revision
    }

    pub(crate) fn next_poll_deadline(&self) -> Option<Instant> {
        if let Some(running) = &self.running {
            running
                .client
                .next_poll_deadline()
                .into_iter()
                .chain(running.dialogs.next_deadline())
                .chain(self.background.task_reads.deadline())
                .min()
        } else {
            None
        }
    }

    fn running(&mut self) -> Result<&mut Running> {
        self.running.as_mut().ok_or(Error::NotStarted)
    }

    pub fn poll(&mut self) {
        let Some(running) = &mut self.running else {
            return;
        };
        running.dialogs.expire();
        self.background.task_reads.expire();
        running.publish_dialogs();
        let items = running.client.poll_pi();
        let settled = self.apply_port_items(items);
        self.poll_background(settled);
    }

    fn apply_port_items(&mut self, items: Vec<PiPortItem>) -> bool {
        let mut settled = false;
        for item in items {
            match item {
                PiPortItem::Event(event) => settled |= self.apply_events(vec![event]),
                PiPortItem::OperationEvent {
                    ticket,
                    event,
                    deadline,
                } => {
                    let Some(running) = &mut self.running else {
                        continue;
                    };
                    if !running.client.pi_owns_ticket(ticket) {
                        running.pending.remove(&ticket);
                        continue;
                    }
                    if let Some(error) = running.client.pi_install_failure(deadline) {
                        running.apply_event(&json!({"type":"velune_error","error":error}));
                    }
                    settled |= self.apply_events(vec![event]);
                }
                PiPortItem::Receipt(receipt) => self.consume_receipt(receipt),
            }
        }
        settled
    }

    fn apply_events(&mut self, events: Vec<Value>) -> bool {
        let mut settled = false;
        for event in events {
            if event["type"] == "extension_ui_request"
                && event["method"] == "setStatus"
                && event["statusKey"] == "velune.session-metadata"
            {
                let frame = event["statusText"]
                    .as_str()
                    .and_then(|text| serde_json::from_str::<Value>(text).ok());
                if !frame
                    .as_ref()
                    .is_some_and(|frame| frame["snapshotHeaderOnly"] == true)
                {
                    let pending = self.running.as_ref().and_then(|running| {
                        if running.client.pi_cleanup_required() {
                            return None;
                        }
                        running
                            .pending
                            .iter()
                            .find_map(|(ticket, action)| match action {
                                PendingAction::HistoryMetadata(request)
                                    if matches!(request.snapshot, HistorySnapshot::Awaiting)
                                        && running.client.pi_owns_ticket(*ticket) =>
                                {
                                    Some((*ticket, request.clone()))
                                }
                                _ => None,
                            })
                    });
                    if let Some((ticket, request)) = pending {
                        let request_id = ticket.command_id();
                        if frame
                            .as_ref()
                            .and_then(|frame| frame["requestId"].as_str())
                            .is_some_and(|source| source != request_id)
                        {
                            continue;
                        }
                        let outcome = match Client::projection_snapshot(&event, &request_id) {
                            Err(error) => HistorySnapshot::Invalid(error.to_string()),
                            Ok(_)
                                if self.running.as_ref().is_some_and(|running| running.busy()) =>
                            {
                                HistorySnapshot::Deferred
                            }
                            Ok(snapshot) => {
                                let deadline = request.deadline;
                                match self.install_history(request, snapshot, deadline) {
                                    Ok(()) => HistorySnapshot::Installed,
                                    Err(error) => HistorySnapshot::Invalid(error.to_string()),
                                }
                            }
                        };
                        if let Some(PendingAction::HistoryMetadata(request)) = self
                            .running
                            .as_mut()
                            .and_then(|running| running.pending.get_mut(&ticket))
                        {
                            request.snapshot = outcome;
                        }
                        // The correlated snapshot already installed its authoritative
                        // header and body. Reapplying the legacy header could restore
                        // an older name and invalidate that same history.
                        continue;
                    } else if frame.as_ref().is_some_and(|frame| {
                        frame.get("snapshotVersion").is_some() || frame.get("requestId").is_some()
                    }) {
                        continue;
                    }
                }
            }
            self.observe_background_notification(&event);
            if event["type"] == "extension_ui_request"
                && event["method"] == "setStatus"
                && event["statusKey"] == "velune.background-work-v1"
                && let Some(text) = event["statusText"].as_str()
                && let Ok(frame) = serde_json::from_str::<Value>(text)
            {
                self.apply_background_frame(&frame);
            }
            if let Some(running) = &mut self.running {
                running.apply_event(&event);
                if event["type"] == "velune_error" && running.client.pi_cleanup_required() {
                    for wait in running.edit_wait.iter_mut().chain(
                        running
                            .control_wait
                            .iter_mut()
                            .map(|control| &mut control.wait),
                    ) {
                        if wait.result.is_none() {
                            wait.result = Some(Err(Error::Transport(
                                event["error"]
                                    .as_str()
                                    .unwrap_or("Pi operation transport failed")
                                    .to_owned(),
                            )));
                        }
                    }
                }
                settled |= event["type"] == "agent_settled";
            }
        }
        settled
    }

    pub fn send(&mut self, input: &TurnInput) -> Result<()> {
        self.send_with_ticket(input).map(drop)
    }

    pub fn send_with_ticket(&mut self, input: &TurnInput) -> Result<PiTicket> {
        self.send_planned(
            input,
            SendPlan::Write {
                live_changes: LiveChanges::None,
            },
        )
    }

    pub fn branch(&mut self, entry_id: &str, placement: EditPlacement) -> Result<()> {
        match placement {
            EditPlacement::InPlace => {
                self.running()?.rewind = None;
                self.enqueue(
                    PiOperation::Rewind(entry_id.into()),
                    PendingAction::Rewind(entry_id.into()),
                )?;
            }
            EditPlacement::Fork => {
                self.enqueue(PiOperation::Fork(entry_id.into()), PendingAction::Branch)?;
            }
        }
        Ok(())
    }

    pub fn new_session(&mut self) -> Result<()> {
        self.enqueue(PiOperation::NewSession, PendingAction::Branch)
            .map(drop)
    }
    pub fn set_name(&mut self, name: &str) -> Result<()> {
        self.enqueue_name(name).map(drop)
    }

    pub fn report_rename_failure(&mut self, error: &Error) {
        let detail = velune_conversation::sanitize_upstream_explanation(&error.to_string());
        tracing::warn!(target: "velune_agent_runtime", event = "pi_rename_failed", phase = "rename", code = error.code(), reason = %detail);
        if let Some(running) = &mut self.running {
            running.projection.apply_event(
                &json!({"type":"extension_error","event":"Pi session rename","error":detail}),
            );
        }
    }

    pub fn set_name_confirmed(&mut self, name: &str) -> Result<()> {
        let ticket = self.enqueue_name(name)?;
        self.wait_for_mutation_ticket(ticket)
    }

    fn enqueue_name(&mut self, name: &str) -> Result<PiTicket> {
        self.enqueue(
            PiOperation::SetName(name.into()),
            PendingAction::Rename(name.into()),
        )
    }
    pub fn set_model(&mut self, provider: Option<&str>, model_id: &str) -> Result<()> {
        self.enqueue_model(provider, model_id, PendingAction::Control)
            .map(drop)
    }

    fn enqueue_model(
        &mut self,
        provider: Option<&str>,
        model_id: &str,
        action: PendingAction,
    ) -> Result<PiTicket> {
        self.enqueue(
            PiOperation::SetModel {
                provider: provider.map(str::to_owned),
                model_id: model_id.into(),
            },
            action,
        )
    }

    fn enqueue(&mut self, operation: PiOperation, action: PendingAction) -> Result<PiTicket> {
        self.enqueue_after(operation, action, None)
    }

    fn enqueue_after(
        &mut self,
        operation: PiOperation,
        action: PendingAction,
        after: Option<PiTicket>,
    ) -> Result<PiTicket> {
        let running = self.running()?;
        let changes_model = matches!(operation, PiOperation::SetModel { .. });
        let ticket = running
            .client
            .enqueue_pi_with_dependency(operation, None, after)?;
        if changes_model {
            running.confirmed_model = None;
            running.client.observe_model(&Value::Null);
        }
        running.pending.insert(ticket, action);
        Ok(ticket)
    }
}

pub fn compaction_reserves(
    settings: &[ModelAutoCompaction],
    managed_key: Option<&str>,
) -> BTreeMap<String, u32> {
    settings
        .iter()
        .filter_map(|entry| {
            let AutoCompactionSetting::Pi { reserve_tokens } = entry.setting else {
                return None;
            };
            let key = match (&entry.model, managed_key) {
                (ModelSelection::Managed { model_record_key }, Some(key))
                    if model_record_key == key =>
                {
                    "velune/auto".into()
                }
                (
                    ModelSelection::Native {
                        provider_id: Some(provider),
                        model_id,
                    },
                    None,
                ) => format!("{provider}/{model_id}"),
                _ => return None,
            };
            Some((key, reserve_tokens))
        })
        .collect()
}

#[cfg(all(test, unix))]
mod tests;

#[cfg(all(test, unix))]
mod port_tests;

#[cfg(all(test, unix))]
mod snapshot_tests;

#[cfg(test)]
mod resume_history_tests;

#[cfg(all(test, unix))]
#[path = "pi_session/edit_tests.rs"]
mod edit_tests;
