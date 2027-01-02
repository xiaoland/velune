use super::*;

mod fork_plan;
#[cfg(test)]
pub(super) use fork_plan::verify_execution_fork;
pub(super) use fork_plan::{BranchExport, ForkPlanning};

/// The operation and its selected message are independent of how it is executed.
/// A read-required plan has a destination but must be resolved against fresh history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HistoryOperation {
    Edit(EditPlacement),
    Delete { truncate: bool },
    Fork,
}

impl HistoryOperation {
    pub(super) fn is_deletion(self) -> bool {
        matches!(self, Self::Delete { .. })
    }
}

#[derive(Clone, Debug)]
pub(super) enum HistoryOperationPlan {
    Native(NativeHistoryPoint),
    Rebuild(HistoryTarget),
    ReadRequired(HistoryTarget),
    Unavailable(crate::Failure),
}

#[derive(Clone, Debug)]
pub(super) struct HistoryTarget {
    operation: HistoryOperation,
    runtime_id: String,
    source_conversation_id: String,
    source_runtime_id: String,
    segment_index: usize,
    native_message_ids: Vec<String>,
    result: Option<fork_plan::ForkResult>,
}

impl HistoryTarget {
    pub(super) fn runtime_id(&self) -> &str {
        &self.runtime_id
    }
    pub(super) fn matches_source(&self, source: &ConversationSnapshot) -> bool {
        source.conversation.id == self.source_conversation_id
            && source.conversation.runtime_id == self.source_runtime_id
    }
    pub(super) fn source_address(&self) -> (&str, &str) {
        (&self.source_runtime_id, &self.source_conversation_id)
    }
    pub(super) fn source(&self) -> (usize, Vec<String>) {
        (self.segment_index, self.native_message_ids.clone())
    }
    #[cfg(test)]
    pub(super) fn into_source(self) -> (usize, Vec<String>) {
        (self.segment_index, self.native_message_ids)
    }
}

