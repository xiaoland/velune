use super::*;

#[derive(Default)]
pub(in crate::local) struct SealedHistory {
    pub origin: Option<ConversationSummary>,
    pub prefix: Vec<Message>,
    pub retained_reply_ids: Vec<String>,
    pub work_notification_ids: Vec<String>,
    pub executions: velune_conversation::Executions,
}

impl SealedHistory {
    pub(in crate::local) fn append(
        &mut self,
        core: &CoreRuntime,
        link: &ConversationLink,
        index: usize,
        snapshot: &ConversationSnapshot,
    ) -> Result<(), SegmentGap> {
        let segment = &link.segments[index];
        if segment.deleted {
            return Ok(());
        }
        if segment.cutoff.is_none() {
            return Err(SegmentGap::validation(
                "history_segment_unsealed",
                "中间段缺少封存截止位置",
            ));
        }
        let verified = verify_segment(segment, &snapshot.messages)?;
        if link
            .segments
            .iter()
            .any(|segment| !segment.excluded_message_ids.is_empty())
        {
            let mut presentation =
                velune_agent_runtime::transcript::TranscriptProjection::default();
            presentation.apply(velune_agent_runtime::transcript::TranscriptEvent::Replace {
                messages: verified.native_messages(),
                executions: &snapshot.executions,
            });
            self.retained_reply_ids.extend(
                presentation
                    .turns()
                    .into_iter()
                    .filter_map(|turn| turn.last_reply().map(|reply| reply.message_id.clone()))
                    .map(|id| display_id(index, &id)),
            );
        }
        self.retained_reply_ids.extend(
            snapshot
                .retained_reply_ids
                .iter()
                .map(|id| display_id(index, id)),
        );
        let displayed = verified.display(index);
        if index == 0 {
            let mut summary = snapshot.conversation.clone();
            // The logical title belongs to the original conversation, even if
            // editing its first message seals the segment before that message.
            if summary.title.display_text_if_named().is_none() {
                summary
                    .title
                    .refresh(velune_conversation::first_user_text(&displayed));
            }
            self.origin = Some(summary);
        }
        self.work_notification_ids
            .extend(display_work_notifications(
                &snapshot.work_notification_ids,
                &displayed,
                index,
            ));
        let mut executions = snapshot.executions.clone();
        executions.map_ids(&|id| display_id(index, id));
        executions.retain(&displayed);
        self.executions.records.extend(executions.records);
        append_displayed_segment(link, index, &mut self.prefix, displayed, || {
            core.boundary_message(segment, index)
        });
        Ok(())
    }
}

impl CoreRuntime {
    pub(in crate::local) fn boundary_message(
        &self,
        segment: &ConversationSegmentReference,
        index: usize,
    ) -> Message {
        Message {
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
            completed: true,
            id: format!("segment-{index}:boundary"),
            role: MessageRole::System,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![MessageBlock::Notice {
                text: format!(
                    "已切换到 {}",
                    self.resolve_runtime_address(&segment.runtime_instance_id)
                        .configured_instance()
                        .map(|r| r.name.as_str())
                        .unwrap_or("不可用的运行时")
                ),
            }],
        }
    }
    pub(in crate::local) fn read_segment(
        &self,
        segment: &ConversationSegmentReference,
    ) -> Result<HistorySnapshot, RuntimeError> {
        self.read_segment_with(segment, |read| {
            self.finish_history_read(read.load_with_context(&segment.native_conversation_id, None)?)
        })
    }

    pub(in crate::local) fn read_segment_with(
        &self,
        segment: &ConversationSegmentReference,
        load: impl FnOnce(browsing::HistoryRead) -> Result<HistorySnapshot, RuntimeError>,
    ) -> Result<HistorySnapshot, RuntimeError> {
        self.with_segment_source(segment, Ok, load)
    }

