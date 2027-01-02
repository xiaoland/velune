use crate::conversation::{
    ConversationActions, ConversationSnapshot, ConversationSummary, ExecutionKind, Message,
    MessageBlock, MessageRole, ModelSelection, RunState, ToolState, TurnOutcome, TurnSettings,
    TurnUsage, first_user_text,
};
use crate::execution::ExecutionTarget;
use serde_json::Value;
use std::path::Path;

mod events;
mod history;
mod tools;
use history::message_from_pi;
pub(crate) use history::validate_pi_executions;
use tools::{
    apply_tool_result, is_background_task_notification, is_custom_message, is_work_notification,
    update_tool,
};

#[derive(Debug, Default, PartialEq, Eq)]
enum Lifecycle {
    #[default]
    Idle,
    Starting,
    Running,
    Stopping,
    Ended,
    Closed,
}

pub struct PiResumeContext {
    pub conversation: ConversationSummary,
    previous_ids: std::collections::BTreeSet<String>,
    latest_user: Option<String>,
    next_message_id: u64,
    executions: crate::conversation::Executions,
    retained_reply_ids: Vec<String>,
    sub_agents: Vec<crate::conversation::SubAgent>,
    confirmations: Vec<crate::conversation::MessageIdentityConfirmation>,
}

impl PiResumeContext {
    pub fn from_snapshot(source: &ConversationSnapshot) -> Self {
        let next_message_id = source
            .messages
            .iter()
            .filter_map(|message| {
                [
                    "pi-unconfirmed-",
                    "message-",
                    "notice-",
                    "pi-diagnostic-",
                    "prompt-error-",
                    "pi-compaction-",
                ]
                .into_iter()
                .find_map(|prefix| message.id.strip_prefix(prefix)?.parse::<u64>().ok())
            })
            .max()
            .map_or(0, |id| id.saturating_add(1));
        let latest_user = source
            .messages
            .iter()
            .rev()
            .find(|message| message.role == MessageRole::User)
            .map(|message| message.id.clone());
        let mut executions = source.executions.clone();
        executions.current = None;
        Self {
            conversation: source.conversation.clone(),
            previous_ids: source
                .messages
                .iter()
                .map(|message| message.id.clone())
                .collect(),
            latest_user,
            next_message_id,
            executions,
            retained_reply_ids: source.retained_reply_ids.clone(),
            sub_agents: source.sub_agents.clone(),
            confirmations: source.message_identity_confirmations.clone(),
        }
    }
}

#[derive(Debug, Default)]
pub struct PiProjection {
    pub snapshot: Option<ConversationSnapshot>,
    session_file: Option<std::path::PathBuf>,
    next_message_id: u64,
    previous_ids: std::collections::BTreeSet<String>,
    previous_latest_user: Option<String>,
    active_message_id: Option<String>,
    active_native_message: Option<Value>,
    next_native_identity: Option<String>,
    history_synchronized: bool,
    terminal: Option<TurnOutcome>,
    lifecycle: Lifecycle,
    failed_message_id: Option<String>,
    usage_before_failed_reply: Option<(String, Option<TurnUsage>)>,
    manual_compaction: Option<String>,
    active_compaction_id: Option<String>,
    pending_compactions: std::collections::BTreeMap<String, Option<String>>,
    compaction_aborted: bool,
}

impl PiProjection {
    pub fn set_session_file(&mut self, path: &Path) {
        self.session_file = Some(path.to_owned());
    }

    pub(crate) fn session_file(&self) -> Option<&Path> {
        self.session_file.as_deref()
    }

    pub(crate) fn session_reference(
        &self,
        runtime_id: &str,
        previous: Option<&str>,
        frame: &Value,
        path: &str,
    ) -> String {
        let explicit = crate::history::pi_reference(runtime_id, None, path);
        if let Some(previous) = previous
            && (previous == explicit
                || (frame["sessionId"].is_null() && self.session_file() == Some(Path::new(path))))
        {
            return previous.to_owned();
        }
        crate::history::pi_reference(runtime_id, frame["sessionId"].as_str(), path)
    }