/// Only this module can issue a native mutation point. A display ID alone
/// does not authorize a native mutation.
#[derive(Clone, Debug)]
pub(super) struct NativeHistoryPoint {
    target: HistoryTarget,
    boundary: NativeBoundary,
    direct: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum NativeBoundary {
    Codex {
        turn: String,
        before: Option<String>,
    },
    Claude(String),
    Pi(String),
    Through,
    Cohub(String),
}

impl NativeHistoryPoint {
    pub(super) fn revalidate(&self, source: &ConversationSnapshot) -> bool {
        let kind = match &self.boundary {
            NativeBoundary::Codex { .. } => RuntimeKind::Codex166,
            NativeBoundary::Claude(_) => RuntimeKind::ClaudeCode,
            NativeBoundary::Pi(_) => RuntimeKind::Pi,
            NativeBoundary::Through | NativeBoundary::Cohub(_) => return false,
        };
        self.target.matches_source(source)
            && edit_boundary(source, self.message_id(), kind)
                .is_some_and(|boundary| boundary == self.boundary)
    }
    pub(super) fn exact_pi_entry(&self, source: &ConversationSnapshot) -> bool {
        let Some(entry) = self.pi_entry() else {
            return false;
        };
        exact_pi_edit_entry(
            self.message_id(),
            source
                .messages
                .iter()
                .filter_map(|message| pi_entry(&message.id))
                .filter(|id| *id == entry)
                .count(),
        )
    }
    pub(super) fn operation(&self) -> HistoryOperation {
        self.target.operation
    }
    pub(super) fn copy_source_matches(&self, source: &ConversationSnapshot) -> bool {
        self.target.matches_source(source)
    }
    pub(super) fn copy_codex(
        &self,
        session: &mut NativeSession,
        source: &str,
        cwd: Option<&Path>,
        runtime_id: &str,
    ) -> velune_agent_runtime::native::Result<()> {
        session
            .fork_codex_from(
                source,
                cwd,
                runtime_id,
                self.copy_codex_turn().expect("Codex copy plan"),
            )
            .map(|_| ())
    }
    fn copy_codex_turn(&self) -> Option<&str> {
        match (
            &self.boundary,
            self.target.result.as_ref().map(|result| &result.end),
        ) {
            (NativeBoundary::Through, Some(fork_plan::ResultEnd::Codex(Some(turn)))) => Some(turn),
            _ => self.codex_before(),
        }
    }
    pub(super) fn copy_pi(
        &self,
        config: &pi::Config,
        path: &Path,
        digest: Option<&str>,
    ) -> velune_agent_runtime::native::Result<PathBuf> {
        use velune_agent_runtime::history::PiForkBoundary;
        let boundary = match (
            &self.boundary,
            self.target.result.as_ref().map(|result| &result.end),
        ) {
            (
                NativeBoundary::Through,
                Some(fork_plan::ResultEnd::Pi {
                    entry: Some(entry),
                    through: Some(through),
                }),
            ) => PiForkBoundary::ThroughTurn {
                user: entry,
                through,
            },
            (NativeBoundary::Pi(entry), _) => match digest {
                Some(expected_digest) => PiForkBoundary::BeforeEditedEntry {
                    entry,
                    expected_digest,
                },
                None => PiForkBoundary::BeforeEntry(entry),
            },
            _ => unreachable!("Pi copy requires a native plan"),
        };
        velune_agent_runtime::history::fork_pi_session(config, path, boundary)
    }
    pub(super) fn copy_claude(
        &self,
        session: &mut NativeSession,
    ) -> velune_agent_runtime::native::Result<()> {
        match self.operation() {
            HistoryOperation::Fork => session.fork_through(self.message_id()),
            HistoryOperation::Edit(EditPlacement::Fork) => self.rewind_native(session),
            _ => unreachable!("Claude copy requires a fork plan"),
        }
    }
    pub(super) fn copy_cohub(
        &self,
        config: &velune_agent_runtime::cohub::CohubConfig,
        runtime: &str,
        native_id: &str,
        title: &str,
    ) -> velune_agent_runtime::native::Result<(
        String,
        Retained<velune_agent_runtime::cohub::CohubHistoryRead>,
    )> {
        let NativeBoundary::Cohub(turn) = &self.boundary else {
            unreachable!("Cohub copy requires a native plan");
        };
        velune_agent_runtime::cohub::fork_conversation(config, runtime, native_id, turn, title)
    }
    pub(super) fn codex_before(&self) -> Option<&str> {
        match &self.boundary {
            NativeBoundary::Codex { before, .. } => before.as_deref(),
            _ => None,
        }
    }
    pub(super) fn rewind_native(
        &self,
        session: &mut NativeSession,
    ) -> velune_agent_runtime::native::Result<()> {
        let HistoryOperation::Edit(placement) = self.operation() else {
            unreachable!("native rewind requires an edit plan");
        };
        session.branch(self.message_id(), placement)
    }
    pub(super) fn rewind_pi(&self, session: &mut pi::PiSession) -> Result<(), pi::Error> {
        session.branch_for_edit(self.pi_entry().expect("Pi edit plan"))
    }
    pub(super) fn begin_pi_rewind(
        &self,
        session: &mut pi::PiSession,
    ) -> Result<pi::PiTicket, pi::Error> {
        session.begin_edit_branch(self.pi_entry().expect("Pi edit plan"))
    }
    pub(super) fn delete_pi(
        &self,
        config: &pi::Config,
        path: &Path,
        expected_digest: &str,
        backup: &Path,
    ) -> Result<(), RuntimeError> {
        let HistoryOperation::Delete { truncate } = self.operation() else {
            unreachable!("Pi deletion requires a deletion plan");
        };
        velune_agent_runtime::history::delete_pi_message(
            config,
            path,
            self.message_id(),
            truncate,
            expected_digest,
            backup,
        )
        .map_err(|error| RuntimeError::context("删除 Pi 消息", error))
    }
    pub(super) fn starts_history(&self) -> bool {
        matches!(&self.boundary, NativeBoundary::Codex { before: None, .. })
    }
    pub(super) fn direct(&self) -> bool {
        self.direct
    }
    pub(super) fn source(&self) -> (usize, Vec<String>) {
        self.target.source()
    }
    pub(super) fn message_id(&self) -> &str {
        &self.target.native_message_ids[0]
    }
    pub(super) fn pi_entry(&self) -> Option<&str> {
        match &self.boundary {
            NativeBoundary::Pi(entry) => Some(entry),
            _ => None,
        }
    }
    #[cfg(test)]
    pub(super) fn into_target(self) -> HistoryTarget {
        self.target
    }
}

impl HistoryOperationPlan {
    pub(super) fn target(&self) -> Result<&HistoryTarget, RuntimeError> {
        match self {
            Self::Native(point) => Ok(&point.target),
            Self::Rebuild(target) | Self::ReadRequired(target) => Ok(target),
            Self::Unavailable(reason) => Err(reason.clone().into()),
        }
    }
}

fn exact_pi_edit_entry(id: &str, uses: usize) -> bool {
    pi_entry(id).is_some() && id.rsplit(':').next() == Some("0") && uses <= 1
}

struct EditBoundaries<'a> {
    snapshot: &'a ConversationSnapshot,
    users: std::collections::HashMap<&'a str, usize>,
    codex: CodexForkPoints<'a>,
    claude: velune_agent_runtime::native::ClaudeEditPoints<'a>,
}

