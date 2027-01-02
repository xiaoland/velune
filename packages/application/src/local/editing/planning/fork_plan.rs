use super::*;
use std::collections::HashMap;
use velune_conversation::ExecutionEnd;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ResultEnd {
    Codex(Option<String>),
    Claude(Option<String>),
    Pi {
        entry: Option<String>,
        through: Option<String>,
    },
    Visible,
}

#[derive(Clone, Debug)]
pub(super) struct ForkResult {
    pub(super) end: ResultEnd,
    native_copy_allowed: bool,
    last_visible: Option<String>,
}

impl ResultEnd {
    fn native_copy(&self) -> bool {
        matches!(
            self,
            Self::Codex(Some(_))
                | Self::Claude(Some(_))
                | Self::Pi {
                    entry: Some(_),
                    through: Some(_)
                }
        )
    }

    fn anchor(&self) -> Option<&str> {
        match self {
            Self::Codex(turn) => turn.as_deref(),
            Self::Claude(through) | Self::Pi { through, .. } => through.as_deref(),
            Self::Visible => None,
        }
    }
}

struct ResultBoundaries<'a> {
    snapshot: &'a ConversationSnapshot,
    ends: HashMap<&'a str, ExecutionEnd<'a>>,
    codex: CodexForkPoints<'a>,
}

impl<'a> ResultBoundaries<'a> {
    fn new(snapshot: &'a ConversationSnapshot) -> Self {
        Self {
            snapshot,
            ends: snapshot.execution_ends(),
            codex: CodexForkPoints::new(snapshot),
        }
    }

    fn result(&self, id: &str, native_id: &str, kind: RuntimeKind) -> Option<ResultEnd> {
        match kind {
            RuntimeKind::Codex166 => self
                .ends
                .get(id)
                .filter(|end| end.record.outcome.is_some())
                .map(|_| ResultEnd::Codex(self.codex.through(id).map(str::to_owned))),
            RuntimeKind::ClaudeCode => self
                .ends
                .get(id)
                .map(|end| ResultEnd::Claude(end.record.replay_through.clone())),
            RuntimeKind::Pi => self.ends.get(id).map(|end| ResultEnd::Pi {
                entry: pi_entry(native_id).map(str::to_owned),
                through: end.record.replay_through.clone(),
            }),
            _ => Some(ResultEnd::Visible),
        }
    }

    fn sealed_boundary(
        &self,
        id: &str,
        index: usize,
        kind: RuntimeKind,
        result: &ResultEnd,
    ) -> bool {
        let Some(selected) = self
            .snapshot
            .messages
            .iter()
            .position(|message| message.id == id)
        else {
            return false;
        };
        if self.snapshot.messages[selected + 1..]
            .iter()
            .any(|message| {
                message.role == MessageRole::User
                    && segment_message_id(&message.id, index + 1)
                        .is_some_and(|(segment, _)| segment == index)
            })
        {
            return true;
        }
        let Some(end) = self.ends.get(id) else {
            return false;
        };
        let last = &self.snapshot.messages[end.last_visible].id;
        let Some((_, native)) = segment_message_id(last, index + 1) else {
            return false;
        };
        let last = if kind == RuntimeKind::Pi {
            pi_entry(native)
        } else {
            Some(native)
        };
        matches!(kind, RuntimeKind::ClaudeCode | RuntimeKind::Pi)
            && last.is_some()
            && result.anchor() == last
    }
}

fn sealed_boundary_unavailable() -> RuntimeError {
    crate::Failure::new(
        crate::FailureClass::Unsupported,
        "无法确认封存会话在此轮结束时的原生边界，未创建分叉。",
    )
    .with_code("fork_sealed_boundary_unavailable")
    .into()
}

fn cohub_boundary(message: &Message) -> Option<&str> {
    let turn = message.id.strip_prefix("cohub-user:")?;
    (message.role == MessageRole::User
        && message.branch_point.as_deref() == Some(turn)
        && message.completed)
        .then_some(turn)
}

pub(in crate::local::editing) struct ForkPlanning<'a> {
    core: &'a CoreRuntime,
    boundaries: ResultBoundaries<'a>,
    users: HashMap<&'a str, &'a Message>,
    turns: std::collections::HashSet<&'a str>,
    after_gap: std::collections::HashSet<&'a str>,
}

