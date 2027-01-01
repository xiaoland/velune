use super::MessageAnchor;
use crate::conversation::{
    InteractionKind, MessageBlock, RuntimeInteraction, ToolAction, ToolActivity, ToolState,
    TranscriptBlockRange, TranscriptLive, TranscriptSummaryPart, TranscriptToolEdit,
    TranscriptToolGroup, TranscriptWorkStep,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Block {
    Empty,
    Content,
    Reasoning,
    Call {
        id: Option<String>,
        title: String,
        state: ToolState,
        interrupted: bool,
        activity: ToolActivity,
    },
}

pub(super) fn shared_blocks(
    source: &[MessageBlock],
    previous: Option<&Arc<[Block]>>,
) -> Arc<[Block]> {
    let next = blocks(source);
    match previous {
        Some(previous) if **previous == next => Arc::clone(previous),
        _ => next.into(),
    }
}

fn blocks(source: &[MessageBlock]) -> Vec<Block> {
    source
        .iter()
        .filter_map(|block| {
            Some(match block {
                MessageBlock::Reasoning { text } => {
                    velune_conversation::reasoning::summary(text)?;
                    Block::Reasoning
                }
                MessageBlock::Text { text } if text.trim().is_empty() => Block::Empty,
                MessageBlock::Tool {
                    tool_id,
                    title,
                    state,
                    interrupted,
                    activity,
                    conversation_id,
                    ..
                } => Block::Call {
                    id: tool_id.clone(),
                    title: short_title(title),
                    state: state.clone(),
                    interrupted: *interrupted,
                    activity: match activity {
                        Some(activity)
                            if activity.action != ToolAction::Other
                                || conversation_id.is_none() =>
                        {
                            activity.clone()
                        }
                        activity if conversation_id.is_some() => {
                            let mut activity = activity
                                .clone()
                                .unwrap_or_else(|| ToolActivity::new(ToolAction::SubAgent));
                            activity.action = ToolAction::SubAgent;
                            activity
                        }
                        _ => ToolActivity::new(ToolAction::Other),
                    },
                },
                _ => Block::Content,
            })
        })
        .collect()
}

fn short_title(title: &str) -> String {
    let line = title
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(title)
        .trim();
    let mut chars = line.chars();
    let mut short = chars.by_ref().take(90).collect::<String>();
    if chars.next().is_some() {
        short.push('…');
    }
    short
}

pub(super) fn approval_ids(interactions: &[RuntimeInteraction]) -> BTreeSet<String> {
    interactions
        .iter()
        .filter(|interaction| matches!(interaction.kind, InteractionKind::Approval { .. }))
        .filter_map(|interaction| interaction.tool_id.clone())
        .collect()
}

pub(super) type Cache = Mutex<BTreeMap<String, CachedWork>>;

pub(super) struct Input<'a> {
    pub message: &'a MessageAnchor,
    pub identity: &'a str,
    pub limit: Option<usize>,
    pub boundary: bool,
}

struct Source {
    id: String,
    work: Arc<[Block]>,
    limit: Option<usize>,
    boundary: bool,
    completed: bool,
}

#[derive(Default)]
pub(super) struct CachedWork {
    sources: Vec<Source>,
    tool_ids: BTreeSet<String>,
    approvals: BTreeSet<String>,
    awaiting_approval: bool,
    running: bool,
    replying: bool,
    steps: Vec<TranscriptWorkStep>,
    status: Vec<TranscriptSummaryPart>,
    live: Option<TranscriptLive>,
}

pub(super) struct Projected {
    pub steps: Vec<TranscriptWorkStep>,
    pub status: Vec<TranscriptSummaryPart>,
    pub live: Option<TranscriptLive>,
}