    pub(in crate::local) fn with_segment_source<T>(
        &self,
        segment: &ConversationSegmentReference,
        retained: impl FnOnce(HistorySnapshot) -> Result<T, RuntimeError>,
        load: impl FnOnce(browsing::HistoryRead) -> Result<T, RuntimeError>,
    ) -> Result<T, RuntimeError> {
        if segment.runtime_type_id.uses_acp_client()
            && segment.cutoff.is_some()
            && let Some((source, retention)) = std::iter::once(&self.session)
                .chain(&self.parked)
                .filter_map(|session| session.logical_projection.as_ref())
                .find_map(|projection| {
                    projection
                        .sealed_sources
                        .get(&segment.native_conversation_id)
                        .map(|source| (source, &projection.retention))
                })
        {
            let retention = retention
                .try_clone()
                .map_err(|error| RuntimeError::context("sealed history credit", error))?;
            return retained(HistorySnapshot {
                snapshot: Box::new(source.clone()),
                retention,
                read_state_receipt: None,
                details_pending: false,
                legacy_codex: false,
                cohub_resume: None,
                source_revision: None,
            });
        }
        let runtime = self
            .resolve_runtime_address(&segment.runtime_instance_id)
            .configured_instance()?;
        if runtime.type_id.uses_acp_client() {
            let native_id = segment
                .native_conversation_id
                .strip_prefix(&format!("{}:", runtime.id))
                .ok_or_else(|| RuntimeError::invalid("ACP 会话引用"))?;
            let cwd = segment
                .cwd
                .as_deref()
                .map(Path::new)
                .ok_or_else(|| RuntimeError::invalid("ACP 会话关联缺少工作目录"))?;
            return load(self.prepare_acp_history(runtime, native_id, cwd)?);
        }
        let read = self.prepare_history_read(
            &segment.runtime_instance_id,
            &segment.native_conversation_id,
        )?;
        load(read)
    }

    pub(in crate::local) fn unavailable_tail_snapshot(
        segment: &ConversationSegmentReference,
    ) -> ConversationSnapshot {
        ConversationSnapshot {
            retained_reply_ids: Vec::new(),
            work_notification_ids: Vec::new(),
            revision: 1,
            context_runtime_id: segment.runtime_instance_id.clone(),
            conversation: ConversationSummary {
                initiator: None,
                native_read_state: None,
                id: segment.native_conversation_id.clone(),
                runtime_id: segment.runtime_instance_id.clone(),
                title: velune_conversation::ConversationTitle::Untitled,
                cwd: None,
                created_at_unix_ms: None,
                updated_at_unix_ms: None,
                native_activity: None,
                content_version: None,
                can_rename: false,
                can_delete: false,
                parent_conversation_id: None,
                fork_parent_id: None,
            },
            resource_id: None,
            model_record_key: None,
            run_state: RunState::Failed,
            pending_interactions: Vec::new(),
            follow_up: Default::default(),
            sub_agents: Vec::new(),
            collaborators: Vec::new(),
            executions: Default::default(),
            transcript_turns: Vec::new(),
            transcript_items: Vec::new(),
            transcript_outline: Vec::new(),
            transcript_message_identities: Vec::new(),
            message_identity_confirmations: Vec::new(),
            messages: vec![Message {
                turn_settings: None,
                turn_usage: None,
                branch_point: None,
                agent_source: None,
                phase: None,
                delivery: Default::default(),
                completed: true,
                id: "context-unavailable".into(),
                role: MessageRole::System,
                timestamp_unix_ms: None,
                timestamp_is_observed: false,
                blocks: vec![MessageBlock::Notice {
                    text: "当前运行时的原生会话尚不可读取，未自动重发。请修复来源后重新打开。"
                        .into(),
                }],
            }],
            actions: crate::conversation::ConversationActions {
                input_access: Default::default(),
                can_send: false,
                can_cancel: false,
                can_switch: true,
            },
        }
    }

    pub(in crate::local) fn read_link(
        &self,
        link: &ConversationLink,
    ) -> Result<(HistorySnapshot, LogicalProjection), RuntimeError> {
        self.read_link_with(link, |segment| self.read_segment(segment))
    }