impl<'a> ForkPlanning<'a> {
    pub(in crate::local::editing) fn new(
        core: &'a CoreRuntime,
        snapshot: &'a ConversationSnapshot,
    ) -> Self {
        let after_gap = snapshot
            .messages
            .iter()
            .skip_while(|message| !continuation::is_segment_gap(message))
            .filter(|message| message.role == MessageRole::User)
            .map(|message| message.id.as_str())
            .collect();
        Self {
            core,
            after_gap,
            boundaries: ResultBoundaries::new(snapshot),
            users: snapshot
                .messages
                .iter()
                .filter(|message| message.role == MessageRole::User)
                .map(|message| (message.id.as_str(), message))
                .collect(),
            turns: snapshot
                .transcript_turns
                .iter()
                .filter(|turn| !turn.is_running)
                .map(|turn| turn.user_message_id.as_str())
                .collect(),
        }
    }

    pub(in crate::local::editing) fn operation(
        &self,
        message_id: &str,
        requested_runtime: Option<&str>,
        older_cohub: bool,
    ) -> HistoryOperationPlan {
        use HistoryOperationPlan::*;
        let unavailable = || Unavailable(RuntimeError::invalid("会话当前不能分叉").into());
        let snapshot = self.boundaries.snapshot;
        if snapshot.conversation.parent_conversation_id.is_some()
            || self.core.check_handoff_input(snapshot).is_err()
            || self.after_gap.contains(message_id)
        {
            return unavailable();
        }
        let link = self.core.link_of(&snapshot.conversation.id);
        let runtime_id = requested_runtime.unwrap_or(&snapshot.context_runtime_id);
        let Ok(runtime) = self
            .core
            .resolve_runtime_address(runtime_id)
            .configured_instance()
        else {
            return unavailable();
        };
        if !self.core.runtime_execution_enabled(runtime) {
            return unavailable();
        }
        let (index, id, source_conversation, source_runtime, kind, native_source, sealed) =
            if let Some(link) = link {
                let Some((index, id)) = segment_message_id(message_id, link.segments.len()) else {
                    return unavailable();
                };
                let segment = &link.segments[index];
                if !link.segments.iter().take(index + 1).all(|segment| {
                    !segment.deleted
                        && self
                            .core
                            .resolve_runtime_address(&segment.runtime_instance_id)
                            .configured_instance()
                            .is_ok_and(|runtime| self.core.runtime_execution_enabled(runtime))
                }) {
                    return unavailable();
                }
                (
                    index,
                    id,
                    &segment.native_conversation_id,
                    &segment.runtime_instance_id,
                    segment.runtime_type_id,
                    index + 1 == link.segments.len()
                        && segment.cutoff.is_none()
                        && segment.handoff.is_none(),
                    segment.cutoff.is_some(),
                )
            } else {
                let Ok(source) = self
                    .core
                    .resolve_runtime_address(&snapshot.conversation.runtime_id)
                    .configured_instance()
                else {
                    return unavailable();
                };
                if !self.core.runtime_execution_enabled(source) {
                    return unavailable();
                }
                (
                    0,
                    message_id,
                    &snapshot.conversation.id,
                    &snapshot.conversation.runtime_id,
                    source.type_id,
                    true,
                    false,
                )
            };
        let mut target = HistoryTarget {
            operation: HistoryOperation::Fork,
            runtime_id: runtime_id.into(),
            source_conversation_id: source_conversation.clone(),
            source_runtime_id: source_runtime.clone(),
            segment_index: index,
            native_message_ids: vec![id.into()],
            result: None,
        };
        if kind == RuntimeKind::Cohub {
            if link.is_some()
                || runtime_id != source_runtime
                || snapshot.context_runtime_id != snapshot.conversation.runtime_id
            {
                return unavailable();
            }
            return match self
                .users
                .get(message_id)
                .and_then(|message| cohub_boundary(message))
            {
                Some(turn) => Native(NativeHistoryPoint {
                    target,
                    boundary: NativeBoundary::Cohub(turn.into()),
                    direct: true,
                }),
                None if older_cohub
                    && !self.users.contains_key(message_id)
                    && message_id
                        .strip_prefix("cohub-user:")
                        .is_some_and(|id| !id.is_empty()) =>
                {
                    ReadRequired(target)
                }
                _ => unavailable(),
            };
        }
        if Branching::of(runtime.type_id).is_none()
            || (link.is_none() && Branching::of(kind).is_none())
            || !self.turns.contains(message_id)
        {
            return unavailable();
        }
        let Some(result) = self.boundaries.result(message_id, id, kind) else {
            return unavailable();
        };
        if sealed
            && Branching::of(kind).is_some()
            && !self
                .boundaries
                .sealed_boundary(message_id, index, kind, &result)
        {
            return Unavailable(sealed_boundary_unavailable().into());
        }
        let native_copy_allowed = native_source && source_runtime == runtime_id;
        let native = result.native_copy();
        target.result = Some(ForkResult {
            end: result,
            native_copy_allowed,
            last_visible: None,
        });
        if native_copy_allowed {
            if native {
                Native(NativeHistoryPoint {
                    target,
                    boundary: NativeBoundary::Through,
                    direct: true,
                })
            } else {
                ReadRequired(target)
            }
        } else {
            Rebuild(target)
        }
    }
}

