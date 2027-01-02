use super::*;
use crate::Failure;
use crate::config::{
    ConversationCutoff, ConversationHandoff, ConversationImport, ConversationLink,
    ConversationSegmentReference,
};
use crate::conversation::{ConversationSnapshot, Message, MessageBlock, MessageRole, ToolState};
use browsing::HistorySnapshot;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use velune_agent_runtime::creation::DataRetention;

mod delivery;
mod links;
mod management;
mod projection;
pub(super) use delivery::HandoffPlan;
pub(super) use projection::SealedHistory;

mod import;
pub(super) use import::{ContextImporter, ImportedHistory};

pub(super) struct LogicalProjection {
    pub link: ConversationLink,
    pub origin: ConversationSummary,
    pub prefix: Vec<Message>,
    pub gaps: BTreeMap<usize, SegmentGap>,
    pub retained_reply_ids: Vec<String>,
    pub work_notification_ids: Vec<String>,
    pub executions: velune_conversation::Executions,
    pub sealed_sources: BTreeMap<String, ConversationSnapshot>,
    pub retention: DataRetention,
}

impl LogicalProjection {
    pub(super) fn same_history(&self, other: &Self) -> bool {
        let Self {
            link,
            origin,
            prefix,
            gaps,
            retained_reply_ids,
            work_notification_ids,
            executions,
            // The prefix already contains the visible history from the retained native snapshots.
            sealed_sources: _,
            // The retention guard accounts for cached data ownership independently of visible history.
            retention: _,
        } = self;
        let Self {
            link: other_link,
            origin: other_origin,
            prefix: other_prefix,
            gaps: other_gaps,
            retained_reply_ids: other_retained_reply_ids,
            work_notification_ids: other_work_notification_ids,
            executions: other_executions,
            sealed_sources: _,
            retention: _,
        } = other;
        link == other_link
            && origin == other_origin
            && prefix == other_prefix
            && gaps == other_gaps
            && retained_reply_ids == other_retained_reply_ids
            && work_notification_ids == other_work_notification_ids
            && executions == other_executions
    }

    pub(super) fn require_history_through(&self, index: usize) -> Result<(), RuntimeError> {
        if let Some((_, gap)) = self.gaps.range(..=index).next() {
            return Err(gap.clone().into_error());
        }
        Ok(())
    }

