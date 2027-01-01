//! One projection of a conversation's sub-agents and collaborators, shared by
//! Mac, iPad and Android. Rust decides order, wording and number formats;
//! clients lay rows out and only tick the elapsed clock of active rows.
use serde::{Deserialize, Serialize};
use velune_conversation::{
    ConversationSnapshot, InteractionKind, MessageBlock, MessageRole, SubAgentLive, ToolAction,
    ToolActivity, TurnOutcome,
};

/// What a row shows when the runtime reported nothing. Never an estimate.
const UNKNOWN: &str = "—";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum AgentStatus {
    Waiting,
    Running,
    Completed,
    Failed,
    Cancelled,
    Unknown,
}

impl AgentStatus {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Waiting | Self::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum AgentRelation {
    SubAgent,
    Collaborator,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AgentRow {
    /// The child conversation a row opens.
    pub conversation_id: String,
    pub relation: AgentRelation,
    pub name: String,
    pub status: AgentStatus,
    /// The second line: what it waits for, its latest step, its failure or
    /// the first sentence of its result.
    pub detail: String,
    /// Tooltip text, such as the runtime and who contacted whom.
    pub hint: Option<String>,
    /// Active rows are timed from here by the client clock.
    pub started_at_unix_ms: Option<i64>,
    /// Total time of a finished agent.
    pub duration_label: Option<String>,
    /// One total such as "31k", or "—".
    pub tokens_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AgentRows {
    pub conversation_id: String,
    /// "1 个等你，3 个运行"; empty when nothing is active.
    pub summary: String,
    /// Waiting first, then running (longest first), then finished (newest first).
    pub rows: Vec<AgentRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRun {
    Running,
    Waiting,
    Idle,
}

/// What an agent's own recorded transcript says, small enough to cache.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentRecord {
    /// The transcript's own title, such as a sub-agent's launch description.
    pub title: Option<String>,
    pub step: Option<String>,
    pub context_tokens: Option<u64>,
    /// Input plus output summed over the recorded turns.
    pub spent_tokens: Option<u64>,
    pub outcome: Option<TurnOutcome>,
    pub last_reply: Option<String>,
    pub failure: Option<String>,
    pub started_at_unix_ms: Option<i64>,
    pub ended_at_unix_ms: Option<i64>,
}

impl AgentRecord {
    pub fn of(snapshot: &ConversationSnapshot) -> Self {
        let messages = &snapshot.messages;
        let latest = snapshot.executions.latest_work();
        let members = latest.map(|record| {
            record
                .message_ids
                .iter()
                .collect::<std::collections::HashSet<_>>()
        });
        // Runtimes without execution records still have a user-input boundary.
        let recent = messages
            .iter()
            .rev()
            .take_while(|m| m.role != MessageRole::User)
            .filter(|m| members.as_ref().is_none_or(|ids| ids.contains(&m.id)));
        let usages = || messages.iter().filter_map(|m| m.turn_usage.as_ref());
        let outcome = latest.and_then(|record| record.outcome);
        let reply = snapshot
            .transcript_turns
            .last()
            .and_then(|turn| turn.last_reply());
        let last_reply = recent
            .clone()
            .find(|message| {
                message.completed
                    && if let Some(reply) = reply {
                        message.id == reply.message_id
                    } else {
                        // Some child histories begin directly with assistant output.
                        snapshot.transcript_turns.is_empty() && message.can_be_reply()
                    }
            })
            .and_then(|message| {
                // The projected range uses display indices; raw blocks can include hidden reasoning.
                message.blocks.iter().rev().find_map(|block| match block {
                    MessageBlock::Text { text } if !text.trim().is_empty() => Some(text.clone()),
                    _ => None,
                })
            });
        let failure = recent.clone().next().and_then(|message| {
            message.blocks.iter().find_map(|block| match block {
                MessageBlock::RuntimeFailure { detail, .. } => Some(detail.clone()),
                _ => None,
            })
        });
        Self {
            title: None,
            step: recent
                .flat_map(|m| m.blocks.iter().rev())
                .find_map(step_label),
            context_tokens: messages
                .iter()
                .rev()
                .find_map(|m| m.turn_usage.as_ref()?.context_tokens),
            spent_tokens: usages()
                .flat_map(|usage| [usage.input_tokens, usage.output_tokens])
                .flatten()
                .reduce(u64::saturating_add),
            outcome: outcome.or_else(|| {
                (latest.is_none() && failure.is_none() && last_reply.is_some())
                    .then_some(TurnOutcome::Completed)
            }),
            last_reply,
            failure,
            started_at_unix_ms: messages.iter().find_map(|m| m.timestamp_unix_ms),
            ended_at_unix_ms: messages.iter().rev().find_map(|m| m.timestamp_unix_ms),
        }
    }
}

/// Facts the host holds about one linked conversation.
#[derive(Debug, Clone)]
pub struct AgentRowSource {
    pub conversation_id: String,
    pub relation: AgentRelation,
    pub name: String,
    pub hint: Option<String>,
    pub run: AgentRun,
    pub failed: bool,
    pub started_at_unix_ms: Option<i64>,
    pub ended_at_unix_ms: Option<i64>,
    pub record: AgentRecord,
    /// Fresher than the record while the parent's runtime is connected.
    pub live: Option<SubAgentLive>,
    /// The interaction a waiting agent is blocked on.
    pub waiting: Option<InteractionKind>,
    /// The parent's own tool result for this agent, when it has one.
    pub link_output: Option<String>,
}

pub fn agent_rows(conversation_id: &str, mut sources: Vec<AgentRowSource>) -> AgentRows {
    sources.sort_by_key(|source| match status(source) {
        AgentStatus::Waiting => (0, source.started_at_unix_ms.unwrap_or(i64::MAX)),
        AgentStatus::Running => (1, source.started_at_unix_ms.unwrap_or(i64::MAX)),
        _ => (2, -source.ended_at_unix_ms.unwrap_or(0)),
    });
    let rows: Vec<AgentRow> = sources.into_iter().map(row).collect();
    let count = |wanted| rows.iter().filter(|row| row.status == wanted).count();
    let summary = [
        (count(AgentStatus::Waiting), "个等你"),
        (count(AgentStatus::Running), "个运行"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, unit)| format!("{count} {unit}"))
    .collect::<Vec<_>>()
    .join("，");
    AgentRows {
        conversation_id: conversation_id.to_owned(),
        summary,
        rows,
    }
}

fn status(source: &AgentRowSource) -> AgentStatus {
    let live_waiting = source.live.as_ref().is_some_and(|l| l.waiting.is_some());
    match source.run {
        _ if live_waiting || source.waiting.is_some() => AgentStatus::Waiting,
        AgentRun::Waiting => AgentStatus::Waiting,
        AgentRun::Running => AgentStatus::Running,
        AgentRun::Idle => match source.record.outcome {
            Some(TurnOutcome::Cancelled) => AgentStatus::Cancelled,
            Some(TurnOutcome::Failed) => AgentStatus::Failed,
            _ if source.failed => AgentStatus::Failed,
            Some(TurnOutcome::Completed) => AgentStatus::Completed,
            None if source.record.failure.is_some() => AgentStatus::Failed,
            None => AgentStatus::Unknown,
        },
    }
}

fn row(source: AgentRowSource) -> AgentRow {
    let status = status(&source);
    let live = source.live.as_ref();
    let detail = match status {
        AgentStatus::Waiting => waiting_label(
            live.and_then(|l| l.waiting.as_ref())
                .or(source.waiting.as_ref()),
        ),
        AgentStatus::Running => live
            .and_then(|l| l.step.as_ref())
            .and_then(step_label)
            .or_else(|| source.record.step.clone())
            .unwrap_or_else(|| UNKNOWN.to_owned()),
        AgentStatus::Cancelled => "已停止".to_owned(),
        AgentStatus::Unknown => "状态未知".to_owned(),
        AgentStatus::Completed => source
            .record
            .last_reply
            .as_deref()
            .or(source.link_output.as_deref())
            .and_then(first_sentence)
            .unwrap_or_else(|| UNKNOWN.to_owned()),
        AgentStatus::Failed => source
            .record
            .failure
            .as_deref()
            .or(source.link_output.as_deref())
            .and_then(first_sentence)
            .map_or_else(|| "失败".to_owned(), |reason| format!("失败：{reason}")),
    };
    // A sub-agent is one turn, so its latest context is the total its runtime
    // reports while it streams; a collaborator has many turns to add up.
    let recorded = match source.relation {
        AgentRelation::SubAgent => source.record.context_tokens.or(source.record.spent_tokens),
        AgentRelation::Collaborator => source.record.spent_tokens,
    };
    let tokens = live.and_then(|l| l.total_tokens).or(recorded);
    let started = source
        .started_at_unix_ms
        .or_else(|| live.and_then(|l| l.started_at_unix_ms));
    let duration = started
        .zip(source.ended_at_unix_ms)
        .filter(|_| !status.is_active())
        .and_then(|(start, end)| u64::try_from(end.saturating_sub(start)).ok())
        .map(duration_label);
    AgentRow {
        conversation_id: source.conversation_id,
        relation: source.relation,
        name: live
            .and_then(|l| l.title.clone())
            .or_else(|| match source.relation {
                // The parent's link only numbers its agents.
                AgentRelation::SubAgent => source.record.title.clone(),
                AgentRelation::Collaborator => None,
            })
            .filter(|title| !title.trim().is_empty())
            .unwrap_or(source.name),
        status,
        detail,
        hint: source.hint,
        started_at_unix_ms: started,
        duration_label: duration,
        tokens_label: tokens.map_or_else(|| UNKNOWN.to_owned(), crate::compact_tokens),
    }
}

fn waiting_label(kind: Option<&InteractionKind>) -> String {
    match kind {
        Some(InteractionKind::Approval { title, detail, .. }) => {
            let command = serde_json::from_str::<serde_json::Value>(detail)
                .ok()
                .and_then(|input| input["command"].as_str().map(one_line));
            match command {
                Some(command) => format!("等你批准：运行 {command}"),
                None => format!("等你批准：{}", one_line(title)),
            }
        }
        Some(
            InteractionKind::UserInput { questions }
            | InteractionKind::AsyncUserInput { questions, .. },
        ) => questions.first().map_or_else(
            || "等你回答".to_owned(),
            |question| format!("等你回答：{}", one_line(&question.text)),
        ),
        None => "等你处理".to_owned(),
    }
}

/// One tool call or thought worded as a step.
fn step_label(block: &MessageBlock) -> Option<String> {
    match block {
        MessageBlock::Reasoning { text } => {
            first_sentence(text).map(|text| format!("思考：{text}"))
        }
        // A runtime's own description of what it is doing.
        MessageBlock::Notice { text } => Some(one_line(text)).filter(|text| !text.is_empty()),
        MessageBlock::Tool {
            title, activity, ..
        } if !title.trim().is_empty() && title != "工具结果" && title != "任务通知" => {
            let activity = activity
                .clone()
                .unwrap_or_else(|| ToolActivity::named(title, &serde_json::Value::Null));
            let title = one_line(title);
            let file = activity
                .paths
                .first()
                .map(|path| path.rsplit('/').next().unwrap_or(path));
            Some(match (activity.action, file) {
                (ToolAction::Read, Some(file)) => format!("读取 {file}"),
                (ToolAction::Edit, Some(file)) => format!("编辑 {file}"),
                (ToolAction::Command, _) => format!("运行 {title}"),
                _ => format!("使用 {title}"),
            })
        }
        _ => None,
    }
}

fn first_sentence(text: &str) -> Option<String> {
    let line = text
        .lines()
        .map(|line| line.trim_start_matches(['#', '>', '-', '*', ' ']).trim())
        .find(|line| !line.is_empty())?;
    let end = line
        .char_indices()
        .find(|(at, c)| {
            matches!(c, '。' | '！' | '？') || (*c == '.' && line[at + 1..].starts_with(' '))
        })
        .map_or(line.len(), |(at, _)| at);
    Some(one_line(&line[..end].replace("**", "").replace('`', ""))).filter(|s| !s.is_empty())
}

fn one_line(text: &str) -> String {
    const LIMIT: usize = 160;
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.chars().count() <= LIMIT {
        return joined;
    }
    let mut short: String = joined.chars().take(LIMIT).collect();
    short.push('…');
    short
}

/// "4:12", "1:02:05". Also used by clients for the clock of active rows.
pub fn duration_label(millis: u64) -> String {
    let seconds = millis / 1_000;
    let (hours, minutes, seconds) = (seconds / 3_600, seconds % 3_600 / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests;