impl<'a> EditBoundaries<'a> {
    fn new(snapshot: &'a ConversationSnapshot) -> Self {
        Self {
            snapshot,
            users: snapshot
                .messages
                .iter()
                .enumerate()
                .filter(|(_, m)| m.role == MessageRole::User)
                .map(|(i, m)| (m.id.as_str(), i))
                .collect(),
            codex: CodexForkPoints::new(snapshot),
            claude: velune_agent_runtime::native::ClaudeEditPoints::new(snapshot),
        }
    }

    fn boundary(&self, message_id: &str, kind: RuntimeKind) -> Option<NativeBoundary> {
        let index = *self.users.get(message_id)?;
        let message = &self.snapshot.messages[index];
        match kind {
            RuntimeKind::Codex166 => {
                self.codex
                    .can_rewind(message_id)
                    .then(|| NativeBoundary::Codex {
                        turn: message.branch_point.clone().expect("Codex native boundary"),
                        before: self.codex.before(message_id).map(str::to_owned),
                    })
            }
            RuntimeKind::ClaudeCode => self
                .claude
                .before(index)
                .map(|at| NativeBoundary::Claude(at.to_owned())),
            RuntimeKind::Pi => pi_entry(&message.id).map(|entry| NativeBoundary::Pi(entry.into())),
            _ => None,
        }
    }
}

fn edit_boundary(
    snapshot: &ConversationSnapshot,
    message_id: &str,
    kind: RuntimeKind,
) -> Option<NativeBoundary> {
    EditBoundaries::new(snapshot).boundary(message_id, kind)
}

pub(super) struct EditPlanning<'a> {
    core: &'a CoreRuntime,
    boundaries: EditBoundaries<'a>,
    reason: Option<crate::Failure>,
    link: Option<&'a crate::config::ConversationLink>,
    simple_source: bool,
}

