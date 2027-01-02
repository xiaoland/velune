use super::*;
use std::collections::HashSet;

impl CoreRuntime {
    pub(in crate::local) fn record_finished_turn(&mut self) -> Option<crate::TurnOutcome> {
        self.observe_mcp_turn();
        if self.session.native_controls.awaiting_turn_acceptance()
            || self.restart_submission_pending()
        {
            return None;
        }
        let view = self.session.projected()?;
        let activity = view.executions.current.as_ref()?.clone();
        if !activity.ended || self.session.finished_activity.as_ref() == Some(&activity.id) {
            return None;
        }
        let record = view
            .executions
            .records
            .iter()
            .find(|r| r.id == activity.execution_id)?;
        let outcome = record.outcome;
        let maintenance = record.kind == velune_conversation::ExecutionKind::ContextMaintenance;
        let activity_id = activity.id.clone();
        let execution_id = activity.execution_id.clone();
        if outcome.is_none() && !maintenance && self.session.side.is_none() {
            self.session.send_queue.pause_after_stop();
        }
        self.session.finished_activity = Some(activity.id);
        if !maintenance && let Some(gateway) = self.session.gateway() {
            gateway.runner().clear_daily_exception();
        }
        self.session.cancel_requested = false;
        self.finish_turn_analytics(Some(&activity_id), Some(&execution_id), outcome);
        self.complete_turn_observation(match outcome {
            Some(crate::TurnOutcome::Completed) => velune_telemetry::Outcome::Success,
            Some(crate::TurnOutcome::Failed) => velune_telemetry::Outcome::Failure,
            Some(crate::TurnOutcome::Cancelled) => velune_telemetry::Outcome::Cancelled,
            None => velune_telemetry::Outcome::Unknown,
        });
        if let Some(side) = &mut self.session.side {
            side.unread = side.last_choice.is_some()
                && outcome != Some(crate::TurnOutcome::Cancelled)
                && !self
                    .observed_conversations
                    .iter()
                    .any(|(_, id)| id == &side.id);
            self.signal_owner(OwnerEvent::Sessions);
            return None;
        }
        let outcome = outcome?;
        if maintenance {
            return None;
        }
        let silent = self.settle_scheduled_turn(outcome);
        let view = self.session.projected()?;
        let failure_id = if outcome == crate::TurnOutcome::Failed {
            let logical = self.decorate_snapshot(view.clone());
            self.project_failure_notice(&logical, "turn_finished")
                .map(|notice| notice.id)
        } else {
            None
        };
        let finished = &mut self.finished_turns;
        finished.sequence += 1;
        finished.turns.push_back(crate::FinishedTurn {
            turn_id: self
                .session
                .finished_mcp_activity
                .as_ref()
                .filter(|(activity, _)| activity == &activity_id)
                .map(|(_, turn)| turn.clone()),
            silent,
            failure_id,
            sequence: finished.sequence,
            context_runtime_id: view.conversation.runtime_id.clone(),
            conversation_id: self.session.conversation_id().unwrap_or_default().into(),
            outcome,
        });
        if finished.turns.len() > RETAINED_FINISHED_TURNS {
            finished.turns.pop_front();
        }
        Some(outcome)
    }

    pub(crate) fn conversation_activity(&mut self, since: u64) -> crate::ConversationActivity {
        self.poll_external_turns();
        crate::ConversationActivity {
            side_chats: self.side_chat_activity(),
            sessions: self.observed_activity_facts(),
            finished: self
                .finished_turns
                .turns
                .iter()
                .filter(|turn| turn.sequence > since)
                .cloned()
                .map(|mut turn| {
                    if turn.outcome == crate::TurnOutcome::Failed {
                        turn.silent |= !turn.failure_id.as_ref().is_some_and(|id| {
                            self.finished_failure_is_current(&turn.conversation_id, id)
                        });
                    }
                    turn
                })
                .collect(),
            cursor: self.finished_turns.sequence,
        }
    }

    #[cfg(test)]
    pub(in crate::local) fn active_conversations(
        &mut self,
    ) -> Vec<crate::ConversationActivityFact> {
        self.refresh_external_turns();
        self.observed_activity_facts()
    }

    fn interaction_activity(
        &self,
        owner_id: &str,
        view: &crate::conversation::ConversationSnapshot,
    ) -> (u32, u32, u32) {
        let mut attention = 0;
        let mut native_only = 0;
        let mut blocking = 0;
        for interaction in &view.pending_interactions {
            if !self.interaction_is_visible(owner_id, interaction) {
                continue;
            }
            attention += 1;
            if matches!(
                interaction.kind,
                crate::conversation::InteractionKind::Approval {
                    mode: crate::conversation::ApprovalMode::NativeOnly,
                    ..
                }
            ) {
                native_only += 1;
            }
            if interaction.blocks_turn() {
                blocking += 1;
            }
        }
        (attention, native_only, blocking)
    }