impl CachedWork {
    pub fn update<'a>(
        &mut self,
        inputs: impl Iterator<Item = Input<'a>>,
        approvals: &BTreeSet<String>,
        awaiting_approval: bool,
        running: bool,
        replying: bool,
    ) -> Projected {
        let inputs = inputs.collect::<Vec<_>>();
        let sources_match = self.sources.len() == inputs.len()
            && self.sources.iter().zip(&inputs).all(|(old, new)| {
                old.id == new.message.id
                    && old.limit == new.limit
                    && old.boundary == new.boundary
                    && old.completed == new.message.completed
                    && Arc::ptr_eq(&old.work, &new.message.work)
            });
        if !sources_match {
            self.sources = inputs
                .iter()
                .map(|input| Source {
                    id: input.message.id.clone(),
                    work: Arc::clone(&input.message.work),
                    limit: input.limit,
                    boundary: input.boundary,
                    completed: input.message.completed,
                })
                .collect();
            self.tool_ids = inputs
                .iter()
                .flat_map(|input| input.message.work.iter())
                .filter_map(|block| {
                    if let Block::Call { id, .. } = block {
                        id.clone()
                    } else {
                        None
                    }
                })
                .collect();
        }
        let approvals = approvals
            .iter()
            .filter(|id| self.tool_ids.contains(*id))
            .cloned()
            .collect();
        if !sources_match
            || self.running != running
            || self.replying != replying
            || self.awaiting_approval != awaiting_approval
            || self.approvals != approvals
        {
            let previous = self
                .steps
                .iter()
                .flat_map(|step| match step {
                    TranscriptWorkStep::ToolGroup { group } => group
                        .calls
                        .iter()
                        .map(|call| (call.id.clone(), group.id.clone()))
                        .collect::<Vec<_>>(),
                    _ => Vec::new(),
                })
                .collect();
            (self.steps, self.status, self.live) = project(
                inputs,
                &approvals,
                awaiting_approval,
                running,
                replying,
                &previous,
            );
            self.running = running;
            self.replying = replying;
            self.approvals = approvals;
            self.awaiting_approval = awaiting_approval;
        }
        Projected {
            steps: self.steps.clone(),
            status: self.status.clone(),
            live: self.live.clone(),
        }
    }
}

struct Batch<'a> {
    calls: Vec<(TranscriptBlockRange, &'a Block)>,
}