    pub(in crate::local) fn read_link_with(
        &self,
        link: &ConversationLink,
        mut read: impl FnMut(&ConversationSegmentReference) -> Result<HistorySnapshot, RuntimeError>,
    ) -> Result<(HistorySnapshot, LogicalProjection), RuntimeError> {
        let mut retention = DataRetention::default();
        let sealed_sources = std::iter::once(&self.session)
            .chain(&self.parked)
            .filter_map(|session| session.logical_projection.as_ref())
            .filter(|projection| projection.link.id == link.id)
            .try_fold(BTreeMap::new(), |mut sources, projection| {
                let guard = projection.retention.try_clone().map_err(|error| {
                    RuntimeError::context("history sealed-source credit", error)
                })?;
                retention = std::mem::take(&mut retention).merge(guard);
                sources.extend(projection.sealed_sources.clone());
                Ok::<_, RuntimeError>(sources)
            })?;
        let mut sealed = SealedHistory::default();
        let mut tail = None;
        let mut tail_legacy_codex = false;
        let mut gaps = BTreeMap::new();
        for (index, segment) in link.segments.iter().enumerate() {
            let outcome = read(segment);
            if segment.deleted {
                continue;
            }
            let is_tail = index + 1 == link.segments.len() && segment.cutoff.is_none();
            let loaded = outcome.map_err(|error| SegmentGap::read(segment, error));
            let gap = match loaded {
                Ok(HistorySnapshot {
                    snapshot,
                    retention: guard,
                    legacy_codex,
                    ..
                }) => {
                    if is_tail {
                        if index == 0 {
                            sealed.origin = Some(snapshot.conversation.clone());
                        }
                        retention = retention.merge(guard);
                        tail = Some(snapshot);
                        tail_legacy_codex = legacy_codex;
                        continue;
                    }
                    match sealed.append(self, link, index, &snapshot) {
                        Ok(()) => {
                            retention = retention.merge(guard);
                            continue;
                        }
                        Err(gap) => gap,
                    }
                }
                Err(gap) => gap,
            };
            if is_tail {
                let mut unavailable = Self::unavailable_tail_snapshot(segment);
                unavailable.messages.clear();
                tail = Some(Box::new(unavailable));
            } else {
                sealed.prefix.push(gap.notice(segment, index));
            }
            tracing::warn!(
                target: "velune_application",
                event = "conversation_history_segment_gap",
                runtime_id = %segment.runtime_instance_id,
                segment_index = index,
                phase = %gap.0.phase,
                code = %gap.0.code,
            );
            gaps.insert(index, gap);
        }
        let tail = tail.ok_or_else(|| RuntimeError::invalid("关联会话没有可读取的当前原生段"))?;
        let mut origin = sealed
            .origin
            .or_else(|| {
                link.segments.first().map(|s| ConversationSummary {
                    id: s.native_conversation_id.clone(),
                    runtime_id: s.runtime_instance_id.clone(),
                    title: velune_conversation::ConversationTitle::Untitled,
                    cwd: None,
                    created_at_unix_ms: None,
                    updated_at_unix_ms: None,
                    native_activity: None,
                    content_version: None,
                    can_rename: false,
                    can_delete: false,
                    parent_conversation_id: None,
                    fork_parent_id: None,
                    initiator: None,
                    native_read_state: None,
                })
            })
            .ok_or_else(|| RuntimeError::invalid("关联会话缺少来源"))?;
        origin.id = link.id.clone();
        self.set_management_capabilities(&mut origin);
        let (tail_retention, projection_retention) = retention.split();
        Ok((
            HistorySnapshot {
                snapshot: tail,
                retention: tail_retention,
                read_state_receipt: None,
                details_pending: false,
                legacy_codex: tail_legacy_codex,
                cohub_resume: None,
                source_revision: None,
            },
            LogicalProjection {
                retention: projection_retention,
                retained_reply_ids: sealed.retained_reply_ids,
                work_notification_ids: sealed.work_notification_ids,
                link: link.clone(),
                origin,
                prefix: sealed.prefix,
                gaps,
                executions: sealed.executions,
                sealed_sources,
            },
        ))
    }

