use super::*;
use velune_agent_runtime::native::CodexForkPoints;
use velune_agent_runtime::probe::ProbeCancellation;
mod baseline;
mod deletion;
pub(super) use deletion::DeletionCompletion;
mod fork;
pub(crate) use fork::{ForkRead, ForkStep, LoadedFork};
mod in_place;
mod native_edit;
pub(super) use native_edit::EditCompletion;
pub(crate) use native_edit::{EditRead, LoadedEditRead};
mod pi_async;
mod planning;
#[cfg(test)]
use planning::verify_execution_fork;
use planning::{HistoryOperation, HistoryOperationPlan, NativeHistoryPoint};
mod sources;
pub(crate) use sources::LoadedEditSources;
mod translation;

use crate::conversation::{
    ConversationSnapshot, EditPlacement, EditableMessage, Message, MessageBlock, MessageRole,
    confirmed_message_id,
};
use crate::local::model_selection::TurnOptions;
use baseline::{EditRevision, edit_history_changed, native_edit_message, same_edit_history};
use fork::fork_source_changed;
#[cfg(test)]
use fork::fork_title;
pub(super) use pi_async::{PiControl, PiEdit, PiEditIoValue, PiSubmission};
use velune_agent_runtime::creation::{DataRetention, Retained};

struct EditPrompt {
    runtime_id: String,
    message: attachments::PreparedMessage,
    options: TurnOptions,
}