impl HistoryTarget {
    pub(in crate::local::editing) fn verify_displayed_input(
        &self,
        original: &ConversationSnapshot,
        message_id: &str,
        current: &ConversationSnapshot,
    ) -> Result<(), RuntimeError> {
        let expected = original
            .messages
            .iter()
            .find(|message| message.id == message_id);
        let actual = current
            .messages
            .iter()
            .find(|message| message.id == message_id);
        if current.conversation.id != original.conversation.id
            || current.context_runtime_id != original.context_runtime_id
            || !expected.zip(actual).is_some_and(|(expected, actual)| {
                expected.branch_point == actual.branch_point && expected.same_input_content(actual)
            })
            || (self.operation == HistoryOperation::Fork
                && original.executions.record(message_id) != current.executions.record(message_id))
        {
            return Err(fork_source_changed());
        }
        Ok(())
    }

    pub(in crate::local::editing) fn resolve_cohub(
        &self,
        fresh: &ConversationSnapshot,
    ) -> Result<NativeHistoryPoint, RuntimeError> {
        if !self.matches_source(fresh) {
            return Err(fork_source_changed());
        }
        let turn = fresh
            .messages
            .iter()
            .find(|message| message.id == self.native_message_ids[0])
            .and_then(cohub_boundary)
            .ok_or_else(fork_source_changed)?;
        Ok(NativeHistoryPoint {
            target: self.clone(),
            boundary: NativeBoundary::Cohub(turn.into()),
            direct: true,
        })
    }

    pub(in crate::local::editing) fn resolve_fork(
        &self,
        current: &ConversationSnapshot,
        message_id: &str,
        fresh: &ConversationSnapshot,
        kind: RuntimeKind,
    ) -> Result<HistoryOperationPlan, RuntimeError> {
        use HistoryOperationPlan::*;
        if !self.matches_source(fresh) {
            return Err(fork_source_changed());
        }
        let selected = resolve_fork_selection(
            current,
            message_id,
            &self.native_message_ids[0],
            fresh,
            kind,
        )?;
        let read = ResultBoundaries::new(fresh);
        let result = read
            .result(&selected, &selected, kind)
            .ok_or_else(fork_source_changed)?;
        let original = self.result.as_ref().ok_or_else(fork_source_changed)?;
        if original
            .end
            .anchor()
            .is_some_and(|anchor| result.anchor() != Some(anchor))
        {
            return Err(fork_source_changed());
        }
        if let Some(branching) = Branching::of(kind) {
            let shown = ResultBoundaries::new(current);
            let from = shown
                .ends
                .get(message_id)
                .ok_or_else(fork_source_changed)?
                .record;
            let to = read
                .ends
                .get(selected.as_str())
                .ok_or_else(fork_source_changed)?
                .record;
            verify_consumed_inputs(current, message_id, fresh, &selected, from, to, branching)?;
        }
        let mut target = self.clone();
        target.native_message_ids = vec![selected];
        let native = result.native_copy() && original.native_copy_allowed;
        target.result = Some(ForkResult {
            end: result,
            native_copy_allowed: original.native_copy_allowed,
            last_visible: read
                .ends
                .get(target.native_message_ids[0].as_str())
                .map(|end| fresh.messages[end.last_visible].id.clone()),
        });
        Ok(if native {
            Native(NativeHistoryPoint {
                target,
                boundary: NativeBoundary::Through,
                direct: true,
            })
        } else {
            Rebuild(target)
        })
    }
}