impl Batch<'_> {
    fn finish(
        self,
        approvals: &BTreeSet<String>,
        running: bool,
        previous: &BTreeMap<String, String>,
        available: &BTreeSet<String>,
        reserved: &mut BTreeSet<String>,
    ) -> TranscriptToolGroup {
        let contains_anchor = |group_id: &str| {
            let anchor = group_id.trim_start_matches("tools:");
            self.calls.iter().any(|(call, _)| call.id == anchor)
        };
        let fallback = format!("tools:{}", self.calls[0].0.id);
        let mut candidates = self
            .calls
            .iter()
            .filter_map(|(call, _)| previous.get(&call.id))
            .collect::<BTreeSet<_>>();
        candidates.retain(|id| !reserved.contains(*id));
        let id = candidates
            .iter()
            .find(|id| contains_anchor(id))
            .or_else(|| {
                candidates
                    .iter()
                    .find(|id| !available.contains(id.trim_start_matches("tools:")))
            })
            .map(|id| (*id).clone())
            .unwrap_or(fallback);
        reserved.insert(id.clone());
        let mut group = TranscriptToolGroup {
            id,
            calls: Vec::with_capacity(self.calls.len()),
            summary: Vec::new(),
            active_title: None,
            active_call_ids: Vec::new(),
            failed: 0,
            declined: 0,
            waiting_approval: 0,
            interrupted: 0,
            edits: Vec::new(),
        };
        let mut counts = [0; 7];
        let mut reads = BTreeSet::new();
        let mut edits = BTreeSet::new();
        let mut first_edit = None;
        let mut active = None;
        let mut pending = None;
        let mut approval = None;

        for (range, block) in self.calls {
            let Block::Call {
                id,
                title,
                state,
                interrupted,
                activity,
            } = block
            else {
                unreachable!("batch entries are tool calls")
            };
            if *interrupted {
                group.interrupted += 1;
            } else if activity.declined {
                group.declined += 1;
            } else if id.as_ref().is_some_and(|id| approvals.contains(id)) {
                group.waiting_approval += 1;
                approval = Some(title);
            } else {
                match state {
                    ToolState::Failed => group.failed += 1,
                    ToolState::Running if running => {
                        active = Some(title);
                        group.active_call_ids.push(range.id.clone());
                    }
                    ToolState::Pending if running => pending = Some(title),
                    ToolState::Completed => match activity.action {
                        ToolAction::Read if !activity.paths.is_empty() => {
                            reads.extend(activity.paths.iter().map(|path| lexical_path(path)))
                        }
                        ToolAction::Edit if !activity.paths.is_empty() => {
                            first_edit = first_edit.or_else(|| activity.paths.first());
                            edits.extend(activity.paths.iter().map(|path| lexical_path(path)));
                        }
                        action => counts[action_index(action)] += 1,
                    },
                    _ => {}
                }
            }
            if !activity.declined
                && !*interrupted
                && activity.action == ToolAction::Edit
                && matches!(state, ToolState::Completed | ToolState::Failed)
                && (!activity.paths.is_empty() || activity.has_diff)
            {
                group.edits.push(TranscriptToolEdit {
                    call: range.clone(),
                    paths: activity.paths.clone(),
                    has_diff: activity.has_diff,
                });
            }
            group.calls.push(range);
        }

        let [read, search, list, command, edit, sub_agent, other] = counts;
        let parts = [
            counted("读取 1 个文件", "读取 {value} 个文件", reads.len()),
            counted("读取 1 次", "读取 {value} 次", read),
            counted("搜索 1 次", "搜索 {value} 次", search),
            counted("列出目录 1 次", "列出目录 {value} 次", list),
            counted("运行 1 条命令", "运行 {value} 条命令", command),
            counted("编辑 1 个文件", "编辑 {value} 个文件", edits.len()),
            counted("编辑 1 次", "编辑 {value} 次", edit),
            counted("调用子代理 1 次", "调用子代理 {value} 次", sub_agent),
            counted("调用工具 1 次", "调用工具 {value} 次", other),
        ];
        group.summary.extend(status(
            group.failed,
            group.declined,
            group.waiting_approval,
            group.interrupted,
        ));
        let title = approval.or(active).or(pending);
        group.active_title = title.cloned();
        if let Some(title) = title {
            let part = if approval.is_some() {
                TranscriptSummaryPart::new("待批准：{value}", [title.clone()])
            } else if let Some(title) = active {
                TranscriptSummaryPart::new("正在运行：{value}", [title.clone()])
            } else {
                TranscriptSummaryPart::new("等待执行：{value}", [title.clone()])
            };
            group.summary.push(part);
            group.summary.extend(counted(
                "1 项正在运行",
                "{value} 项正在运行",
                if group.active_call_ids.len() > 1 {
                    group.active_call_ids.len()
                } else {
                    0
                },
            ));
        }
        group.summary.extend(parts.into_iter().flatten());
        if let Some(path) = first_edit {
            let name = Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(path);
            group
                .summary
                .push(TranscriptSummaryPart::new("变更：{value}", [name.into()]));
            group.summary.extend(counted(
                "另有 1 个文件",
                "另有 {value} 个文件",
                edits.len() - 1,
            ));
        }
        if group.summary.is_empty() {
            group
                .summary
                .push(TranscriptSummaryPart::new("工具调用", []));
        }
        group
    }
}

fn lexical_path(path: &str) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir
                if normalized
                    .components()
                    .next_back()
                    .is_some_and(|last| matches!(last, Component::Normal(_))) =>
            {
                normalized.pop();
            }
            Component::ParentDir if normalized.has_root() => {}
            component => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

fn action_index(action: ToolAction) -> usize {
    match action {
        ToolAction::Read => 0,
        ToolAction::Search => 1,
        ToolAction::List => 2,
        ToolAction::Command => 3,
        ToolAction::Edit => 4,
        ToolAction::SubAgent => 5,
        ToolAction::Other => 6,
    }
}

fn counted(single: &str, plural: &str, count: usize) -> Option<TranscriptSummaryPart> {
    match count {
        0 => None,
        1 => Some(TranscriptSummaryPart::new(single, [])),
        _ => Some(TranscriptSummaryPart::new(plural, [count.to_string()])),
    }
}

fn status(
    failed: u32,
    declined: u32,
    approval: u32,
    interrupted: u32,
) -> impl Iterator<Item = TranscriptSummaryPart> {
    [
        counted("1 次失败", "{value} 次失败", failed as usize),
        counted("1 次被拒绝", "{value} 次被拒绝", declined as usize),
        counted("1 项待批准", "{value} 项待批准", approval as usize),
        counted("1 次中断", "{value} 次中断", interrupted as usize),
    ]
    .into_iter()
    .flatten()
}