    pub fn new(conversation: ConversationSummary) -> Self {
        Self {
            snapshot: Some(ConversationSnapshot {
                work_notification_ids: Vec::new(),
                retained_reply_ids: Vec::new(),
                revision: 0,
                context_runtime_id: conversation.runtime_id.clone(),
                conversation,
                resource_id: None,
                model_record_key: None,
                run_state: RunState::Idle,
                messages: Vec::new(),
                executions: Default::default(),
                transcript_turns: Vec::new(),
                transcript_items: Vec::new(),
                transcript_outline: Vec::new(),
                transcript_message_identities: Vec::new(),
                message_identity_confirmations: Vec::new(),
                pending_interactions: Vec::new(),
                follow_up: Default::default(),
                sub_agents: Vec::new(),
                collaborators: Vec::new(),
                actions: ConversationActions {
                    input_access: Default::default(),
                    can_send: true,
                    can_cancel: false,
                    can_switch: true,
                },
            }),
            session_file: None,
            next_message_id: 0,
            previous_ids: Default::default(),
            previous_latest_user: None,
            active_message_id: None,
            active_native_message: None,
            next_native_identity: None,
            history_synchronized: false,
            terminal: None,
            lifecycle: Lifecycle::Idle,
            failed_message_id: None,
            usage_before_failed_reply: None,
            manual_compaction: None,
            active_compaction_id: None,
            pending_compactions: Default::default(),
            compaction_aborted: false,
        }
    }

    pub fn resume(source: PiResumeContext) -> Self {
        let mut projection = Self::new(source.conversation);
        let snapshot = projection.snapshot.as_mut().expect("fresh Pi projection");
        snapshot.executions = source.executions;
        snapshot.retained_reply_ids = source.retained_reply_ids;
        snapshot.sub_agents = source.sub_agents;
        snapshot.message_identity_confirmations = source.confirmations;
        projection.previous_ids = source.previous_ids;
        projection.previous_latest_user = source.latest_user;
        projection.next_message_id = source.next_message_id;
        projection
    }

    pub(crate) fn reset_resume_boundary(&mut self) {
        self.previous_ids.clear();
        self.previous_latest_user = None;
    }

    pub fn turn_failed(&self) -> bool {
        self.terminal == Some(TurnOutcome::Failed)
    }

    pub fn begin_turn(&mut self) {
        self.usage_before_failed_reply = None;
        self.terminal = None;
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.executions.begin(ExecutionKind::UserTurn, false);
        }
        if !self.turn_running() && self.can_sync_history() {
            self.lifecycle = Lifecycle::Idle;
            self.show_running();
        }
    }

    pub(crate) fn show_running(&mut self) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.run_state = RunState::Running;
            snapshot.actions.can_send = false;
            snapshot.actions.can_cancel = true;
        }
    }

    pub(crate) fn turn_running(&self) -> bool {
        matches!(
            self.lifecycle,
            Lifecycle::Starting | Lifecycle::Running | Lifecycle::Stopping
        )
    }

    pub(crate) fn acknowledge_abort(&mut self, activity_id: Option<&str>) {
        if matches!(self.lifecycle, Lifecycle::Starting | Lifecycle::Running)
            && let Some(snapshot) = &mut self.snapshot
            && snapshot.executions.current.as_ref().map(|a| a.id.as_str()) == activity_id
        {
            self.lifecycle = Lifecycle::Stopping;
            snapshot.run_state = RunState::Stopping;
            snapshot.actions.can_send = false;
            snapshot.actions.can_cancel = false;
            snapshot.revision += 1;
        }
    }

    pub(crate) fn can_steer(&self) -> bool {
        self.lifecycle == Lifecycle::Running && self.manual_compaction.is_none()
    }

    pub(crate) fn acknowledge_prompt(&mut self, data: &Value) {
        if self.turn_running() {
            return;
        }
        match data["disposition"].as_str() {
            Some("handled") => {
                if self.turn_ended() {
                    self.begin_turn();
                }
                self.finish_unstarted_prompt(TurnOutcome::Completed);
            }
            Some("queued") => self.show_idle(),
            _ => {
                if self.turn_ended() {
                    self.begin_turn();
                }
                self.lifecycle = Lifecycle::Starting;
                self.show_running();
            }
        }
    }

    pub(crate) fn reject_prompt(&mut self, detail: &str) {
        self.history_synchronized = false;
        let turn_running = self.turn_running();
        if !turn_running {
            self.terminal = Some(TurnOutcome::Failed);
            self.lifecycle = Lifecycle::Ended;
        }
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.executions.finish(Some(TurnOutcome::Failed));
            if !turn_running {
                snapshot.run_state = RunState::Failed;
                snapshot.actions.can_send = true;
                snapshot.actions.can_cancel = false;
            }
            snapshot.messages.push(Message {
                id: format!("prompt-error-{}", self.next_message_id),
                role: MessageRole::System,
                timestamp_unix_ms: None,
                timestamp_is_observed: false,
                blocks: vec![MessageBlock::Notice {
                    text: detail.into(),
                }],
                turn_settings: None,
                turn_usage: None,
                branch_point: None,
                agent_source: None,
                phase: None,
                delivery: Default::default(),
                completed: true,
            });
            self.next_message_id += 1;
            snapshot.revision += 1;
        }
    }

    pub(crate) fn finish_unstarted_prompt(&mut self, outcome: TurnOutcome) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.executions.finish(Some(outcome));
        }
        if !self.turn_running() {
            self.terminal = Some(outcome);
            self.lifecycle = Lifecycle::Ended;
            self.invalidate_history();
            self.show_idle();
        }
    }

    fn show_idle(&mut self) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.run_state = if self.terminal == Some(TurnOutcome::Failed) {
                RunState::Failed
            } else {
                RunState::Idle
            };
            snapshot.actions.can_send = true;
            snapshot.actions.can_cancel = false;
            snapshot.revision += 1;
        }
    }

    pub fn turn_ended(&self) -> bool {
        matches!(self.lifecycle, Lifecycle::Ended | Lifecycle::Closed)
    }

    pub fn can_sync_history(&self) -> bool {
        self.lifecycle != Lifecycle::Closed
    }

    pub fn invalidate_history(&mut self) {
        self.history_synchronized = false;
    }

    pub(crate) fn discard_unconfirmed_compactions(&mut self) {
        self.pending_compactions.clear();
        self.active_compaction_id = None;
    }

    pub(crate) fn is_manually_compacting(&self) -> bool {
        self.manual_compaction.is_some()
    }

    pub fn begin_compaction(&mut self, command_id: String) {
        self.manual_compaction = Some(command_id);
        self.active_compaction_id = None;
        self.compaction_aborted = false;
        self.terminal = None;
        self.lifecycle = Lifecycle::Running;
        if let Some(snapshot) = &mut self.snapshot {
            snapshot
                .executions
                .begin(ExecutionKind::ContextMaintenance, false);
        }
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.run_state = RunState::Running;
            snapshot.actions.can_send = false;
            snapshot.actions.can_cancel = true;
            snapshot.revision += 1;
        }
    }

    pub fn history_synchronized(&self) -> bool {
        self.history_synchronized
    }
}