    /// One merged activity answer per public conversation. Own snapshots and
    /// child-work observations are collected first, then merged in a fixed
    /// phase order so session traversal order cannot change the answer.
    pub(in crate::local) fn observed_activity_facts(&self) -> Vec<crate::ConversationActivityFact> {
        let mut facts = ActivityFactSet::default();
        let mut own_facts = Vec::new();
        let mut task_facts = Vec::new();
        let mut side_attention = Vec::new();
        for session in std::iter::once(&self.session).chain(&self.parked) {
            match self.session_activity(session) {
                SessionActivity::None => {}
                SessionActivity::SideAttention(attention) => side_attention.push(attention),
                SessionActivity::Conversation { own, tasks } => {
                    own_facts.push(own);
                    task_facts.extend(tasks);
                }
            }
        }
        for own in own_facts {
            facts.merge(own);
        }
        for task in task_facts {
            facts.merge(task);
        }
        for attention in side_attention {
            facts.add_attention(attention);
        }
        for item in self.external_activity_facts() {
            facts.merge(item);
        }
        facts.propagate_to_ancestors();
        facts.into_active_facts()
    }

    fn session_activity(&self, session: &Session) -> SessionActivity {
        let Some(view) = session.projected() else {
            return SessionActivity::None;
        };
        if let Some(side) = &session.side {
            let (attention, native_only, _) = self.interaction_activity(&side.id, view);
            return if attention > 0 {
                SessionActivity::SideAttention(SideAttention {
                    parent: side.parent_id.clone(),
                    runtime_id: view.conversation.runtime_id.clone(),
                    attention,
                    native_only,
                })
            } else {
                SessionActivity::None
            };
        }
        let Some(id) = session.conversation_id() else {
            return SessionActivity::None;
        };
        let (attention, native_only, blocking) = self.interaction_activity(id, view);
        let observation = session.work();
        let work = observation
            .as_ref()
            .map_or(&[][..], |tasks| tasks.as_slice());
        let local_work: Vec<_> = work
            .iter()
            .filter(|task| task.conversation_id.is_none())
            .collect();
        let has_local_work = !local_work.is_empty();
        let turn_running = session.turn_running();
        let local_run_state = (has_local_work && !turn_running).then(|| {
            if local_work
                .iter()
                .all(|task| task.state == velune_agent_runtime::work::BackgroundState::Stopping)
            {
                RunState::Stopping
            } else {
                RunState::Running
            }
        });
        let can_stop_background = !work.is_empty()
            && session
                .active_state
                .live()
                .is_some_and(BackgroundWork::can_stop_background);
        let head = ConversationHead::from_snapshot(view);
        let own = crate::ConversationActivityFact {
            context_runtime_id: view.conversation.runtime_id.clone(),
            conversation_id: id.into(),
            run_state: local_run_state.unwrap_or_else(|| view.run_state.clone()),
            parent_conversation_id: view.conversation.parent_conversation_id.clone(),
            needs_attention: attention > 0,
            attention_count: attention,
            native_only_attention_count: native_only,
            // Held work counts here directly: a nested task's own parent may
            // already be finished and absent, which would break the chain.
            running: turn_running || !work.is_empty(),
            own_running: turn_running,
            background_running: !work.is_empty(),
            blocks_idle_submission: turn_running || blocking > 0,
            stop_target: view.stop_target(),
            can_stop_background,
            resumable: self.resumable(session, &head),
            background_tasks_running: work
                .iter()
                .any(|task| task.kind == velune_agent_runtime::work::BackgroundWorkKind::Task),
            subagents_running: work
                .iter()
                .any(|task| task.kind == velune_agent_runtime::work::BackgroundWorkKind::Subagent),
            background_kind_unknown: work
                .iter()
                .any(|task| task.kind == velune_agent_runtime::work::BackgroundWorkKind::Unknown),
        };
        let tasks = work
            .iter()
            .filter_map(|task| {
                task.conversation_id.as_ref().map(|child_id| {
                    task_activity_fact(&view.conversation.runtime_id, id, child_id, task)
                })
            })
            .collect();
        SessionActivity::Conversation { own, tasks }
    }

    fn external_activity_facts(&self) -> Vec<crate::ConversationActivityFact> {
        self.elsewhere_conversations()
            .into_iter()
            .filter_map(|mut item| {
                item.parent_conversation_id = self.sub_agent_parent(&item.conversation_id);
                if self.child_finished_by_local_runtime(
                    item.parent_conversation_id.as_deref(),
                    &item.conversation_id,
                ) {
                    return None;
                }
                if item.parent_conversation_id.is_some() {
                    item.blocks_idle_submission = false;
                }
                Some(item)
            })
            .collect()
    }
}

enum SessionActivity {
    None,
    SideAttention(SideAttention),
    Conversation {
        own: crate::ConversationActivityFact,
        tasks: Vec<crate::ConversationActivityFact>,
    },
}

struct SideAttention {
    parent: String,
    runtime_id: String,
    attention: u32,
    native_only: u32,
}

#[derive(Default)]
struct ActivityFactSet {
    facts: Vec<crate::ConversationActivityFact>,
    indices: HashMap<String, usize>,
}