pub(in crate::local::editing) fn resolve_fork_selection(
    current: &ConversationSnapshot,
    message_id: &str,
    native_id: &str,
    fresh: &ConversationSnapshot,
    kind: RuntimeKind,
) -> Result<String, RuntimeError> {
    let (ordinal, expected) = current
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .enumerate()
        .find(|(_, m)| m.id == message_id)
        .ok_or_else(fork_source_changed)?;
    let users: Vec<_> = fresh
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .collect();
    let native = users
        .iter()
        .find(|m| m.id == native_id)
        .copied()
        .or_else(|| {
            (kind == RuntimeKind::ClaudeCode && message_id == native_id)
                .then(|| claude_fork_user_index(current, &users, ordinal, expected))
                .flatten()
                .map(|i| users[i])
        })
        .ok_or_else(fork_source_changed)?;
    if !native
        .input_content_evidence()
        .matches(&expected.input_content_evidence(), true)
        || (kind == RuntimeKind::Codex166
            && expected.branch_point.is_some()
            && native.branch_point != expected.branch_point)
    {
        return Err(fork_source_changed());
    }
    Ok(native.id.clone())
}

pub(in crate::local::editing) struct BranchExport {
    pub(in crate::local::editing) context: Retained<velune_agent_runtime::import::Context>,
    pub(in crate::local::editing) displayed: Retained<Vec<Message>>,
    pub(in crate::local::editing) boundary: usize,
}

fn quoted_context(messages: &[Message]) -> velune_agent_runtime::import::Context {
    use velune_agent_runtime::import::{Block, Context, ContextMessage, Role};
    Context {
        messages: messages
            .iter()
            .filter(|message| message.role != MessageRole::System)
            .map(|message| ContextMessage {
                source_message_id: None,
                purpose: Default::default(),
                role: if message.role == MessageRole::User {
                    Role::User
                } else {
                    Role::Assistant
                },
                content: vec![Block::Text {
                    text: serde_json::to_string(&json!({
                        "quotedHistory":true, "role":message.role, "content":message.blocks,
                    }))
                    .expect("typed conversation history"),
                }],
            })
            .collect(),
    }
}

impl HistoryTarget {
    #[allow(
        clippy::too_many_arguments,
        reason = "The export consumes the captured source and its verified projection"
    )]
    pub(in crate::local::editing) fn export_branch(
        &self,
        current: &ConversationSnapshot,
        message_id: &str,
        fresh: &ConversationSnapshot,
        link: &crate::config::ConversationLink,
        displayed: Retained<Vec<Message>>,
        simple: bool,
        reader: &runtime_source::Reader,
    ) -> Result<BranchExport, RuntimeError> {
        let segment = &link.segments[self.segment_index];
        let kind = segment.runtime_type_id;
        let resolved = if self.operation == HistoryOperation::Fork {
            self.resolve_fork(current, message_id, fresh, kind)?
        } else {
            if !self.matches_source(fresh) {
                return Err(fork_source_changed());
            }
            let selected = resolve_fork_selection(
                current,
                message_id,
                &self.native_message_ids[0],
                fresh,
                kind,
            )?;
            let mut target = self.clone();
            target.native_message_ids = vec![selected];
            HistoryOperationPlan::Rebuild(target)
        };
        let target = resolved.target()?;
        let selected = &target.native_message_ids[0];
        let displayed_id = if simple {
            selected.clone()
        } else {
            continuation::display_id(self.segment_index, selected)
        };
        let boundary = displayed
            .iter()
            .position(|message| message.id == displayed_id)
            .ok_or_else(fork_source_changed)?;
        let native_id = segment
            .native_conversation_id
            .strip_prefix(&format!("{}:", segment.runtime_instance_id))
            .ok_or_else(|| RuntimeError::invalid("关联段的原生身份无效"))?;
        let end = if let Some(result) = &target.result {
            match result.last_visible.as_ref() {
                Some(last) => {
                    let last_id = if simple {
                        last.clone()
                    } else {
                        continuation::display_id(self.segment_index, last)
                    };
                    displayed
                        .iter()
                        .position(|message| message.id == last_id)
                        .ok_or_else(fork_source_changed)?
                        + 1
                }
                None => displayed[boundary + 1..]
                    .iter()
                    .position(|message| message.role == MessageRole::User)
                    .map_or(displayed.len(), |index| boundary + 1 + index),
            }
        } else {
            boundary
        };
        let visible_context =
            || Retained::from_parts(quoted_context(&displayed[..end]), DataRetention::default());
        let export = match (reader, target.result.as_ref().map(|result| &result.end)) {
            (
                runtime_source::Reader::Pi(config),
                Some(ResultEnd::Pi {
                    entry: Some(_),
                    through: Some(through),
                }),
            ) => {
                let location = pi_location::PiLocation::resolve(
                    config,
                    &segment.runtime_instance_id,
                    native_id,
                )?;
                velune_agent_runtime::history::export_pi_context_through_turn(
                    config,
                    location.path(),
                    selected,
                    through,
                )
                .map(|context| Retained::from_parts(context, DataRetention::default()))
            }
            (runtime_source::Reader::Pi(config), None) if pi_entry(selected).is_some() => {
                let location = pi_location::PiLocation::resolve(
                    config,
                    &segment.runtime_instance_id,
                    native_id,
                )?;
                velune_agent_runtime::history::export_pi_context_before(
                    config,
                    location.path(),
                    selected,
                )
                .map(|context| Retained::from_parts(context, DataRetention::default()))
            }
            (runtime_source::Reader::Native(config), Some(ResultEnd::Claude(through))) => {
                velune_agent_runtime::history::export_claude_context_through_turn(
                    config,
                    native_id,
                    selected,
                    through.as_deref(),
                )
            }
            (runtime_source::Reader::Native(config), Some(ResultEnd::Codex(Some(through)))) => {
                velune_agent_runtime::history::export_codex_context_through_turn(
                    config, native_id, through,
                )
            }
            (runtime_source::Reader::Native(config), None) if Branching::of(kind).is_some() => {
                velune_agent_runtime::history::export_context_before(config, native_id, selected)
            }
            _ => Ok(visible_context()),
        }
        .map_err(|error| RuntimeError::context("导出原生上下文", error))?;
        Ok(BranchExport {
            context: export,
            displayed,
            boundary: end,
        })
    }
}
#[cfg(test)]
pub(in crate::local::editing) fn verify_execution_fork(
    current: &ConversationSnapshot,
    message_id: &str,
    fresh: &ConversationSnapshot,
    selected: &str,
    branching: Branching,
) -> Result<(), RuntimeError> {
    let kind = match branching {
        Branching::Codex => RuntimeKind::Codex166,
        Branching::Claude => RuntimeKind::ClaudeCode,
        Branching::Pi => RuntimeKind::Pi,
    };
    let end = ResultBoundaries::new(current)
        .result(message_id, selected, kind)
        .ok_or_else(fork_source_changed)?;
    let target = HistoryTarget {
        operation: HistoryOperation::Fork,
        runtime_id: fresh.context_runtime_id.clone(),
        source_conversation_id: fresh.conversation.id.clone(),
        source_runtime_id: fresh.conversation.runtime_id.clone(),
        segment_index: 0,
        native_message_ids: vec![selected.into()],
        result: Some(ForkResult {
            end,
            native_copy_allowed: true,
            last_visible: None,
        }),
    };
    target
        .resolve_fork(current, message_id, fresh, kind)
        .map(|_| ())
}