fn retain_local_messages(
    old: &[Message],
    messages: &mut Vec<Message>,
    confirmations: &[crate::conversation::MessageIdentityConfirmation],
    pending_compactions: &std::collections::BTreeMap<String, Option<String>>,
) {
    use std::collections::HashMap;
    let mut positions: HashMap<_, _> = messages
        .iter()
        .enumerate()
        .map(|(index, message)| (message.id.as_str(), index + 1))
        .collect();
    for confirmation in confirmations {
        if let Some(position) = positions.get(confirmation.current_id.as_str()).copied() {
            positions.insert(confirmation.previous_id.as_str(), position);
        }
    }
    let mut notices: HashMap<usize, Vec<Message>> = HashMap::new();
    let mut anchor = Some(0);
    let mut last_position = 0;
    for message in old {
        if pending_compactions.contains_key(&message.id) {
            notices
                .entry(last_position)
                .or_default()
                .push(message.clone());
        } else if message.id.starts_with("pi-diagnostic-") {
            if let Some(position) = anchor {
                notices.entry(position).or_default().push(message.clone());
            }
        } else if message.id != "pi-auto-retry" {
            anchor = positions.get(message.id.as_str()).copied();
            if let Some(position) = anchor {
                last_position = position;
            }
        }
    }
    let native = std::mem::take(messages);
    let native_len = native.len();
    for (index, message) in native.into_iter().enumerate() {
        messages.extend(notices.remove(&index).unwrap_or_default());
        messages.push(message);
    }
    messages.extend(notices.remove(&native_len).unwrap_or_default());
}

fn apply_assistant_delta(message: &mut Value, event: &Value) {
    if event["type"] == "done" {
        *message = event["message"].clone();
        return;
    }
    if event["type"] == "error" {
        *message = event["error"].clone();
        return;
    }
    let Some(index) = event["contentIndex"]
        .as_u64()
        .and_then(|index| usize::try_from(index).ok())
    else {
        return;
    };
    let Some(content) = message["content"].as_array_mut() else {
        return;
    };
    if index > content.len() {
        tracing::error!(target: "velune_agent_runtime", event="pi_stream_block_index_invalid", index, expected_max=content.len(), detail="Pi 流式块索引跳过已有内容范围");
        return;
    }
    if index == content.len() {
        content.push(Value::Null);
    }
    let block = &mut content[index];
    match event["type"].as_str() {
        Some("text_start") => *block = serde_json::json!({"type":"text","text":""}),
        Some("thinking_start") => *block = serde_json::json!({"type":"thinking","thinking":""}),
        Some("text_delta" | "thinking_delta") => {
            let key = if event["type"] == "text_delta" {
                "text"
            } else {
                "thinking"
            };
            if let Some(delta) = event["delta"].as_str()
                && let Some(text) = block[key].as_str()
            {
                block[key] = Value::String(format!("{text}{delta}"));
            }
        }
        Some("text_end" | "thinking_end") => {
            let key = if event["type"] == "text_end" {
                "text"
            } else {
                "thinking"
            };
            if let Some(text) = event["content"].as_str() {
                block[key] = Value::String(text.into());
            }
        }
        Some("toolcall_start") => {
            *block =
                serde_json::json!({"type":"toolCall","id":event["id"],"name":event["toolName"]})
        }
        Some("toolcall_end") => *block = event["toolCall"].clone(),
        _ => {}
    }
}