fn project<'a>(
    messages: impl IntoIterator<Item = Input<'a>>,
    approvals: &BTreeSet<String>,
    awaiting_approval: bool,
    running: bool,
    replying: bool,
    previous: &BTreeMap<String, String>,
) -> (
    Vec<TranscriptWorkStep>,
    Vec<TranscriptSummaryPart>,
    Option<TranscriptLive>,
) {
    let mut tail_reasoning = false;
    let mut steps = Vec::new();
    let mut slots = Vec::<Batch>::new();
    let mut pending_batch: Option<usize> = None;
    let mut calls = BTreeMap::<&str, (usize, usize)>::new();
    for Input {
        message,
        identity,
        limit,
        boundary,
    } in messages
    {
        if boundary {
            pending_batch = None;
        }
        let mut content: Option<TranscriptBlockRange> = None;
        for (index, block) in message
            .work
            .iter()
            .take(limit.unwrap_or(usize::MAX))
            .enumerate()
        {
            let range = || TranscriptBlockRange {
                id: format!("{identity}:block:{index}"),
                message_id: message.id.clone(),
                start: index as u32,
                end: index as u32 + 1,
            };
            match block {
                Block::Empty => {}
                Block::Content | Block::Reasoning => {
                    tail_reasoning = matches!(block, Block::Reasoning) && !message.completed;
                    pending_batch = None;
                    if let Some(content) = &mut content {
                        content.end = index as u32 + 1;
                    } else {
                        content = Some(range());
                    }
                }
                Block::Call { id, .. } => {
                    if let Some(id) = id.as_deref()
                        && let Some(&(batch, at)) = calls.get(id)
                    {
                        if let Block::Call { activity, .. } = block
                            && activity.action != ToolAction::Other
                        {
                            slots[batch].calls[at].1 = block;
                        }
                        continue;
                    }
                    tail_reasoning = false;
                    if let Some(range) = content.take() {
                        steps.push(Ok(range));
                    }
                    let batch = *pending_batch.get_or_insert_with(|| {
                        let slot = slots.len();
                        steps.push(Err(slot));
                        slots.push(Batch { calls: Vec::new() });
                        slot
                    });
                    if let Some(id) = id {
                        calls.insert(id, (batch, slots[batch].calls.len()));
                    }
                    slots[batch].calls.push((range(), block));
                }
            }
        }
        if let Some(range) = content {
            steps.push(Ok(range));
        }
    }
    let available = slots
        .iter()
        .flat_map(|batch| batch.calls.iter().map(|(call, _)| call.id.clone()))
        .collect();
    let mut reserved = BTreeSet::new();
    let mut groups = slots
        .into_iter()
        .map(|batch| batch.finish(approvals, running, previous, &available, &mut reserved));
    let mut totals = [0; 4];
    let work: Vec<TranscriptWorkStep> = steps
        .into_iter()
        .map(|step| match step {
            Ok(range) => TranscriptWorkStep::Blocks { range },
            Err(_) => {
                let group = groups.next().expect("one group per recorded slot");
                totals[0] += group.failed;
                totals[1] += group.declined;
                totals[2] += group.waiting_approval;
                totals[3] += group.interrupted;
                TranscriptWorkStep::ToolGroup { group }
            }
        })
        .collect();
    let live = if !running {
        None
    } else if work.iter().any(|step| {
        matches!(step, TranscriptWorkStep::ToolGroup { group }
            if !group.active_call_ids.is_empty())
    }) {
        Some(TranscriptLive::ToolCalls)
    } else if awaiting_approval || totals[2] > 0 {
        Some(TranscriptLive::Approval)
    } else if work.iter().any(|step| {
        matches!(step, TranscriptWorkStep::ToolGroup { group } if group.active_title.is_some())
    }) {
        Some(TranscriptLive::ToolCalls)
    } else if replying {
        None
    } else {
        match work.last() {
            Some(TranscriptWorkStep::Blocks { range }) if tail_reasoning => {
                Some(TranscriptLive::Step {
                    id: range.id.clone(),
                })
            }
            _ => Some(TranscriptLive::Awaiting),
        }
    };
    (
        work,
        status(totals[0], totals[1], totals[2], totals[3]).collect(),
        live,
    )
}
