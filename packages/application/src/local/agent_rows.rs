//! The host's answer to "which agents does this conversation have, and what
//! are they doing": linked conversations joined with what the connected
//! runtime streams and what their own transcripts record.
use super::*;
use crate::conversation::{ConversationSnapshot, InteractionKind, MessageBlock, SubAgentLive};
use velune_application_api::{
    AgentRecord, AgentRelation, AgentRowSource, AgentRows, AgentRun, DataTopic,
};

/// Reading a child's history parses its whole transcript, so only the first
/// rows (active ones sort first) are read; the rest show what the parent knows.
const READ_LIMIT: usize = 16;

#[derive(Default)]
pub(super) struct AgentObservations {
    live: BTreeMap<String, SubAgentLive>,
    waits: AgentWaits,
    /// Transcripts of finished agents, keyed by their summary's update time.
    finished: BTreeMap<String, (Option<i64>, AgentRecord)>,
}

/// A native waiting flag may precede (or never have) a local RPC.
type AgentWaits = BTreeMap<String, Option<InteractionKind>>;

struct Link {
    id: String,
    title: String,
    relation: AgentRelation,
    runtime_name: Option<String>,
    direction: Option<&'static str>,
    failed: bool,
    run: AgentRun,
}

impl CoreRuntime {
    pub(super) fn sub_agent_live(&self) -> BTreeMap<String, SubAgentLive> {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .filter_map(|session| session.active_state.live())
            .flat_map(|live| live.sub_agent_live())
            .map(|agent| (agent.conversation_id.clone(), agent))
            .collect()
    }

    pub(super) fn publish_agent_observations(&mut self) {
        let next = self.sub_agent_live();
        let waits = self.agent_waits();
        if next != self.agent_observations.live || waits != self.agent_observations.waits {
            self.agent_observations.live = next;
            self.agent_observations.waits = waits;
            self.data_changes.publish(DataTopic::AgentRows);
        }
    }

    fn agent_waits(&self) -> AgentWaits {
        let mut waits = AgentWaits::new();
        for session in std::iter::once(&self.session).chain(&self.parked) {
            if let Ok(work) = session.work() {
                for task in work.iter().filter(|task| task.state.is_waiting()) {
                    if let Some(id) = &task.conversation_id {
                        waits.entry(id.clone()).or_default();
                    }
                }
            }
            let Some(view) = session.projected() else {
                continue;
            };
            for pending in view.pending_interactions.iter().filter(|p| p.blocks_turn()) {
                // A child request can be delivered on the parent's connection.
                let id = pending
                    .source
                    .as_ref()
                    .filter(|source| source.sub_agent)
                    .map_or(&view.conversation.id, |source| &source.conversation_id);
                waits
                    .entry(id.clone())
                    .or_default()
                    .get_or_insert_with(|| pending.kind.clone());
            }
        }
        waits
    }

    fn agent_links(&self, snapshot: &ConversationSnapshot, waits: &AgentWaits) -> Vec<Link> {
        let activity = self.published_activity();
        let run = |id: &str| {
            let entry = activity.iter().find(|entry| entry.conversation_id == id);
            if waits.contains_key(id) || entry.is_some_and(|e| e.needs_attention) {
                AgentRun::Waiting
            } else if entry.is_some_and(|e| e.running) {
                AgentRun::Running
            } else {
                AgentRun::Idle
            }
        };
        let mut links: Vec<Link> = snapshot
            .sub_agents
            .iter()
            .map(|agent| Link {
                id: agent.conversation_id.clone(),
                title: agent.title.clone(),
                relation: AgentRelation::SubAgent,
                runtime_name: None,
                direction: None,
                failed: agent.failed,
                run: run(&agent.conversation_id),
            })
            .collect();
        links.extend(snapshot.collaborators.iter().map(|other| Link {
            id: other.conversation_id.clone(),
            title: other.title.clone(),
            relation: AgentRelation::Collaborator,
            runtime_name: other.runtime_name.clone(),
            direction: match (other.contacted, other.contacted_by) {
                (true, true) => Some("互相联系"),
                (true, false) => Some("本会话联系了它"),
                (false, true) => Some("它联系了本会话"),
                (false, false) => None,
            },
            failed: false,
            run: run(&other.conversation_id),
        }));
        let mut seen = BTreeSet::new();
        links.retain(|link| seen.insert(link.id.clone()));
        links.sort_by_key(|link| link.run == AgentRun::Idle);
        links
    }