#[allow(
    clippy::too_many_arguments,
    reason = "Both executions and their input histories are the verification evidence"
)]
fn verify_consumed_inputs(
    current: &ConversationSnapshot,
    message_id: &str,
    fresh: &ConversationSnapshot,
    selected: &str,
    from: &velune_conversation::ExecutionRecord,
    to: &velune_conversation::ExecutionRecord,
    branching: Branching,
) -> Result<(), RuntimeError> {
    let users: Vec<_> = fresh
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .collect();
    // The same selected input can survive a change to an earlier member
    // of this execution. Verify every consumed input, in the order shown.
    let shown: std::collections::HashSet<_> = from.message_ids.iter().collect();
    let read: std::collections::HashSet<_> = to.message_ids.iter().collect();
    let mut consumed = users
        .iter()
        .enumerate()
        .filter(|(_, native)| read.contains(&native.id));
    let namespace = message_id
        .strip_suffix(selected)
        .filter(|s| s.starts_with("segment-"));
    for (ordinal, expected) in current
        .messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .enumerate()
        .filter(|(_, m)| shown.contains(&m.id))
    {
        let (index, native) = consumed.next().ok_or_else(fork_source_changed)?;
        let matches = match namespace {
            Some(prefix) => {
                expected.id.strip_prefix(prefix) == Some(native.id.as_str())
                    && expected
                        .input_content_evidence()
                        .matches(&native.input_content_evidence(), true)
            }
            None if branching == Branching::Claude && expected.id != native.id => {
                claude_fork_user_index(current, &users, ordinal, expected) == Some(index)
            }
            None => expected.id == native.id && expected.same_input_content(native),
        };
        if !matches {
            return Err(fork_source_changed());
        }
    }
    if consumed.next().is_some() {
        return Err(fork_source_changed());
    }
    Ok(())
}
