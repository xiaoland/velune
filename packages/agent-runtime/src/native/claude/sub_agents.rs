//! What each Claude sub-agent is doing right now, from the parent's stream:
//! task records carry the totals, and records with `parent_tool_use_id` are
//! the agent's own messages.
use super::*;
use crate::conversation::{SubAgentLive, ToolActivity};
use std::collections::BTreeMap;
use std::collections::BTreeSet;

#[derive(Default)]
pub(in crate::native) struct AgentFeed {
    /// Current launching tool call to child conversation, never to a prior run.
    tools: BTreeMap<String, String>,
    agents: BTreeMap<String, Progress>,
}

#[derive(Default)]
struct Progress {
    parent: Option<String>,
    title: Option<String>,
    started_at_unix_ms: Option<i64>,
    step: Option<MessageBlock>,
    total_tokens: Option<u64>,
    /// Its own messages were seen, which are more exact than task summaries.
    streamed: bool,
}

impl AgentFeed {
    fn accepts_parent(&self, child: &str, parent: &str) -> bool {
        let mut next = Some(parent);
        while let Some(id) = next {
            if id == child {
                return false;
            }
            next = self.agents.get(id).and_then(|p| p.parent.as_deref());
        }
        true
    }
}

impl NativeSession {
    pub(in crate::native) fn claude_agent_conversation(&self, agent: &str) -> Option<String> {
        if agent.is_empty()
            || !agent
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return None;
        }
        let runtime_id = &self.snapshot.as_ref()?.conversation.runtime_id;
        Some(format!(
            "{runtime_id}:{}/agent-{agent}",
            self.native_id.as_deref()?
        ))
    }

    /// Called only for records accepted by the background task's run tracker.
    pub(in crate::native) fn claude_observe_agent_task(
        &mut self,
        id: &str,
        record: &Value,
        new_run: bool,
    ) {
        let parent = record["parent_task_id"]
            .as_str()
            .and_then(|task| self.claude_agent_conversation(task))
            .filter(|parent| self.claude.agent_feed.accepts_parent(id, parent));
        let feed = &mut self.claude.agent_feed;
        let progress = feed.agents.entry(id.into()).or_default();
        if new_run {
            feed.tools.retain(|_, child| child != id);
            *progress = Progress {
                title: progress.title.take(),
                ..Progress::default()
            };
        }
        if parent.is_some() {
            progress.parent = parent;
        }
        if let Some(tool) = record["tool_use_id"].as_str() {
            feed.tools.insert(tool.into(), id.into());
        }
        if record["subtype"] == "task_started" {
            if let Some(title) = record["description"].as_str().filter(|s| !s.is_empty()) {
                progress.title = Some(title.into());
            }
            progress.started_at_unix_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok());
        }
        if let Some(total) = record["usage"]["total_tokens"].as_u64() {
            progress.total_tokens = Some(total);
        }
        if record["subtype"] == "task_progress"
            && !progress.streamed
            && let Some(text) = record["description"].as_str()
        {
            progress.step = Some(MessageBlock::Notice { text: text.into() });
        }
    }

    pub(super) fn claude_observe_child_message(&mut self, tool: &str, record: &Value) {
        let feed = &mut self.claude.agent_feed;
        if let Some(id) = feed.tools.get(tool)
            && let Some(progress) = feed.agents.get_mut(id)
            && let Some(step) = record["message"]["content"]
                .as_array()
                .and_then(|blocks| blocks.iter().rev().find_map(step_block))
        {
            progress.step = Some(step);
            progress.streamed = true;
        }
    }

    pub(in crate::native) fn claude_agent_parent(&self, id: &str) -> Option<String> {
        self.claude
            .agent_feed
            .agents
            .get(id)?
            .parent
            .as_ref()
            .filter(|parent| self.sub_agents.contains(*parent))
            .cloned()
    }

    pub fn sub_agent_live(&self) -> Vec<SubAgentLive> {
        if self.failed || self.process_ended {
            return Vec::new();
        }
        let pending = self
            .snapshot
            .as_ref()
            .map_or(&[][..], |s| s.pending_interactions.as_slice());
        let asking = pending
            .iter()
            .filter_map(|request| {
                let source = request.source.as_ref().filter(|source| source.sub_agent)?;
                Some((source.conversation_id.as_str(), &request.kind))
            })
            .collect::<BTreeMap<_, _>>();
        let tasks: BTreeSet<&str> = self
            .claude
            .agent_feed
            .agents
            .keys()
            .map(String::as_str)
            .chain(asking.keys().copied())
            .collect();
        tasks
            .into_iter()
            .filter(|id| self.sub_agents.contains(*id))
            .map(|id| {
                let progress = self.claude.agent_feed.agents.get(id);
                SubAgentLive {
                    conversation_id: id.to_owned(),
                    parent_conversation_id: self.claude_agent_parent(id),
                    title: progress.and_then(|p| p.title.clone()),
                    started_at_unix_ms: progress.and_then(|p| p.started_at_unix_ms),
                    step: progress.and_then(|p| p.step.clone()),
                    total_tokens: progress.and_then(|p| p.total_tokens),
                    waiting: asking.get(id).map(|kind| (*kind).clone()),
                }
            })
            .collect()
    }
}

fn step_block(block: &Value) -> Option<MessageBlock> {
    match block["type"].as_str()? {
        "thinking" => Some(MessageBlock::Reasoning {
            text: block["thinking"].as_str().filter(|t| !t.is_empty())?.into(),
        }),
        "tool_use" => {
            let name = block["name"].as_str()?;
            Some(MessageBlock::Tool {
                tool_id: None,
                title: ToolActivity::command_title(name, &block["input"]).into(),
                state: ToolState::Running,
                activity: Some(ToolActivity::named(name, &block["input"])),
                interrupted: false,
                output: None,
                conversation_id: None,
            })
        }
        _ => None,
    }
}