    pub(crate) fn agent_rows(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> Result<AgentRows, RuntimeError> {
        let snapshot = self
            .queried_snapshot(runtime_id, conversation_id)?
            .ok_or_else(|| RuntimeError::not_found("会话", conversation_id))?;
        let live = self.sub_agent_live();
        let mut sources = Vec::new();
        let mut waits = self.agent_waits();
        for (index, link) in self.agent_links(&snapshot, &waits).into_iter().enumerate() {
            let (summary, listed_runtime) = {
                let listed = self.listed_sources();
                let summary = listed.get(&link.id).map(|source| source.summary.clone());
                let runtime = summary.as_ref().and_then(|summary| {
                    self.resolve_runtime_address(&summary.runtime_id)
                        .configured_instance()
                        .ok()
                        .map(|runtime| runtime.name.clone())
                });
                (summary, runtime)
            };
            let updated = summary.as_ref().and_then(|s| s.updated_at_unix_ms);
            let live = live.get(&link.id).cloned();
            let finished = link.run == AgentRun::Idle;
            let streamed = live
                .as_ref()
                .is_some_and(|l| l.step.is_some() && l.total_tokens.is_some());
            let cached = self
                .agent_observations
                .finished
                .get(&link.id)
                .filter(|(at, _)| finished && *at == updated)
                .map(|(_, record)| record.clone());
            let record = match cached {
                Some(record) => record,
                None if index >= READ_LIMIT || (!finished && streamed) => AgentRecord::default(),
                None => {
                    let read_runtime = summary
                        .as_ref()
                        .map_or(snapshot.conversation.runtime_id.as_str(), |s| {
                            s.runtime_id.as_str()
                        });
                    match self.read_history(read_runtime, &link.id) {
                        Ok(mut read) => {
                            use velune_agent_runtime::transcript::{
                                TranscriptEvent, TranscriptProjection,
                            };
                            let mut projection = TranscriptProjection::default();
                            projection.apply(TranscriptEvent::ReplaceSnapshot(&read.snapshot));
                            read.snapshot.transcript_turns = projection.turns();
                            let mut record = AgentRecord::of(&read.snapshot);
                            let title = &read.snapshot.conversation.title;
                            record.title = (!matches!(
                                title,
                                crate::conversation::ConversationTitle::Untitled
                            ))
                            .then(|| title.display_text().to_owned());
                            if finished && updated.is_some() {
                                self.agent_observations
                                    .finished
                                    .insert(link.id.clone(), (updated, record.clone()));
                            }
                            record
                        }
                        // A child without a readable record shows dashes.
                        Err(_) => AgentRecord::default(),
                    }
                }
            };
            if !finished {
                self.agent_observations.finished.remove(&link.id);
            }
            let name = [link.title.as_str()]
                .into_iter()
                .chain(summary.as_ref().map(|s| s.title.display_text()))
                .find(|text| !text.trim().is_empty())
                .unwrap_or("未命名会话")
                .to_owned();
            let hint = [
                link.runtime_name.or(listed_runtime).as_deref(),
                link.direction,
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("，");
            sources.push(AgentRowSource {
                started_at_unix_ms: summary
                    .as_ref()
                    .and_then(|s| s.created_at_unix_ms)
                    .or(record.started_at_unix_ms)
                    .or_else(|| link_time(&snapshot, &link.id)),
                ended_at_unix_ms: updated.or(record.ended_at_unix_ms),
                waiting: waits.remove(&link.id).flatten(),
                link_output: link_output(&snapshot, &link.id),
                conversation_id: link.id,
                relation: link.relation,
                name,
                hint: Some(hint).filter(|hint| !hint.is_empty()),
                run: link.run,
                failed: link.failed,
                record,
                live,
            });
        }
        Ok(velune_application_api::agent_rows(conversation_id, sources))
    }
}

fn link_time(snapshot: &ConversationSnapshot, id: &str) -> Option<i64> {
    snapshot
        .messages
        .iter()
        .find(|message| links_to(message, id).is_some())
        .and_then(|message| message.timestamp_unix_ms)
}

fn link_output(snapshot: &ConversationSnapshot, id: &str) -> Option<String> {
    snapshot
        .messages
        .iter()
        .rev()
        .find_map(|message| links_to(message, id))
        .flatten()
}

/// `Some(output)` when the message has a tool block linked to `id`.
fn links_to(message: &crate::conversation::Message, id: &str) -> Option<Option<String>> {
    message.blocks.iter().find_map(|block| {
        if let Some(call) = block.agent_call() {
            return call
                .targets
                .iter()
                .find(|target| target.conversation_id == id)
                .map(|target| target.message.clone());
        }
        match block {
            MessageBlock::Tool {
                conversation_id: Some(linked),
                output,
                ..
            } if linked == id => Some(output.clone().filter(|text| !text.trim().is_empty())),
            _ => None,
        }
    })
}