    pub(super) fn verify_tail<'a>(
        &'a self,
        index: usize,
        messages: &'a [Message],
    ) -> Result<VerifiedSegment<'a>, SegmentGap> {
        if let Some(gap) = self.gaps.get(&index) {
            return Err(gap.clone());
        }
        verify_segment(&self.link.segments[index], messages)
    }

    pub(super) fn require_handoff_history(&self, messages: &[Message]) -> Result<(), RuntimeError> {
        let index = self.link.segments.len() - 1;
        self.require_history_through(index)?;
        self.verify_tail(index, messages)
            .map_err(SegmentGap::into_error)?;
        Ok(())
    }

    pub(super) fn has_history_gap(&self, messages: &[Message]) -> bool {
        !self.gaps.is_empty()
            || self
                .verify_tail(self.link.segments.len() - 1, messages)
                .is_err()
    }

    pub(super) fn active_segment(
        &self,
        native_id: &str,
    ) -> Option<(usize, &ConversationSegmentReference)> {
        let index = self.link.segments.len().checked_sub(1)?;
        let segment = &self.link.segments[index];
        (segment.native_conversation_id == native_id).then_some((index, segment))
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn prefix_digest(messages: &[Message]) -> Result<String, RuntimeError> {
    let content: Vec<_> = messages.iter().map(|m| (&m.role, &m.blocks)).collect();
    Ok(digest(&serde_json::to_vec(&content)?))
}

pub(super) fn prefix_digest_matches(
    messages: &[Message],
    expected: &str,
) -> Result<bool, RuntimeError> {
    if prefix_digest(messages)? == expected {
        return Ok(true);
    }
    if !messages.iter().any(|message| {
        message
            .blocks
            .iter()
            .any(|block| matches!(block, MessageBlock::RuntimeFailure { .. }))
    }) {
        return Ok(false);
    }
    let content: Vec<_> = messages
        .iter()
        .map(|message| {
            let blocks = if message
                .blocks
                .iter()
                .any(|block| matches!(block, MessageBlock::RuntimeFailure { .. }))
            {
                std::borrow::Cow::Owned(
                    message
                        .blocks
                        .iter()
                        .flat_map(|block| {
                            if let MessageBlock::RuntimeFailure { detail, .. } = block {
                                if let Some((text, error_type)) =
                                    detail.rsplit_once("\nClaude Code 错误类型：")
                                {
                                    vec![
                                        MessageBlock::Notice { text: text.into() },
                                        MessageBlock::Notice {
                                            text: format!("Claude Code 错误类型：{error_type}"),
                                        },
                                    ]
                                } else {
                                    vec![MessageBlock::Notice {
                                        text: detail.clone(),
                                    }]
                                }
                            } else {
                                vec![block.clone()]
                            }
                        })
                        .collect::<Vec<_>>(),
                )
            } else {
                std::borrow::Cow::Borrowed(message.blocks.as_slice())
            };
            (&message.role, blocks)
        })
        .collect();
    Ok(digest(&serde_json::to_vec(&content)?) == expected)
}

#[cfg(test)]
mod prefix_digest_tests {
    use super::*;

    fn messages(blocks: serde_json::Value) -> Vec<Message> {
        serde_json::from_value(serde_json::json!([{
            "id":"native-error","role":"system","completed":true,"blocks":blocks
        }]))
        .unwrap()
    }

    #[test]
    fn prefix_digest_accepts_exact_legacy_error_notices_without_weakening_content() {
        let old = messages(serde_json::json!([
            {"kind":"notice","text":"API Error: 503\nplease retry"},
            {"kind":"notice","text":"Claude Code 错误类型：overloaded_error"}
        ]));
        let current = messages(serde_json::json!([{
            "kind":"runtimeFailure","failure":"other",
            "detail":"API Error: 503\nplease retry\nClaude Code 错误类型：overloaded_error",
            "retry":{"kind":"recovered"}
        }]));
        let stored = "76471574235bc8bc97c1c298ebf67660acf3c55e507fb0a509c73b3dfcedd825";
        assert_eq!(prefix_digest(&old).unwrap(), stored);
        assert_ne!(prefix_digest(&current).unwrap(), stored);
        assert!(prefix_digest_matches(&current, stored).unwrap());
        assert!(prefix_digest_matches(&current, &prefix_digest(&current).unwrap()).unwrap());
        let mut changed = current.clone();
        changed[0].role = MessageRole::User;
        assert!(!prefix_digest_matches(&changed, stored).unwrap());
        let changed = messages(serde_json::json!([{
            "kind":"runtimeFailure","failure":"other","detail":"different upstream error","retry":null
        }]));
        assert!(!prefix_digest_matches(&changed, stored).unwrap());
        assert!(!prefix_digest_matches(&[], stored).unwrap());
    }

    #[test]
    fn prefix_digest_compatibility_preserves_tool_result_checks() {
        let old = messages(serde_json::json!([
            {"kind":"notice","text":"API Error"},
            {"kind":"tool","toolID":"call-1","title":"read","state":"completed","output":"original","conversation_id":null}
        ]));
        let current = messages(serde_json::json!([
            {"kind":"runtimeFailure","failure":"other","detail":"API Error","retry":null},
            {"kind":"tool","toolID":"call-1","title":"read","state":"completed","output":"original","conversation_id":null}
        ]));
        let stored = "054b362fa4df466ebb692106da061340a334b98c5e6716219455bbf51c1d29ef";
        assert_eq!(prefix_digest(&old).unwrap(), stored);
        assert!(prefix_digest_matches(&current, stored).unwrap());
        let mut changed = current;
        if let MessageBlock::Tool { output, .. } = &mut changed[0].blocks[1] {
            *output = Some("changed".into());
        }
        assert!(!prefix_digest_matches(&changed, stored).unwrap());
    }
}

pub(super) fn display_id(index: usize, id: &str) -> String {
    format!("segment-{index}:{id}")
}

pub(super) fn display_content_version(
    index: usize,
    mut version: velune_conversation::ContentVersion,
) -> velune_conversation::ContentVersion {
    version.segment = index as u32;
    version.message_id = display_id(index, &version.message_id);
    version
}

pub(super) fn namespace_associations(snapshot: &mut ConversationSnapshot, index: usize) {
    snapshot.executions.map_ids(&|id| display_id(index, id));
    for id in &mut snapshot.work_notification_ids {
        *id = display_id(index, id);
    }
    for confirmation in &mut snapshot.message_identity_confirmations {
        confirmation.previous_id = display_id(index, &confirmation.previous_id);
        confirmation.current_id = display_id(index, &confirmation.current_id);
    }
}

fn display_work_notifications(ids: &[String], displayed: &[Message], index: usize) -> Vec<String> {
    let visible: BTreeSet<_> = displayed
        .iter()
        .map(|message| message.id.as_str())
        .collect();
    ids.iter()
        .map(|id| display_id(index, id))
        .filter(|id| visible.contains(id.as_str()))
        .collect()
}

pub(super) fn append_displayed_segment(
    link: &ConversationLink,
    index: usize,
    prefix: &mut Vec<Message>,
    messages: Vec<Message>,
    boundary: impl FnOnce() -> Message,
) {
    let visible_segment = |message: &Message| {
        let (index, id) = editing::segment_message_id(&message.id, link.segments.len())?;
        (id != "boundary" && !link.segments[index].deleted).then_some(index)
    };
    if messages
        .iter()
        .any(|message| visible_segment(message) == Some(index))
        && let Some(previous) = prefix.iter().rev().find_map(visible_segment)
        && link.segments[previous].runtime_instance_id != link.segments[index].runtime_instance_id
    {
        prefix.push(boundary());
    }
    prefix.extend(messages);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SegmentGap(Failure);

const SEGMENT_GAP_ID: &str = "logical-history-gap:";

impl SegmentGap {
    fn validation(code: &str, reason: impl Into<String>) -> Self {
        let mut failure = Failure::new(velune_application_api::FailureClass::Defect, reason);
        failure.code = code.into();
        failure.phase = "history_segment_verification".into();
        Self(failure)
    }

    fn read(segment: &ConversationSegmentReference, error: RuntimeError) -> Self {
        Self(
            error
                .history_failure(
                    segment.runtime_instance_id.clone(),
                    velune_application_api::HistoryReadStage::LinkedSegment,
                    None,
                )
                .failure,
        )
    }

    pub(super) fn into_error(self) -> RuntimeError {
        let mut failure = self.0;
        failure.message.push_str("。请检查来源后重新打开会话。");
        RuntimeError::from(failure)
    }

    fn notice(&self, segment: &ConversationSegmentReference, index: usize) -> Message {
        let failure = &self.0;
        Message {
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
            completed: true,
            id: format!("{SEGMENT_GAP_ID}{index}"),
            role: MessageRole::System,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![MessageBlock::Notice {
                text: format!(
                    "第 {} 段（{}）不可读取（{} / {}）：{}。请检查来源后重新打开会话。",
                    index + 1,
                    segment.runtime_instance_id,
                    failure.phase,
                    failure.code,
                    failure.message,
                ),
            }],
        }
    }
}

pub(super) fn is_segment_gap(message: &Message) -> bool {
    message.role == MessageRole::System && message.id.starts_with(SEGMENT_GAP_ID)
}

pub(super) struct VerifiedSegment<'a> {
    reference: &'a ConversationSegmentReference,
    native: &'a [Message],
    imported: usize,
    handoff_request: Option<(usize, String)>,
}

pub(super) fn quoted_handoff(native_id: &str, body: &str) -> (ConversationHandoff, String) {
    let marker = digest(native_id.as_bytes());
    let payload = format!("<velune-context:{marker}>\n{body}\n</velune-context:{marker}>");
    let handoff = ConversationHandoff {
        marker,
        payload_digest: digest(payload.as_bytes()),
        user_message_ordinal: 0,
    };
    (handoff, payload)
}

pub(super) fn verify_segment<'a>(
    reference: &'a ConversationSegmentReference,
    messages: &'a [Message],
) -> Result<VerifiedSegment<'a>, SegmentGap> {
    let checked = |cutoff: &ConversationCutoff, messages: &'a [Message], code, reason| {
        verified_cutoff_prefix(cutoff, messages)
            .map_err(|error| SegmentGap::validation(code, format!("{reason}：{error}")))?
            .ok_or_else(|| {
                let message = if (messages.len() as u64) < cutoff.message_count {
                    format!(
                        "{reason}，需要 {} 条消息，实际只有 {} 条",
                        cutoff.message_count,
                        messages.len()
                    )
                } else {
                    format!("{reason}，摘要不匹配")
                };
                SegmentGap::validation(code, message)
            })
    };
    let native = match &reference.cutoff {
        Some(cutoff) => checked(
            cutoff,
            messages,
            "history_sealed_prefix_mismatch",
            "会话来源已改变，封存边界无法验证",
        )?,
        None => messages,
    };
    let imported = match &reference.imported {
        Some(imported) => checked(
            &imported.prefix,
            native,
            "history_import_prefix_mismatch",
            "会话导入前缀已改变",
        )?
        .len(),
        None => 0,
    };
    let mut handoff_request = None;
    if let Some(handoff) = &reference.handoff {
        let invalid = || {
            SegmentGap::validation(
                "history_handoff_payload_mismatch",
                "原生交接请求已改变，无法识别嵌入的上下文",
            )
        };
        let ordinal = usize::try_from(handoff.user_message_ordinal).map_err(|_| invalid())?;
        // A target created before submission may not yet contain the handoff request.
        if let Some((index, message)) = native[imported..]
            .iter()
            .enumerate()
            .filter(|(_, message)| message.role == MessageRole::User)
            .nth(ordinal)
        {
            let text: String = message
                .blocks
                .iter()
                .filter_map(|block| match block {
                    MessageBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            if digest(text.as_bytes()) != handoff.payload_digest {
                return Err(invalid());
            }
            let request = text
                .strip_prefix(&format!("<velune-context:{}>\n", handoff.marker))
                .and_then(|text| {
                    text.strip_suffix(&format!("\n</velune-context:{}>", handoff.marker))
                })
                .and_then(|payload| serde_json::from_str::<Value>(payload).ok())
                .and_then(|payload| payload["request"].as_str().map(str::to_owned))
                .ok_or_else(invalid)?;
            handoff_request = Some((index, request));
        }
    }
    Ok(VerifiedSegment {
        reference,
        native,
        imported,
        handoff_request,
    })
}

impl<'a> VerifiedSegment<'a> {
    pub(super) fn native_messages(&self) -> &'a [Message] {
        self.native
    }

    pub(super) fn visible_native_messages(&self) -> impl Iterator<Item = &'a Message> {
        self.native[self.imported..]
            .iter()
            .filter(|message| !self.reference.excluded_message_ids.contains(&message.id))
    }

    pub(super) fn display(self, index: usize) -> Vec<Message> {
        let segment = self.reference;
        let mut result = self.native[self.imported..].to_vec();
        if let Some((index, request)) = self.handoff_request {
            result[index].blocks = vec![MessageBlock::Text { text: request }];
        }
        result.retain(|message| !segment.excluded_message_ids.contains(&message.id));
        for message in &mut result {
            message.id = display_id(index, &message.id);
        }
        stamp_turn_runtime(&mut result, &segment.runtime_instance_id);
        if let Some(work_id) = segment
            .imported
            .as_ref()
            .and_then(|import| import.summary_work_id.as_deref())
        {
            result.insert(
                0,
                super::handoff_events::compaction_message(
                    work_id,
                    &super::handoff_events::HandoffCompactionState::Ready,
                ),
            );
        }
        result
    }
}

