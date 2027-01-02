use super::*;

fn single_target_alias(link: &ConversationLink) -> Option<&ConversationSegmentReference> {
    let [segment] = link.segments.as_slice() else {
        return None;
    };
    (link.id != segment.native_conversation_id
        && segment.cutoff.is_none()
        && segment.handoff.is_none())
    .then_some(segment)
}

impl CoreRuntime {
    pub(in crate::local) fn segment_available(
        &self,
        segment: &ConversationSegmentReference,
    ) -> bool {
        !segment.deleted && self.segment_runtime(segment).is_ok()
    }

    pub(in crate::local) fn segment_runtime(
        &self,
        segment: &ConversationSegmentReference,
    ) -> Result<&RuntimeInstance, RuntimeError> {
        let address = self.resolve_runtime_address(&segment.runtime_instance_id);
        if let crate::local::runtime_address::RuntimeAddress::Unknown(id) = address {
            return Err(Failure::new(
                crate::FailureClass::NotFound,
                format!(
                    "部分历史来自已不在配置中的代理（实例 ID：{}）",
                    id.escape_debug()
                ),
            )
            .with_code("history_linked_runtime_missing")
            .into());
        }
        let runtime = address.configured_instance()?;
        if !self.runtime_execution_enabled(runtime) {
            return Err(Failure::new(
                crate::FailureClass::Unavailable,
                format!("代理「{}」已停用，启用后可读取关联会话的历史", runtime.name),
            )
            .with_code("runtime_disabled")
            .into());
        }
        if runtime.type_id != segment.runtime_type_id {
            return Err(Failure::new(
                crate::FailureClass::Unavailable,
                format!("代理「{}」的类型已更改，无法读取原代理的历史", runtime.name),
            )
            .with_code("runtime_type_changed")
            .into());
        }
        Ok(runtime)
    }

    fn can_manage_native_segment(&self, id: &str, deleting: bool) -> bool {
        if self
            .resolve_runtime_address(id)
            .configured_instance()
            .is_ok_and(|runtime| {
                runtime.type_id.uses_acp_client() && self.runtime_execution_enabled(runtime)
            })
        {
            return deleting
                && self
                    .acp_capability_cache
                    .borrow()
                    .get(id)
                    .is_some_and(|capability| capability.delete_session);
        }
        self.resolve_runtime_address(id)
            .configured_instance()
            .ok()
            .filter(|r| self.runtime_execution_enabled(r))
            .map(|r| velune_agent_runtime::version::variant(r.type_id))
            .is_some_and(|v| {
                if deleting {
                    v.can_delete_conversations
                } else {
                    v.can_rename_conversations
                }
            })
    }

    pub(in crate::local) fn set_management_capabilities(&self, summary: &mut ConversationSummary) {
        if let Some(link) = self.conversation_links.iter().find(|l| l.id == summary.id) {
            summary.can_rename = link.segments.first().is_some_and(|s| {
                self.segment_available(s)
                    && self.can_manage_native_segment(&s.runtime_instance_id, false)
            });
            summary.can_delete = link.segments.iter().filter(|s| !s.deleted).all(|s| {
                self.segment_available(s)
                    && self.can_manage_native_segment(&s.runtime_instance_id, true)
            });
        } else {
            let claude_sub_agent = summary.parent_conversation_id.is_some()
                && self
                    .resolve_runtime_address(&summary.runtime_id)
                    .configured_instance()
                    .is_ok_and(|runtime| runtime.type_id == RuntimeKind::ClaudeCode);
            summary.can_rename =
                !claude_sub_agent && self.can_manage_native_segment(&summary.runtime_id, false);
            summary.can_delete = self.can_manage_native_segment(&summary.runtime_id, true);
        }
    }