impl ActivityFactSet {
    fn index(&mut self, runtime_id: &str, id: &str) -> usize {
        if let Some(index) = self.indices.get(id) {
            return *index;
        }
        let index = self.facts.len();
        self.facts.push(crate::ConversationActivityFact::inactive(
            runtime_id.into(),
            id.into(),
        ));
        self.indices.insert(id.into(), index);
        index
    }

    fn merge(&mut self, item: crate::ConversationActivityFact) {
        let index = self.index(&item.context_runtime_id, &item.conversation_id);
        merge_activity_fact(&mut self.facts[index], item);
    }

    fn add_attention(&mut self, attention: SideAttention) {
        let index = self.index(&attention.runtime_id, &attention.parent);
        let fact = &mut self.facts[index];
        fact.needs_attention = true;
        fact.attention_count += attention.attention;
        fact.native_only_attention_count += attention.native_only;
    }

    fn propagate_to_ancestors(&mut self) {
        let contributions: Vec<ActivityContribution> = self
            .facts
            .iter()
            .map(ActivityContribution::from_fact)
            .collect();
        for contribution in contributions {
            if !contribution.running && contribution.attention_count == 0 {
                continue;
            }
            let mut visited = HashSet::from([contribution.conversation_id.clone()]);
            let mut parent = contribution.parent_conversation_id.clone();
            while let Some(parent_id) = parent {
                if !visited.insert(parent_id.clone()) {
                    break;
                }
                let index = self.index(&contribution.context_runtime_id, &parent_id);
                let next = {
                    let ancestor = &mut self.facts[index];
                    if contribution.running {
                        ancestor.running = true;
                        ancestor.background_running = true;
                        ancestor.subagents_running = true;
                    }
                    if contribution.attention_count > 0 {
                        ancestor.needs_attention = true;
                        ancestor.attention_count += contribution.attention_count;
                        ancestor.native_only_attention_count +=
                            contribution.native_only_attention_count;
                    }
                    ancestor.parent_conversation_id.clone()
                };
                parent = next;
            }
        }
    }

    fn into_active_facts(mut self) -> Vec<crate::ConversationActivityFact> {
        self.facts
            .retain(|fact| fact.running || fact.needs_attention || fact.resumable);
        self.facts
    }
}

struct ActivityContribution {
    context_runtime_id: String,
    conversation_id: String,
    parent_conversation_id: Option<String>,
    running: bool,
    attention_count: u32,
    native_only_attention_count: u32,
}

impl ActivityContribution {
    fn from_fact(fact: &crate::ConversationActivityFact) -> Self {
        Self {
            context_runtime_id: fact.context_runtime_id.clone(),
            conversation_id: fact.conversation_id.clone(),
            parent_conversation_id: fact.parent_conversation_id.clone(),
            running: fact.running,
            attention_count: fact.attention_count,
            native_only_attention_count: fact.native_only_attention_count,
        }
    }
}

fn task_activity_fact(
    runtime_id: &str,
    parent_id: &str,
    child_id: &str,
    task: &velune_agent_runtime::work::BackgroundTask,
) -> crate::ConversationActivityFact {
    crate::ConversationActivityFact {
        run_state: match task.state {
            velune_agent_runtime::work::BackgroundState::Stopping => RunState::Stopping,
            _ => RunState::Running,
        },
        parent_conversation_id: task
            .parent_conversation_id
            .clone()
            .or_else(|| Some(parent_id.into())),
        running: true,
        own_running: true,
        ..crate::ConversationActivityFact::inactive(runtime_id.into(), child_id.into())
    }
}

fn merge_activity_fact(
    fact: &mut crate::ConversationActivityFact,
    item: crate::ConversationActivityFact,
) {
    fact.context_runtime_id = item.context_runtime_id;
    if run_state_rank(&item.run_state) >= run_state_rank(&fact.run_state) {
        fact.run_state = item.run_state;
    }
    if fact.parent_conversation_id.is_none() {
        fact.parent_conversation_id = item.parent_conversation_id;
    }
    fact.needs_attention |= item.needs_attention;
    fact.attention_count = fact.attention_count.max(item.attention_count);
    fact.native_only_attention_count = fact
        .native_only_attention_count
        .max(item.native_only_attention_count);
    fact.running |= item.running;
    fact.own_running |= item.own_running;
    fact.background_running |= item.background_running;
    fact.background_tasks_running |= item.background_tasks_running;
    fact.subagents_running |= item.subagents_running;
    fact.background_kind_unknown |= item.background_kind_unknown;
    fact.blocks_idle_submission |= item.blocks_idle_submission;
    if fact.stop_target.is_none() {
        fact.stop_target = item.stop_target;
    }
    fact.can_stop_background |= item.can_stop_background;
    fact.resumable |= item.resumable;
}

fn run_state_rank(state: &RunState) -> u8 {
    match state {
        RunState::Stopping => 4,
        RunState::Running => 3,
        RunState::Elsewhere => 2,
        RunState::Failed => 1,
        RunState::Idle => 0,
    }
}