    pub(in crate::local) fn decorate_snapshot(
        &self,
        snapshot: ConversationSnapshot,
    ) -> ConversationSnapshot {
        self.decorate_snapshot_with(snapshot, self.session.logical_projection.as_ref())
    }

    pub(in crate::local) fn decorate_snapshot_with(
        &self,
        mut snapshot: ConversationSnapshot,
        projection: Option<&LogicalProjection>,
    ) -> ConversationSnapshot {
        snapshot.context_runtime_id = snapshot.conversation.runtime_id.clone();
        self.set_management_capabilities(&mut snapshot.conversation);
        let Some(projection) = projection else {
            return snapshot;
        };
        let Some((index, segment)) = projection.active_segment(&snapshot.conversation.id) else {
            return snapshot;
        };
        let messages = projection
            .verify_tail(index, &snapshot.messages)
            .map(|verified| verified.display(index));
        if let Ok(messages) = &messages {
            namespace_associations(&mut snapshot, index);
            snapshot.executions.retain(messages);
            snapshot.retained_reply_ids = snapshot
                .retained_reply_ids
                .iter()
                .map(|id| display_id(index, id))
                .collect();
        } else {
            snapshot.executions = Default::default();
            snapshot.work_notification_ids.clear();
            snapshot.retained_reply_ids.clear();
            snapshot.transcript_turns.clear();
            snapshot.transcript_items.clear();
            snapshot.transcript_outline.clear();
            snapshot.transcript_message_identities.clear();
            snapshot.message_identity_confirmations.clear();
            snapshot.conversation.native_read_state = None;
            snapshot.actions.can_send = false;
            snapshot.actions.input_access = velune_conversation::InputAccess::ReadOnly;
        }
        snapshot
            .work_notification_ids
            .extend(projection.work_notification_ids.iter().cloned());
        snapshot
            .retained_reply_ids
            .extend(projection.retained_reply_ids.iter().cloned());
        snapshot
            .executions
            .records
            .extend(projection.executions.records.clone());
        let activity = snapshot.conversation.updated_at_unix_ms;
        let content_version = snapshot.conversation.content_version.take();
        if index == 0 {
            snapshot.conversation.id = projection.link.id.clone();
            if messages.is_err() {
                snapshot.conversation.title.refresh(None);
            }
        } else {
            let receipt = snapshot.conversation.native_read_state.clone();
            snapshot.conversation = projection.origin.clone();
            snapshot.conversation.native_read_state = receipt;
        }
        snapshot.conversation.updated_at_unix_ms =
            activity.or(snapshot.conversation.updated_at_unix_ms);
        snapshot.conversation.content_version = if messages.is_ok() {
            content_version.map(|version| super::display_content_version(index, version))
        } else {
            None
        };
        self.set_management_capabilities(&mut snapshot.conversation);
        snapshot.messages = projection.prefix.clone();
        match messages {
            Ok(messages) => {
                append_displayed_segment(
                    &projection.link,
                    index,
                    &mut snapshot.messages,
                    messages,
                    || self.boundary_message(segment, index),
                );
            }
            Err(gap) => snapshot.messages.push(gap.notice(segment, index)),
        }
        let visible: BTreeSet<_> = snapshot
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect();
        snapshot
            .work_notification_ids
            .retain(|id| visible.contains(id.as_str()));
        snapshot
    }

    pub(in crate::local) fn projected_conversation_message_id(
        &self,
        native_id: &str,
        id: &str,
    ) -> String {
        self.session
            .logical_projection
            .as_ref()
            .and_then(|projection| projection.active_segment(native_id))
            .map_or_else(|| id.to_owned(), |(index, _)| display_id(index, id))
    }
}