    pub(in crate::local) fn linked_summaries(
        &self,
        native: Vec<browsing::SharedSummary>,
    ) -> Vec<browsing::SharedSummary> {
        if self.conversation_links.is_empty() {
            return native;
        }
        // Links see the summaries as listed before any link was applied, and each link
        // removes its segments from what the earlier links left behind.
        let original: HashMap<&str, &browsing::SharedSummary> = native
            .iter()
            .map(|summary| (summary.id.as_str(), summary))
            .collect();
        let mut positions = HashMap::<&str, Vec<usize>>::new();
        for (position, summary) in native.iter().enumerate() {
            positions
                .entry(summary.id.as_str())
                .or_default()
                .push(position);
        }
        let mut kept: Vec<Option<browsing::SharedSummary>> =
            native.iter().cloned().map(Some).collect();
        let mut linked_positions = HashMap::<String, Vec<usize>>::new();
        for link in &self.conversation_links {
            let Some((origin, remaining)) = link.segments.split_first() else {
                continue;
            };
            let summary = original
                .get(origin.native_conversation_id.as_str())
                .map(|summary| (*summary).clone())
                .unwrap_or_else(|| {
                    ConversationSummary {
                        initiator: None,
                        native_read_state: None,
                        id: link.id.clone(),
                        title: velune_conversation::ConversationTitle::Untitled,
                        runtime_id: origin.runtime_instance_id.clone(),
                        cwd: None,
                        created_at_unix_ms: None,
                        updated_at_unix_ms: None,
                        native_activity: None,
                        content_version: None,
                        can_rename: false,
                        can_delete: false,
                        parent_conversation_id: None,
                        fork_parent_id: None,
                    }
                    .into()
                });
            let segment = remaining.last().unwrap_or(origin);
            let tail = original
                .get(segment.native_conversation_id.as_str())
                .map(|summary| (*summary).clone());
            let unlisted_alias = tail.is_none() && single_target_alias(link).is_some();
            let addressed_tail =
                if tail.is_none() && segment.runtime_type_id == RuntimeKind::Codex166 {
                    self.resolve_runtime_address(&segment.runtime_instance_id)
                        .configured_instance()
                        .ok()
                        .and_then(|runtime| {
                            self.listed_summary(runtime, &segment.native_conversation_id)
                        })
                } else {
                    None
                };
            for segment in &link.segments {
                let id = segment.native_conversation_id.as_str();
                for position in positions
                    .get(id)
                    .into_iter()
                    .flatten()
                    .chain(linked_positions.get(id).into_iter().flatten())
                {
                    kept[*position] = None;
                }
            }
            linked_positions
                .entry(link.id.clone())
                .or_default()
                .push(kept.len());
            kept.push(Some(summary.project_link(
                &link.id,
                tail.as_ref().or(addressed_tail.as_ref()),
                remaining.len(),
                unlisted_alias,
            )));
        }
        kept.into_iter().flatten().collect()
    }

    pub(in crate::local) fn set_listed_management_capabilities(
        &self,
        summary: &mut ConversationSummary,
        unlisted_alias: bool,
    ) {
        self.set_management_capabilities(summary);
        if unlisted_alias
            && let Some(segment) = self
                .conversation_links
                .iter()
                .find(|link| link.id == summary.id)
                .and_then(single_target_alias)
        {
            summary.can_delete = self.segment_available(segment);
        }
    }