pub(super) fn verified_cutoff_prefix<'a>(
    cutoff: &ConversationCutoff,
    messages: &'a [Message],
) -> Result<Option<&'a [Message]>, RuntimeError> {
    let count = usize::try_from(cutoff.message_count)
        .map_err(|_| RuntimeError::invalid("会话截止位置无效"))?;
    let Some(prefix) = messages.get(..count) else {
        return Ok(None);
    };
    Ok(prefix_digest_matches(prefix, &cutoff.prefix_digest)?.then_some(prefix))
}

pub(super) fn stamp_turn_runtime(messages: &mut [Message], runtime_id: &str) {
    for message in messages
        .iter_mut()
        .filter(|message| message.role == MessageRole::User)
    {
        message
            .turn_settings
            .get_or_insert_default()
            .runtime_id
            .get_or_insert_with(|| runtime_id.to_owned());
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use velune_conversation::{
        ConversationTitle, ExecutionKind, MessageIdentityConfirmation, TurnOutcome,
    };
    #[test]
    fn logical_namespace_keeps_steer_outcomes_and_native_control_references() {
        let conversation = ConversationSummary {
            initiator: None,
            native_read_state: None,
            id: "pi:synthetic".into(),
            runtime_id: "pi".into(),
            title: ConversationTitle::Untitled,
            cwd: None,
            created_at_unix_ms: None,
            updated_at_unix_ms: None,
            native_activity: None,
            content_version: None,
            can_rename: false,
            can_delete: false,
            parent_conversation_id: None,
            fork_parent_id: None,
        };
        let mut snapshot = PiProjection::new(conversation).snapshot.unwrap();
        snapshot.messages = serde_json::from_value(json!([
            {"id":"native-user","role":"user","completed":true,"branch_point":"native-control","blocks":[]},
            {"id":"steer","role":"user","completed":true,"blocks":[]},
            {"id":"notice","role":"client","completed":true,"blocks":[{"kind":"text","text":"background complete"}]},
            {"id":"answer","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"done"}]}
        ])).unwrap();
        snapshot.work_notification_ids = vec!["notice".into()];
        snapshot.executions.begin(ExecutionKind::UserTurn, false);
        for message in &snapshot.messages {
            snapshot.executions.attach(&message.id);
        }
        snapshot.executions.finish(Some(TurnOutcome::Completed));
        let activity = snapshot.executions.current.as_ref().unwrap().id.clone();
        snapshot
            .message_identity_confirmations
            .push(MessageIdentityConfirmation {
                previous_id: "live-user".into(),
                current_id: "native-user".into(),
            });
        namespace_associations(&mut snapshot, 2);
        for message in &mut snapshot.messages {
            message.id = display_id(2, &message.id);
        }
        assert_eq!(
            snapshot.messages[0].branch_point.as_deref(),
            Some("native-control")
        );
        assert_eq!(snapshot.executions.current.as_ref().unwrap().id, activity);
        assert_eq!(
            snapshot.message_identity_confirmations[0].current_id,
            "segment-2:native-user"
        );
        let mut transcript = velune_agent_runtime::transcript::TranscriptProjection::default();
        transcript
            .apply(velune_agent_runtime::transcript::TranscriptEvent::ReplaceSnapshot(&snapshot));
        assert_eq!(snapshot.work_notification_ids, ["segment-2:notice"]);
        assert_eq!(transcript.turns().len(), 2);
        assert!(
            transcript.turns()[1].segments[0]
                .work_message_ids
                .contains(&"segment-2:notice".into())
        );
        assert!(!transcript.items().iter().any(|item| matches!(item,
            velune_conversation::TranscriptItem::Message { message_id, .. } if message_id == "segment-2:notice"
        )));
        assert!(
            transcript
                .turns()
                .iter()
                .all(|t| t.outcome == Some(TurnOutcome::Completed))
        );
    }
    #[test]
    fn logical_work_notifications_follow_only_visible_segment_messages() {
        let messages: Vec<Message> = serde_json::from_value(json!([
            {"id":"inside","role":"client","completed":true,"blocks":[]},
            {"id":"excluded","role":"client","completed":true,"blocks":[]},
            {"id":"outside","role":"client","completed":true,"blocks":[]}
        ]))
        .unwrap();
        let ids = messages
            .iter()
            .map(|message| message.id.clone())
            .collect::<Vec<_>>();
        let mut visible = messages[..2].to_vec();
        visible.retain(|message| message.id != "excluded");
        for message in &mut visible {
            message.id = display_id(3, &message.id);
        }
        assert_eq!(
            display_work_notifications(&ids, &visible, 3),
            ["segment-3:inside"]
        );
    }
}