impl EditPlanning<'_> {
    pub(super) fn operation(
        &self,
        message_id: &str,
        placement: EditPlacement,
        requested_runtime: Option<&str>,
    ) -> HistoryOperationPlan {
        use HistoryOperationPlan::*;
        let snapshot = self.boundaries.snapshot;
        if let Some(reason) = &self.reason {
            return Unavailable(reason.clone());
        }
        if placement == EditPlacement::InPlace
            && snapshot.actions.input_access != crate::conversation::InputAccess::Editable
        {
            return Unavailable(
                RuntimeError::invalid("此运行时不能在原会话中替换这条消息，请在新会话中继续")
                    .into(),
            );
        }
        if !self.boundaries.users.contains_key(message_id) {
            return Unavailable(RuntimeError::invalid("这条消息当前不能编辑").into());
        }
        let (index, id, source_runtime, source_conversation) = match self.link {
            Some(link) => match segment_message_id(message_id, link.segments.len()) {
                Some((index, id)) => {
                    let segment = &link.segments[index];
                    (
                        index,
                        id,
                        &segment.runtime_instance_id,
                        &segment.native_conversation_id,
                    )
                }
                None => return Unavailable(RuntimeError::invalid("消息不属于当前会话").into()),
            },
            None => (
                0,
                message_id,
                &snapshot.conversation.runtime_id,
                &snapshot.conversation.id,
            ),
        };
        let runtime_id = requested_runtime.unwrap_or(&snapshot.context_runtime_id);
        let runtime = match self
            .core
            .resolve_runtime_address(runtime_id)
            .require_available()
        {
            Ok(super::super::runtime_address::RuntimeTarget::Configured(runtime)) => {
                runtime.instance()
            }
            Ok(_) => {
                return Unavailable(
                    RuntimeError::invalid("此会话包含 Cohub 历史，不能编辑消息").into(),
                );
            }
            Err(error) => return Unavailable(error.into()),
        };
        if runtime.type_id == RuntimeKind::Cohub {
            return Unavailable(
                RuntimeError::invalid("此会话包含 Cohub 历史，不能编辑消息").into(),
            );
        }
        let target = HistoryTarget {
            operation: HistoryOperation::Edit(placement),
            runtime_id: runtime_id.into(),
            source_conversation_id: source_conversation.clone(),
            source_runtime_id: source_runtime.clone(),
            segment_index: index,
            native_message_ids: vec![id.into()],
            result: None,
        };
        let native_source = match self.link {
            Some(link) => {
                let segment = &link.segments[index];
                index + 1 == link.segments.len()
                    && segment.runtime_instance_id == runtime_id
                    && !segment.deleted
                    && segment.cutoff.is_none()
                    && segment.handoff.is_none()
                    && (placement == EditPlacement::InPlace || self.simple_source)
            }
            None => snapshot.conversation.runtime_id == runtime_id,
        };
        if !native_source {
            return Rebuild(target);
        }
        let boundary = if runtime.type_id == RuntimeKind::Pi {
            pi_entry(id).map(|entry| NativeBoundary::Pi(entry.into()))
        } else {
            self.boundaries.boundary(message_id, runtime.type_id)
        };
        match boundary {
            Some(boundary) => Native(NativeHistoryPoint {
                target,
                boundary,
                direct: true,
            }),
            None if matches!(
                runtime.type_id,
                RuntimeKind::Codex166 | RuntimeKind::ClaudeCode
            ) =>
            {
                ReadRequired(target)
            }
            None => Rebuild(target),
        }
    }
}