    pub(in crate::local) fn rename_link(
        &mut self,
        link: ConversationLink,
        title: &str,
    ) -> Result<velune_application_api::ConversationRenameReceipt, RuntimeError> {
        use crate::local::conversations::{ConversationChange, NativeManagement, rename_effect};
        use velune_application_api::{
            ConversationListing, ConversationRenameEffect, ConversationRenameReceipt,
        };
        let source = &link.segments[0];
        if !self.segment_available(source) {
            return Err(RuntimeError::invalid("关联会话的原生来源不可用"));
        }
        let listing = match self.manage_native_conversation(
            &source.runtime_instance_id,
            &source.native_conversation_id,
            ConversationChange::Rename(title),
        ) {
            Ok(NativeManagement::Renamed(listing)) => listing,
            Err(error) => {
                return Ok(ConversationRenameReceipt {
                    effect: rename_effect(error),
                    listing: ConversationListing::NotAttempted,
                });
            }
            Ok(NativeManagement::Deleted(..) | NativeManagement::DeletionAccepted(_)) => {
                unreachable!("rename requested")
            }
        };
        let listing = listing.and_then(|_| {
            if self
                .current_snapshot()
                .is_some_and(|snapshot| snapshot.conversation.id == link.id)
            {
                let (tail, projection) = self.read_link(&link)?;
                self.session.logical_projection = Some(projection);
                if self.session.active_state.live().is_none() {
                    self.session.set_history(tail);
                }
            }
            self.list()
        });
        Ok(ConversationRenameReceipt {
            effect: ConversationRenameEffect::Applied,
            listing: conversation_listing(
                listing,
                link.segments
                    .iter()
                    .map(|segment| segment.runtime_instance_id.as_str()),
            ),
        })
    }