fn refresh_title(snapshot: &mut ConversationSnapshot) {
    snapshot
        .conversation
        .title
        .refresh(first_user_text(&snapshot.messages));
    snapshot.conversation.updated_at_unix_ms = snapshot
        .messages
        .iter()
        .filter_map(|m| m.timestamp_unix_ms)
        .max()
        .or(snapshot.conversation.updated_at_unix_ms);
}
fn text_content(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.into());
    }
    let content = value.get("content").unwrap_or(value);
    if let Some(text) = content.as_str() {
        return Some(text.into());
    }
    content.as_array().map(|blocks| {
        blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    })
}

fn add_usage(total: &mut Option<TurnUsage>, usage: TurnUsage) {
    match total {
        Some(total) => total.add(&usage),
        None => *total = Some(usage),
    }
}

fn pi_usage(usage: &Value) -> TurnUsage {
    let read = usage["cacheRead"].as_u64();
    let write = usage["cacheWrite"].as_u64();
    let output = usage["output"].as_u64();
    let input = usage["input"]
        .as_u64()
        .zip(read)
        .zip(write)
        .and_then(|((input, read), write)| input.checked_add(read)?.checked_add(write))
        .or_else(|| usage["totalTokens"].as_u64()?.checked_sub(output?));
    TurnUsage {
        input_tokens: input,
        cache_read_tokens: read,
        cache_write_tokens: write,
        output_tokens: output,
        reasoning_tokens: usage["reasoning"].as_u64(),
        context_tokens: input
            .zip(output)
            .and_then(|(input, output)| input.checked_add(output)),
        ..Default::default()
    }
}

pub(crate) fn pi_outcome(message: &Value) -> Option<TurnOutcome> {
    if message["role"] != "assistant" {
        return None;
    }
    let reason = message["stopReason"].as_str()?;
    // Pi runs tool calls even if the provider reports stop or length.
    if matches!(reason, "stop" | "length")
        && message["content"]
            .as_array()
            .is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "toolCall"))
    {
        return None;
    }
    pi_terminal_outcome(reason)
}

fn pi_terminal_outcome(reason: &str) -> Option<TurnOutcome> {
    match reason {
        "stop" => Some(TurnOutcome::Completed),
        "error" | "length" => Some(TurnOutcome::Failed),
        "aborted" => Some(TurnOutcome::Cancelled),
        _ => None,
    }
}

fn merge_sub_agents(
    execution: &ExecutionTarget,
    snapshot: &mut ConversationSnapshot,
    records: &Value,
    overwrite: bool,
) -> bool {
    let Some(records) = records.as_array() else {
        return false;
    };
    let mut agents = if overwrite {
        Vec::new()
    } else {
        snapshot.sub_agents.clone()
    };
    for record in records {
        let Some(path) = record["sessionFile"]
            .as_str()
            .filter(|path| execution.validate_path(Path::new(path)).is_ok())
        else {
            continue;
        };
        let Some(title) = record["title"]
            .as_str()
            .map(str::trim)
            .filter(|title| !title.is_empty())
        else {
            continue;
        };
        let id = format!("{}:{path}", snapshot.conversation.runtime_id);
        if id == snapshot.conversation.id {
            continue;
        }
        let agent = crate::conversation::SubAgent {
            conversation_id: id,
            title: title.chars().take(512).collect(),
            failed: record["failed"] == true,
        };
        if let Some(known) = agents
            .iter_mut()
            .find(|known| known.conversation_id == agent.conversation_id)
        {
            if overwrite && *known != agent {
                *known = agent;
            }
        } else {
            agents.push(agent);
        }
    }
    if snapshot.sub_agents == agents {
        return false;
    }
    snapshot.sub_agents = agents;
    true
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod execution_tests;

#[cfg(test)]
mod retained_reply_tests;
