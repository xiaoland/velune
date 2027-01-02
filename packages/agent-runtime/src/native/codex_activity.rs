use super::*;
use std::time::{Duration, Instant};

const TURN_END_GRACE: Duration = Duration::from_millis(1500);
const TURN_READ_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Activity {
    pub(super) threads: BTreeMap<String, CodexThread>,
    pub(super) parents: BTreeMap<String, String>,
    foreground: Option<TurnCheck>,
}

enum TurnCheck {
    Grace(Instant),
    Reading { request: u64, deadline: Instant },
}

impl Activity {
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.foreground.as_ref().map(|check| match *check {
            TurnCheck::Grace(deadline) | TurnCheck::Reading { deadline, .. } => deadline,
        })
    }

    pub(super) fn clear_foreground(&mut self) {
        self.foreground = None;
    }
}

pub(super) struct CodexThread {
    pub(super) state: BackgroundState,
    pending_spawn: bool,
    turn: Option<String>,
}

impl Default for CodexThread {
    fn default() -> Self {
        Self {
            state: BackgroundState::Running,
            pending_spawn: false,
            turn: None,
        }
    }
}

impl CodexThread {
    pub(super) fn turn(&self) -> Option<&str> {
        self.turn.as_deref()
    }

    pub(super) fn can_interrupt(&self, turn: &str) -> bool {
        self.turn() == Some(turn) && self.state != BackgroundState::Stopping
    }
}

fn inactive(status: &Value) -> bool {
    matches!(
        status["type"].as_str(),
        Some("idle" | "notLoaded" | "systemError")
    )
}

impl NativeSession {
    fn codex_child_id(&self, thread: &str) -> Option<String> {
        let snapshot = self.snapshot.as_ref()?;
        let id = format!("{}:{thread}", snapshot.context_runtime_id);
        (!thread.trim().is_empty()
            && self.native_id.as_deref() != Some(thread)
            && snapshot.conversation.parent_conversation_id.as_ref() != Some(&id))
        .then_some(id)
    }

    pub(super) fn codex_owns_thread(&self, thread: &str) -> bool {
        self.codex_child_id(thread).is_some_and(|id| {
            self.codex.activity.parents.contains_key(thread) || self.sub_agents.contains(&id)
        })
    }

    pub(super) fn codex_child_started(&mut self, thread: &Value) {
        if let Some(parent) = codex_history::thread_parent_id(thread)
            && let Some(child) = thread["id"].as_str()
            && (self.native_id.as_deref() == Some(parent) || self.codex_owns_thread(parent))
        {
            self.codex_register_child(parent, child);
        }
    }

    fn codex_register_child(&mut self, parent: &str, child: &str) -> bool {
        if child == parent || self.codex_child_id(child).is_none() {
            return false;
        }
        if let Some(known) = self.codex.activity.parents.get(child) {
            return known == parent;
        }
        self.data.retain(DataOwner::SubAgents);
        self.codex
            .activity
            .parents
            .insert(child.into(), parent.into());
        true
    }

    pub(super) fn codex_track_spawn(&mut self, parent: &str, item: &Value) {
        if item["type"] == "subAgentActivity"
            && item["kind"] == "started"
            && let Some(child) = item["agentThreadId"].as_str()
        {
            self.codex_register_child(parent, child);
            return;
        }
        if item["type"] != "collabAgentToolCall"
            || item["tool"] != "spawnAgent"
            || item["status"] != "completed"
            || item["senderThreadId"].as_str() != Some(parent)
        {
            return;
        }
        for thread in item["receiverThreadIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if self.codex_register_child(parent, thread)
                && item["agentsStates"][thread]["status"] == "pendingInit"
                && let std::collections::btree_map::Entry::Vacant(slot) =
                    self.codex.activity.threads.entry(thread.into())
            {
                self.data.retain(DataOwner::Thread(thread.into()));
                slot.insert(CodexThread {
                    pending_spawn: true,
                    ..Default::default()
                });
            }
        }
    }

    pub(super) fn codex_track_thread(&mut self, thread: &str, method: &str, params: &Value) {
        let threads = &mut self.codex.activity.threads;
        let status = &params["status"];
        let turn = params["turn"]["id"].as_str();
        match method {
            "thread/status/changed" if status["type"] == "active" => {
                let child = threads.entry(thread.into()).or_default();
                child.pending_spawn = false;
                if child.state != BackgroundState::Stopping {
                    let flagged = |flag: &str| {
                        status["activeFlags"]
                            .as_array()
                            .is_some_and(|flags| flags.iter().any(|value| value == flag))
                    };
                    child.state = if flagged("waitingOnApproval") {
                        BackgroundState::AwaitingApproval
                    } else if flagged("waitingOnUserInput") {
                        BackgroundState::AwaitingInput
                    } else {
                        BackgroundState::Running
                    };
                }
                self.data.retain(DataOwner::Thread(thread.into()));
            }
            "thread/status/changed" if inactive(status) => {
                if status["type"] != "idle"
                    || threads
                        .get(thread)
                        .is_some_and(|child| !child.pending_spawn)
                {
                    threads.remove(thread);
                }
            }
            "turn/started" if let Some(turn) = turn => {
                let child = threads.entry(thread.into()).or_default();
                if child.turn().is_some_and(|previous| previous != turn) {
                    child.state = BackgroundState::Running;
                }
                child.pending_spawn = false;
                child.turn = Some(turn.into());
                self.data.retain(DataOwner::Thread(thread.into()));
            }
            "turn/completed"
                if turn.is_some()
                    && codex::turn_outcome(params["turn"]["status"].as_str()).is_some()
                    && threads
                        .get(thread)
                        .is_some_and(|child| child.turn() == turn || child.pending_spawn) =>
            {
                threads.remove(thread);
            }
            _ => {}
        }
    }