impl CoreRuntime {
    pub(super) fn edit_planning<'a>(
        &'a self,
        snapshot: &'a ConversationSnapshot,
    ) -> EditPlanning<'a> {
        EditPlanning {
            core: self,
            boundaries: EditBoundaries::new(snapshot),
            reason: self.history_edit_unavailable(snapshot),
            link: self.link_of(&snapshot.conversation.id),
            simple_source: self.simple_source(&snapshot.conversation.id),
        }
    }

    pub(super) fn history_edit_plan(
        &self,
        snapshot: &ConversationSnapshot,
        message_id: &str,
        placement: EditPlacement,
        requested_runtime: Option<&str>,
    ) -> HistoryOperationPlan {
        self.edit_planning(snapshot)
            .operation(message_id, placement, requested_runtime)
    }

    /// Called only with sources whose configuration and visible content have
    /// passed the existing edit revision checks. A missing native boundary
    /// in that history authorizes the verified rebuilding path.
    pub(super) fn resolve_read_edit_plan(
        &self,
        initial: &HistoryOperationPlan,
        source: &ConversationSnapshot,
        kind: RuntimeKind,
        selection: Option<&crate::ModelSelection>,
    ) -> Result<HistoryOperationPlan, RuntimeError> {
        use HistoryOperationPlan::*;
        let target = match initial {
            Native(point) => point.target.clone(),
            ReadRequired(target) => target.clone(),
            other => return Ok(other.clone()),
        };
        if !target.matches_source(source) {
            return Err(edit_history_changed("source_read"));
        }
        // An observed provider mismatch requires a new source. Missing
        // observations leave the native agent's resume defaults in control.
        if kind == RuntimeKind::Codex166
            && target.operation == HistoryOperation::Edit(EditPlacement::InPlace)
            && let Ok(runtime) = self
                .resolve_runtime_address(target.runtime_id())
                .configured_instance()
            && let Some(native_id) = target
                .source_conversation_id
                .strip_prefix(&format!("{}:", runtime.id))
            && let Ok(config) = self.history_config(runtime)
            && matches!(
                velune_agent_runtime::native::observed_resume_provider_matches(
                    &config,
                    native_id,
                    selection,
                    source.conversation.cwd.as_deref(),
                ),
                Ok(Some(false))
            )
        {
            return Ok(Rebuild(target));
        }
        Ok(
            match edit_boundary(source, &target.native_message_ids[0], kind) {
                Some(boundary) => Native(NativeHistoryPoint {
                    target,
                    boundary,
                    direct: true,
                }),
                None => Rebuild(target),
            },
        )
    }
}

/// Cached deletion evidence for one visible history, reused across all rows.
pub(super) struct DeletionPlan<'a> {
    snapshot: &'a ConversationSnapshot,
    users: std::collections::HashSet<&'a str>,
    tail_index: usize,
    link: Option<&'a crate::config::ConversationLink>,
    kind: Option<RuntimeKind>,
    reason: Option<crate::Failure>,
    pi_entries: std::collections::HashMap<String, usize>,
}

impl DeletionPlan<'_> {
    pub(super) fn operation(&self, message_id: &str, truncate: bool) -> HistoryOperationPlan {
        use HistoryOperationPlan::*;
        let unavailable =
            || Unavailable(RuntimeError::invalid("这条消息当前不支持原生删除").into());
        if let Some(reason) = &self.reason {
            return Unavailable(reason.clone());
        }
        if !self.users.contains(message_id) {
            return unavailable();
        }
        let (index, ids) = match self.link {
            Some(link) => {
                let Some((index, id)) = segment_message_id(message_id, link.segments.len()) else {
                    return unavailable();
                };
                if index == self.tail_index {
                    (index, vec![id.to_owned()])
                } else {
                    let Some(ids) = link.segments[self.tail_index]
                        .message_origins
                        .get(message_id)
                    else {
                        return unavailable();
                    };
                    (index, ids.clone())
                }
            }
            None => (0, vec![message_id.to_owned()]),
        };
        if truncate && ids.is_empty() {
            return Unavailable(
                RuntimeError::invalid("此消息已不在当前原生上下文，无法精确截断").into(),
            );
        }
        let target = HistoryTarget {
            operation: HistoryOperation::Delete { truncate },
            runtime_id: self.snapshot.context_runtime_id.clone(),
            source_conversation_id: self.link.and_then(|link| link.segments.last()).map_or_else(
                || self.snapshot.conversation.id.clone(),
                |tail| tail.native_conversation_id.clone(),
            ),
            source_runtime_id: self.snapshot.context_runtime_id.clone(),
            segment_index: index,
            native_message_ids: ids,
            result: None,
        };
        match self.kind {
            Some(RuntimeKind::Pi) => {
                let [id] = target.native_message_ids.as_slice() else {
                    return unavailable();
                };
                let Some(entry) = pi_entry(id) else {
                    return unavailable();
                };
                if !exact_pi_edit_entry(id, self.pi_entries.get(entry).copied().unwrap_or(0)) {
                    return unavailable();
                }
                let boundary = NativeBoundary::Pi(entry.to_owned());
                Native(NativeHistoryPoint {
                    target,
                    boundary,
                    direct: index == self.tail_index,
                })
            }
            Some(RuntimeKind::Codex166 | RuntimeKind::ClaudeCode) => Rebuild(target),
            _ => unavailable(),
        }
    }
}