pub(super) struct InPlaceEdit {
    current: ConversationSnapshot,
    message_id: String,
    prompt: EditPrompt,
    cancellation: Option<ProbeCancellation>,
    plan: HistoryOperationPlan,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Branching {
    Codex,
    Claude,
    Pi,
}

impl Branching {
    fn of(kind: RuntimeKind) -> Option<Self> {
        match kind {
            RuntimeKind::Codex166 => Some(Self::Codex),
            RuntimeKind::ClaudeCode => Some(Self::Claude),
            RuntimeKind::Pi => Some(Self::Pi),
            RuntimeKind::DeepSeek | RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::Cohub => {
                None
            }
        }
    }
}

#[cfg(test)]
fn message_text(message: &Message) -> String {
    message
        .blocks
        .iter()
        .filter_map(|block| match block {
            MessageBlock::Text { text } => Some(text.trim()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn claude_provisional_user(id: &str) -> bool {
    let mut parts = id.splitn(3, ':');
    parts
        .next()
        .is_some_and(|epoch| epoch.parse::<u64>().is_ok())
        && parts
            .next()
            .is_some_and(|revision| revision.parse::<u64>().is_ok())
        && parts.next().is_some_and(|suffix| {
            suffix == "user"
                || suffix
                    .strip_prefix("steer:")
                    .is_some_and(|sequence| sequence.parse::<u64>().is_ok())
        })
}

fn claude_fork_user_index(
    current: &ConversationSnapshot,
    users: &[&Message],
    ordinal: usize,
    expected: &Message,
) -> Option<usize> {
    let confirmed = |shown: &Message, native: &Message| {
        confirmed_message_id(&shown.id, &current.message_identity_confirmations) == native.id
    };
    if let Some(index) = users.iter().position(|native| native.id == expected.id) {
        return users[index].same_input_content(expected).then_some(index);
    }
    if !claude_provisional_user(&expected.id) {
        return None;
    }
    if let Some(index) = users.iter().position(|native| confirmed(expected, native)) {
        return users[index]
            .input_content_evidence()
            .matches(&expected.input_content_evidence(), true)
            .then_some(index);
    }
    let native = users.get(ordinal)?;
    let anchored_prefix = current
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
        .zip(&users[..ordinal])
        .all(|(shown, native)| shown.id == native.id || confirmed(shown, native));
    (anchored_prefix
        && native.same_input_content(expected)
        && !users[ordinal + 1..]
            .iter()
            .any(|candidate| candidate.same_input_content(expected)))
    .then_some(ordinal)
}

pub(super) fn segment_message_id(message_id: &str, segment_count: usize) -> Option<(usize, &str)> {
    let rest = message_id.strip_prefix("segment-")?;
    let (index, id) = rest.split_once(':')?;
    if index.is_empty() || (index != "0" && index.starts_with('0')) {
        return None;
    }
    let parsed: usize = index.parse().ok()?;
    (parsed < segment_count).then_some((parsed, id))
}

fn checked_branch_prefix<'a>(
    link: &'a crate::config::ConversationLink,
    index: usize,
    messages: &'a [Message],
) -> Result<&'a [Message], RuntimeError> {
    super::continuation::verify_segment(&link.segments[index], messages)
        .map(|verified| verified.native_messages())
        .map_err(super::continuation::SegmentGap::into_error)
}

fn pi_entry(message_id: &str) -> Option<&str> {
    let mut parts = message_id.strip_prefix("pi:")?.rsplitn(3, ':');
    let _ordinal = parts.next()?;
    let entry = parts.next()?;
    parts.next()?;
    Some(entry)
}

impl CoreRuntime {
    pub(super) fn editable_messages(
        &self,
        snapshot: &ConversationSnapshot,
    ) -> Vec<EditableMessage> {
        let following_turns = following_edit_turns(snapshot);
        let revision = self.edit_revision(snapshot);
        let deletion = self.deletion_plan(snapshot);
        let edits = self.edit_planning(snapshot);
        snapshot
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .filter_map(|message| {
                let id = &message.id;
                let fork = edits.operation(id, EditPlacement::Fork, None);
                let in_place = edits.operation(id, EditPlacement::InPlace, None);
                if fork.target().is_err() && in_place.target().is_err() {
                    return None;
                }
                let delete_only = deletion.operation(id, false).target().is_ok();
                let delete_following = deletion.operation(id, true).target().is_ok();
                Some(EditableMessage {
                    message_id: id.clone(),
                    in_place: in_place.target().is_ok(),
                    delete_only,
                    delete_following,
                    revision: revision.clone(),
                    following_turns: following_turns.get(id.as_str()).copied(),
                })
            })
            .collect()
    }

    pub(super) fn edit_unavailable_reason(
        &self,
        snapshot: &ConversationSnapshot,
    ) -> Option<String> {
        self.history_edit_unavailable(snapshot)
            .map(|failure| failure.message.clone())
    }

    fn history_edit_unavailable(&self, snapshot: &ConversationSnapshot) -> Option<crate::Failure> {
        if snapshot.conversation.parent_conversation_id.is_some() {
            Some(RuntimeError::invalid("子代理会话仅供查看").into())
        } else if self.has_cohub_history(snapshot) {
            Some(RuntimeError::invalid("此会话包含 Cohub 历史，不能编辑消息").into())
        } else if snapshot.messages.iter().any(continuation::is_segment_gap) {
            Some(RuntimeError::invalid("会话历史暂时无法完整读取，无法确认消息编辑状态").into())
        } else {
            self.check_handoff_input(snapshot).err().map(Into::into)
        }
    }

    fn has_cohub_history(&self, snapshot: &ConversationSnapshot) -> bool {
        [
            &snapshot.conversation.runtime_id,
            &snapshot.context_runtime_id,
        ]
        .into_iter()
        .any(|id| self.is_cohub_runtime(id))
    }

    pub(super) fn mcp_editing_runtime(
        &self,
        snapshot: &ConversationSnapshot,
        message: &str,
        placement: EditPlacement,
    ) -> Result<String, RuntimeError> {
        let plan = self.history_edit_plan(snapshot, message, placement, None);
        Ok(plan.target()?.runtime_id().to_owned())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Revision and placement are explicit inputs at the shared edit boundary"
    )]
    pub(crate) fn edit_message_with_revision(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
        placement: EditPlacement,
        requested_runtime_id: Option<&str>,
        expected_revision: Option<&str>,
        selection: Option<crate::ModelSelection>,
        mut turn: crate::ComposedTurn,
        staged: Option<super::attachments::StagedAttachments>,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        let source = self.conversation_source_address(runtime_id, conversation_id)?;
        let runtime_id = source.source_runtime_id.as_str();
        self.confirm_loaded_edit_identities(conversation_id);
        let current = self
            .current_snapshot()
            .filter(|snapshot| {
                snapshot.conversation.id == conversation_id
                    && snapshot.conversation.runtime_id == runtime_id
            })
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        let confirmed_id =
            confirmed_message_id(message_id, &current.message_identity_confirmations).to_owned();
        let message_id = confirmed_id.as_str();
        let revision = self.check_scoped_edit_revision(
            &current,
            expected_revision,
            Some(message_id),
            placement == EditPlacement::Fork,
        )?;
        let plan = self.history_edit_plan(&current, message_id, placement, requested_runtime_id);
        let target_runtime_id = plan.target()?.runtime_id().to_owned();
        let target_runtime_id = target_runtime_id.as_str();
        let runtime = self
            .resolve_runtime_address(target_runtime_id)
            .require_configured()?
            .instance()
            .clone();
        if let Some(result) = self.interrupted_continuation(conversation_id)? {
            return Ok(result);
        }
        let options = self.resolve_edit_prompt_options(
            &runtime,
            selection.as_ref(),
            turn.effort.as_deref(),
            turn.permission_mode.as_deref(),
            placement == EditPlacement::Fork && turn.ignore_daily_limit,
        )?;
        if placement == EditPlacement::InPlace
            && let HistoryOperationPlan::Native(point) = &plan
            && point.pi_entry().is_some()
            && let Some(result) = self.try_start_pi_mutation(
                &current,
                point,
                &runtime,
                &revision,
                pi_async::PiMutation::Replace {
                    options: &options,
                    turn: &turn,
                    staged: staged.as_ref(),
                },
            )?
        {
            return Ok(result);
        }
        if placement != EditPlacement::InPlace {
            self.verify_fork_attachments(&runtime, conversation_id, &turn, staged.as_ref())?;
        }
        let selection = options.selection().cloned();
        turn.effort = options.effort().map(str::to_owned);
        turn.permission_mode = options.permission_mode().map(str::to_owned);
        if placement == EditPlacement::InPlace {
            let message = self.deliver_attachment_inputs(
                self.edit_attachment_files(&self.session, &runtime, placement)?,
                runtime.type_id,
                conversation_id,
                &turn,
                staged.as_ref(),
            )?;
            message.require_content()?;
            let edit = InPlaceEdit {
                message_id: message_id.to_owned(),
                prompt: EditPrompt {
                    runtime_id: target_runtime_id.to_owned(),
                    message,
                    options,
                },
                current,
                plan,
                cancellation: self
                    .submission_cancellation
                    .as_ref()
                    .map(|(_, flag)| flag.clone()),
            };
            return self.start_in_place_edit(edit);
        }
        if matches!(plan, HistoryOperationPlan::Rebuild(_)) {
            let work = self.prepare_translation(
                current.clone(),
                message_id,
                target_runtime_id,
                translation::TranslationAction::Edit(Box::new(translation::TranslatedEdit {
                    options,
                    turn,
                    staged,
                })),
            )?;
            return self.translated_edit(work, revision);
        }
        let branching = Branching::of(runtime.type_id).expect("native editing runtime");
        let native_id = self
            .session
            .logical_projection
            .as_ref()
            .map(|projection| projection.link.segments[0].native_conversation_id.as_str())
            .unwrap_or(conversation_id)
            .to_owned();
        let fresh = match self.edit_read.take() {
            Some(LoadedEditRead::Native(loaded)) => {
                let loaded = self.verify_native_edit_read(&current, loaded.0, Some(message_id))?;
                self.finish_history_read(loaded)?
            }
            Some(LoadedEditRead::Sources(loaded)) => {
                let (_, mut sources, _) =
                    self.finish_edit_sources(&current, loaded, Some(message_id))?;
                sources.pop().expect("native edit source")
            }
            None if branching == Branching::Claude && !self.session.executing() => {
                let (_, mut sources, _) = self.read_edit_sources(&current, Some(message_id))?;
                sources.pop().expect("native edit source")
            }
            None => self.read_history(runtime_id, &native_id)?,
        };
        let plan =
            self.resolve_read_edit_plan(&plan, &fresh, runtime.type_id, selection.as_ref())?;
        let HistoryOperationPlan::Native(point) = plan else {
            let work = self.prepare_translation(
                current.clone(),
                message_id,
                target_runtime_id,
                translation::TranslationAction::Edit(Box::new(translation::TranslatedEdit {
                    options,
                    turn,
                    staged,
                })),
            )?;
            return self.translated_edit(work, revision);
        };
        let first = point.starts_history();

        if !first || branching == Branching::Pi {
            let copy = self.prepare_edit_fork_copy(&fresh, point, selection.clone())?;
            if self.submission_scope(super::execution_workers::ExecutionCommandKind::Edit) {
                let fallback = self.prepare_translation(
                    current.clone(),
                    message_id,
                    target_runtime_id,
                    translation::TranslationAction::Edit(Box::new(translation::TranslatedEdit {
                        options: options.clone(),
                        turn: turn.clone(),
                        staged: staged.clone(),
                    })),
                );
                self.start_checked_edit(LiveOperation::ForkEdit, move || match copy.load() {
                    Ok(copy) => Ok(EditCompletion::Fork(
                        copy, current, revision, options, turn, staged,
                    )),
                    Err(error) if error.can_rebuild() => fallback?
                        .load()
                        .map(|loaded| EditCompletion::Translate(loaded, revision)),
                    Err(error) => Err(error.error),
                })?;
                return self.snapshot_result();
            }
            match copy.load() {
                Ok(copy) => {
                    self.install_fork_copy(copy)?;
                    return self.send_edited_fork(&current, options, turn, staged);
                }
                Err(error) if error.can_rebuild() => {
                    let work = self.prepare_translation(
                        current.clone(),
                        message_id,
                        target_runtime_id,
                        translation::TranslationAction::Edit(Box::new(
                            translation::TranslatedEdit {
                                options,
                                turn,
                                staged,
                            },
                        )),
                    )?;
                    return self.translated_edit(work, revision);
                }
                Err(error) => return Err(error.error),
            }
        }

        let source = self.session.key;
        self.focus_new();
        if let Err(error) = self.create_conversation(
            runtime_id,
            fresh.conversation.cwd.clone(),
            selection.clone(),
        ) {
            let _ = self.shutdown_active();
            self.session.unsubmitted_draft = None;
            self.focus_key(source);
            return Err(error);
        }
        self.send_edited_fork(&current, options, turn, staged)
    }

    pub(super) fn send_edited_fork(
        &mut self,
        current: &ConversationSnapshot,
        options: TurnOptions,
        turn: crate::ComposedTurn,
        staged: Option<super::attachments::StagedAttachments>,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        let runtime_id = self
            .session
            .projected()
            .map(|snapshot| snapshot.context_runtime_id.clone())
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        self.name_fork(current)?;
        let conversation = self
            .session
            .conversation_id()
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?
            .to_owned();
        self.bind_native_edit_input();
        self.send_fork_with_attachments(
            super::conversations::TurnRequest {
                question_id: None,
                submission_id: None,
                cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
                source_runtime_id: runtime_id.clone(),
                conversation_id: conversation,
                runtime_id,
                selection: options.selection().cloned(),
                turn,
            },
            options,
            staged,
        )
    }
}

impl CoreRuntime {
    fn send_edit_prompt(
        &mut self,
        prompt: EditPrompt,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        self.send_action(super::conversations::Prompt {
            cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
            message: Some(prompt.message),
            options: prompt.options,
            codex_mode: None,
            submission_id: None,
        })
    }
}

fn following_edit_turns(snapshot: &ConversationSnapshot) -> std::collections::HashMap<&str, u32> {
    let mut starts: std::collections::HashSet<&str> = snapshot
        .transcript_turns
        .iter()
        .map(|turn| turn.user_message_id.as_str())
        .collect();
    // A steer starts a new reading segment within the same execution.
    for record in snapshot
        .executions
        .records
        .iter()
        .filter(|record| record.has_native_membership())
    {
        let mut first = true;
        for id in &record.message_ids {
            if starts.contains(id.as_str()) {
                if !first {
                    starts.remove(id.as_str());
                }
                first = false;
            }
        }
    }
    let mut following = 0u32;
    snapshot
        .messages
        .iter()
        .rev()
        .filter_map(|message| {
            let id = message.id.as_str();
            let count = following;
            if starts.contains(id) {
                following = following.saturating_add(1);
            }
            (message.role == MessageRole::User).then_some((id, count))
        })
        .collect()
}

#[cfg(all(test, unix))]
mod tests;