    pub(in crate::local) fn delete_link(
        &mut self,
        mut link: ConversationLink,
    ) -> Result<velune_application_api::ConversationDeletionReceipt, RuntimeError> {
        use crate::local::conversations::{
            ConversationChange, NativeManagement, deletion_confirmation_error, segment_effect,
        };
        use velune_application_api::{
            ConversationDeletionReceipt, ConversationListing, DeletionAssociation,
            DeletionEvidence, SegmentDeletion, SegmentEffect,
        };
        let mut segments: Vec<_> = link
            .segments
            .iter()
            .map(|segment| SegmentDeletion {
                runtime_id: segment.runtime_instance_id.clone(),
                conversation_id: segment.native_conversation_id.clone(),
                status: if segment.deleted {
                    SegmentEffect::Deleted {
                        evidence: DeletionEvidence::PreviouslyConfirmed,
                    }
                } else {
                    SegmentEffect::NotAttempted
                },
            })
            .collect();
        for (segment, result) in link
            .segments
            .iter()
            .zip(&mut segments)
            .filter(|(segment, _)| !segment.deleted)
        {
            let prepared = self
                .resolve_runtime_address(&segment.runtime_instance_id)
                .configured_instance()
                .and_then(|runtime| self.refresh_acp_capabilities(runtime));
            if let Err(error) = prepared {
                result.status = SegmentEffect::Rejected {
                    failure: crate::conversation_stage_failure("preflight", error),
                };
            } else if segment.runtime_type_id.uses_acp_client()
                && !self
                    .acp_capability_cache
                    .borrow()
                    .get(&segment.runtime_instance_id)
                    .is_some_and(|capabilities| capabilities.list_sessions)
            {
                result.status = segment_effect(deletion_confirmation_error(RuntimeError::invalid(
                    "此 ACP Agent 不提供会话目录，无法安全确认关联分段的删除",
                )));
            }
        }
        // A single alias can be removed after a fresh absence check, even if its runtime
        // supports listing but offers no native deletion command.
        let absent_alias = if let Some(segment) =
            single_target_alias(&link).filter(|segment| self.segment_available(segment))
            && matches!(segments[0].status, SegmentEffect::NotAttempted)
        {
            let runtime = self
                .resolve_runtime_address(&segment.runtime_instance_id)
                .configured_instance()?;
            let absence = self
                .deletion_summary(runtime, &segment.native_conversation_id)
                .and_then(|summary| {
                    if summary.is_none() {
                        self.confirm_native_absence(runtime, &segment.native_conversation_id)
                    } else {
                        Ok(false)
                    }
                });
            match absence {
                Ok(absent) => absent,
                Err(error) => {
                    segments[0].status = segment_effect(deletion_confirmation_error(error));
                    false
                }
            }
        } else {
            false
        };
        if !absent_alias {
            for (segment, result) in link
                .segments
                .iter()
                .zip(&mut segments)
                .filter(|(_, result)| matches!(result.status, SegmentEffect::NotAttempted))
            {
                if !self.segment_available(segment)
                    || !self.can_manage_native_segment(&segment.runtime_instance_id, true)
                {
                    result.status = SegmentEffect::Rejected {
                        failure: crate::conversation_stage_failure(
                            "preflight",
                            RuntimeError::invalid(
                                "原生分段当前无法删除，请检查运行时启用状态与删除能力",
                            ),
                        ),
                    };
                }
            }
            if segments.iter().any(|result| {
                matches!(
                    result.status,
                    SegmentEffect::Rejected { .. } | SegmentEffect::Unknown { .. }
                )
            }) {
                return Ok(ConversationDeletionReceipt {
                    segments,
                    association: DeletionAssociation::Retained,
                    listing: ConversationListing::NotAttempted,
                    cleanup_failures: Vec::new(),
                });
            }
        }
        if self
            .current_snapshot()
            .is_some_and(|snapshot| snapshot.conversation.id == link.id)
        {
            self.invalidate_execution()?;
            let segment = &link.segments[0];
            self.ensure_writer_reaped(&segment.runtime_instance_id, &link.id)?;
            self.session.logical_projection = None;
            self.session.active_state = ActiveState::Empty;
            self.session.model_record_key = None;
        }
        let mut cleanup_failures = Vec::new();
        let mut changed = false;
        let mut accepted = false;
        for (segment, result) in link
            .segments
            .iter_mut()
            .zip(&mut segments)
            .filter(|(segment, _)| !segment.deleted)
        {
            let deletion = if absent_alias {
                Ok(NativeManagement::Deleted(
                    DeletionEvidence::ConfirmedAbsent,
                    Ok(()),
                ))
            } else {
                self.manage_native_conversation(
                    &segment.runtime_instance_id,
                    &segment.native_conversation_id,
                    ConversationChange::Delete,
                )
            };
            match deletion {
                Ok(NativeManagement::Deleted(evidence, refreshed)) => {
                    result.status = SegmentEffect::Deleted { evidence };
                    segment.deleted = true;
                    changed = true;
                    if let Err(error) = refreshed {
                        cleanup_failures
                            .push(crate::conversation_stage_failure("native_cleanup", error));
                    }
                    if let Err(error) = self.remove_agent_files(
                        &segment.runtime_instance_id,
                        &segment.native_conversation_id,
                        &link.id,
                    ) {
                        cleanup_failures.push(crate::conversation_stage_failure(
                            "attachment_cleanup",
                            error,
                        ));
                    }
                }
                Ok(NativeManagement::DeletionAccepted(error)) => {
                    accepted = true;
                    result.status = SegmentEffect::Partial {
                        pending: crate::conversation_stage_failure("native_confirmation", error),
                    };
                }
                Err(error) => result.status = segment_effect(error),
                Ok(NativeManagement::Renamed(_)) => unreachable!("delete requested"),
            }
        }
        let removed = link.segments.iter().all(|segment| segment.deleted);
        let mut association = DeletionAssociation::Retained;
        if changed || removed {
            let mut links = self.conversation_links.clone();
            let position = links
                .iter()
                .position(|existing| existing.id == link.id)
                .expect("resolved link");
            if removed {
                links.remove(position);
            } else {
                links[position] = link;
            }
            association = match self.store_links(links) {
                Ok(()) => DeletionAssociation::Committed { removed },
                Err(error) => DeletionAssociation::Pending {
                    failure: crate::conversation_stage_failure("association_store", error),
                },
            };
        }
        let listing = if changed || removed || accepted {
            conversation_listing(
                self.list(),
                segments.iter().map(|item| item.runtime_id.as_str()),
            )
        } else {
            ConversationListing::NotAttempted
        };
        Ok(ConversationDeletionReceipt {
            segments,
            association,
            listing,
            cleanup_failures,
        })
    }
}