impl CoreRuntime {
    pub(super) fn deletion_plan<'a>(
        &'a self,
        snapshot: &'a ConversationSnapshot,
    ) -> DeletionPlan<'a> {
        self.deletion_plan_with_tail(snapshot, None)
    }

    pub(super) fn deletion_plan_from_source<'a>(
        &'a self,
        snapshot: &'a ConversationSnapshot,
        source: &ConversationSnapshot,
    ) -> DeletionPlan<'a> {
        self.deletion_plan_with_tail(snapshot, Some(source))
    }

    fn deletion_plan_with_tail<'a>(
        &'a self,
        snapshot: &'a ConversationSnapshot,
        fresh_tail: Option<&ConversationSnapshot>,
    ) -> DeletionPlan<'a> {
        let link = self.link_of(&snapshot.conversation.id);
        let mut reason = self.history_edit_unavailable(snapshot);
        if reason.is_none()
            && (snapshot.actions.input_access != crate::conversation::InputAccess::Editable
                || matches!(
                    snapshot.run_state,
                    RunState::Running | RunState::Stopping | RunState::Elsewhere
                ))
        {
            reason = Some(RuntimeError::invalid("这条消息当前不支持原生删除").into());
        }
        let tail_index = link.map_or(0, |link| link.segments.len().saturating_sub(1));
        let kind = match link {
            Some(link) => link
                .segments
                .last()
                .filter(|tail| !tail.deleted && tail.handoff.is_none() && tail.cutoff.is_none())
                .map(|tail| tail.runtime_type_id),
            None => self
                .resolve_runtime_address(&snapshot.conversation.runtime_id)
                .configured_instance()
                .ok()
                .map(|runtime| runtime.type_id),
        };
        let mut pi_entries = std::collections::HashMap::new();
        if kind == Some(RuntimeKind::Pi) {
            let local = self
                .resolve_runtime_address(&snapshot.context_runtime_id)
                .configured_instance()
                .ok()
                .and_then(|runtime| self.pi_history_configuration(runtime).ok())
                .is_some_and(|config| config.execution.is_local());
            if !local {
                reason = Some(RuntimeError::invalid("远程 Pi 暂不支持安全删除消息").into());
            }
            for message in &fresh_tail.unwrap_or(snapshot).messages {
                let id = if fresh_tail.is_none() {
                    match link {
                        Some(link) => match segment_message_id(&message.id, link.segments.len()) {
                            Some((index, id)) if index == tail_index => id,
                            _ => continue,
                        },
                        None => &message.id,
                    }
                } else {
                    &message.id
                };
                if let Some(entry) = pi_entry(id) {
                    *pi_entries.entry(entry.to_owned()).or_insert(0) += 1;
                }
            }
        }
        DeletionPlan {
            snapshot,
            users: snapshot
                .messages
                .iter()
                .filter(|m| m.role == MessageRole::User)
                .map(|m| m.id.as_str())
                .collect(),
            tail_index,
            link,
            kind,
            reason,
            pi_entries,
        }
    }
}