    pub(super) fn codex_reset_activity(&mut self) {
        self.codex.activity = Default::default();
    }

    pub(super) fn codex_bind_turn(&mut self, turn: &str) {
        if self.turn_id.as_deref() != Some(turn) {
            self.codex.activity.clear_foreground();
            self.turn_id = Some(turn.into());
            if let Some(snapshot) = &mut self.snapshot
                && let Some(record) = snapshot.executions.active_record_mut()
            {
                record.confirm_native_membership();
                record.runs.push(crate::conversation::ExecutionRun {
                    native_id: turn.into(),
                    outcome: None,
                });
            }
        }
    }

    pub(super) fn codex_turn_started(&mut self, turn: &str) -> Result<()> {
        if self.compacting && self.turn_id.is_none() {
            self.codex_bind_turn(turn);
            if std::mem::take(&mut self.codex.cancel_pending) {
                self.codex_cancel()?;
            }
        } else if self.turn_id.as_deref().is_some_and(|known| known != turn) {
            self.codex_schedule_turn_check();
        }
        Ok(())
    }

    pub(super) fn codex_mark_stopping(&mut self) {
        self.stopping(false);
    }

    pub(super) fn codex_foreground_status(&mut self, status: &Value) {
        if inactive(status) && self.turn_id.is_some() {
            self.codex_schedule_turn_check();
        }
    }

    fn codex_schedule_turn_check(&mut self) {
        self.codex
            .activity
            .foreground
            .get_or_insert_with(|| TurnCheck::Grace(Instant::now() + TURN_END_GRACE));
    }

    pub(super) fn codex_poll_activity(&mut self) -> Result<()> {
        let now = Instant::now();
        match self.codex.activity.foreground {
            Some(TurnCheck::Grace(at)) if now >= at => {
                let deadline = now + TURN_READ_TIMEOUT;
                if let Ok(request) = self.rpc.enqueue_request(
                    "thread/read",
                    &json!({"threadId": self.native_id, "includeTurns": !self.side}),
                    deadline,
                ) {
                    self.codex.activity.foreground = Some(TurnCheck::Reading { request, deadline });
                } else {
                    self.codex_finish_unknown_turn()?;
                }
            }
            Some(TurnCheck::Reading { deadline, .. }) if now >= deadline => {
                self.codex_finish_unknown_turn()?;
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn codex_activity_reply(&mut self, record: &Value) -> Result<bool> {
        let Some(TurnCheck::Reading { request, .. }) = self.codex.activity.foreground else {
            return Ok(false);
        };
        if record.get("method").is_some() || record["id"] != request {
            return Ok(false);
        }
        self.codex.activity.clear_foreground();
        let thread = &record["result"]["thread"];
        if thread["id"].as_str() == self.native_id.as_deref() {
            if let Some(terminal) = thread["turns"].as_array().and_then(|turns| {
                turns.iter().find(|turn| {
                    turn["id"].as_str() == self.turn_id.as_deref()
                        && codex::turn_outcome(turn["status"].as_str()).is_some()
                })
            }) {
                self.codex_finish_native_turn(terminal)?;
                return Ok(true);
            }
            if thread["status"]["type"] == "active" {
                return Ok(true);
            }
        }
        self.codex_finish_unknown_turn()?;
        Ok(true)
    }

    fn codex_finish_unknown_turn(&mut self) -> Result<()> {
        self.codex_retry_terminal_list();
        self.codex_end_recovery(None, false);
        if self.compacting
            && let Some(snapshot) = &self.snapshot
        {
            self.message(Message {
                id: self
                    .compaction_message_id
                    .clone()
                    .unwrap_or_else(|| format!("compaction-unconfirmed-{}", snapshot.revision)),
                role: MessageRole::System,
                blocks: vec![MessageBlock::ContextCompaction {
                    text: "上下文压缩已结束（未收到完成确认）".into(),
                }],
                completed: true,
                timestamp_unix_ms: None,
                timestamp_is_observed: false,
                turn_settings: None,
                turn_usage: None,
                branch_point: None,
                agent_source: None,
                phase: None,
                delivery: Default::default(),
            });
        } else {
            self.notice("Codex 轮次已结束，运行结果未知。");
        }
        self.finish_turn(RunState::Idle)
    }
}
