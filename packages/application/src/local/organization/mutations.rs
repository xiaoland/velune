use super::*;
use crate::{ConversationOrganizationChange, ConversationReference};
use velune_application_api::{
    DISPLAYED_ACTIVITY_CONFLICT, OrganizationEvidence, OrganizationItemResult,
    OrganizationItemStatus, OrganizationReceipt,
};

mod cohub_archive;
mod pins;
pub(crate) use cohub_archive::OrganizationStep;
use pins::PinWrite;

struct OrganizationBatch {
    plans: Vec<OrganizationPlan>,
    items: Vec<OrganizationItemResult>,
    next: crate::config::ConversationOrganization,
    changing_archive: bool,
}

struct OrganizationPlan {
    source: ListedSource,
    local_write: bool,
    native: Option<OrganizationNativeWrite>,
}

enum OrganizationNativeWrite {
    Pin(Box<PinWrite>),
    Read {
        config: Box<history::HistoryConfig>,
        runtime_id: String,
        receipt: velune_application_api::conversation::NativeReadState,
        read: bool,
    },
    Archive {
        archiving: bool,
    },
}

#[derive(Clone)]
pub(in crate::local) struct ArchiveBasis {
    id: String,
    generation: u64,
}

fn read_activity_conflict(message: &str) -> RuntimeError {
    let mut failure = crate::Failure::new(crate::FailureClass::Stale, message);
    failure.code = DISPLAYED_ACTIVITY_CONFLICT.into();
    RuntimeError::from(failure)
}

impl CoreRuntime {
    pub(crate) fn organize_conversations(
        &mut self,
        references: Vec<ConversationReference>,
        change: ConversationOrganizationChange,
    ) -> Result<OrganizationReceipt, RuntimeError> {
        if references.is_empty() {
            return Err(RuntimeError::invalid("没有选择会话"));
        }
        let targets = self.organization_targets(&references, &change, None)?;
        let items = self.apply_conversation_organization(&references, &targets, &change)?;
        let listing = if matches!(
            change,
            ConversationOrganizationChange::Archive | ConversationOrganizationChange::Unarchive
        ) {
            self.list()
        } else {
            Ok(self.cached_list())
        };
        let listed = self.listed_sources();
        for (source, _) in &targets {
            let summary = &source.summary;
            let now = listed.get(&summary.id).map(|source| self.listed(source));
            tracing::info!(target:"velune_application", event="conversation_organized", change=?change, conversation_id=%summary.id, runtime_id=%summary.runtime_id, marked_activity_unix_ms=?summary.updated_at_unix_ms, seen_activity_unix_ms=?self.marks(&summary.id).and_then(|marks| marks.seen_activity_unix_ms), listed_activity_unix_ms=?now.as_ref().and_then(|item| item.conversation.updated_at_unix_ms), unread=?now.as_ref().map(|item| item.unread));
        }
        let runtimes = targets
            .iter()
            .map(|(source, _)| source.summary.runtime_id.as_str());
        Ok(OrganizationReceipt {
            items,
            listing: super::super::conversation_listing(listing, runtimes),
        })
    }

    fn organization_targets(
        &self,
        references: &[ConversationReference],
        change: &ConversationOrganizationChange,
        supplied: Option<&BTreeMap<String, ListedSource>>,
    ) -> Result<Vec<(ListedSource, ListedConversation)>, RuntimeError> {
        let mut targets = Vec::new();
        let mut rebuilt_sources = None;
        // A directory snapshot belongs to one client view, but index updates are shared.
        let listed_history_is_current =
            self.last_listed.borrow().history_generation == self.list_index_generation();
        for reference in references {
            let address = self
                .conversation_source_address(&reference.runtime_id, &reference.conversation_id)?;
            let runtime_id = &address.source_runtime_id;
            let check_local_read = matches!(
                change,
                ConversationOrganizationChange::MarkRead
                    | ConversationOrganizationChange::NoteDisplayed { .. }
            ) && reference.native_read_state.is_none();
            let previously_listed = self
                .listed_sources()
                .get(&reference.conversation_id)
                .cloned();
            let awaiting_index = check_local_read
                && !listed_history_is_current
                && previously_listed
                    .as_ref()
                    .is_some_and(|source| source.summary.runtime_id == *runtime_id);
            let source = supplied
                .and_then(|sources| sources.get(&reference.conversation_id))
                .cloned()
                .or(previously_listed)
                .filter(|source| {
                    !check_local_read || (listed_history_is_current && !source.provisional)
                })
                .or_else(|| {
                    rebuilt_sources
                        .get_or_insert_with(|| match supplied {
                            Some(_) => {
                                self.cached_sources_with_archives(&self.archived_listing.borrow())
                            }
                            None => self.cached_sources(),
                        })
                        .iter()
                        .find(|source| {
                            source.summary.id == reference.conversation_id
                                && (check_local_read || !source.provisional)
                        })
                        .cloned()
                });
            let source = match source {
                Some(source) => Some(source),
                None => self.reach(
                    self.resolve_runtime_address(runtime_id)
                        .configured_instance()?,
                    &reference.conversation_id,
                )?,
            }
            .filter(|source| source.summary.runtime_id == *runtime_id)
            .ok_or_else(|| {
                if awaiting_index {
                    read_activity_conflict("会话已更新，请查看后重试")
                } else {
                    RuntimeError::not_found("会话", &reference.conversation_id)
                }
            })?;
            let listed = self.listed(&source);
            targets.push((source, listed));
        }
        Ok(targets)
    }

    pub(in crate::local) fn organize_indexed_conversation(
        &mut self,
        source: &ListedSource,
        change: ConversationOrganizationChange,
    ) -> Result<(), RuntimeError> {
        let listed = self.listed(source);
        let reference = ConversationReference {
            runtime_id: source.summary.runtime_id.clone(),
            conversation_id: source.summary.id.clone(),
            native_read_state: None,
            displayed_activity_unix_ms: None,
        };
        let items = self.apply_conversation_organization(
            &[reference],
            &[(source.clone(), listed)],
            &change,
        )?;
        match items
            .into_iter()
            .next()
            .expect("one organization item")
            .status
        {
            OrganizationItemStatus::Applied { .. } => Ok(()),
            OrganizationItemStatus::Rejected { failure }
            | OrganizationItemStatus::Unknown { failure }
            | OrganizationItemStatus::Partial {
                pending: failure, ..
            } => Err(failure.into()),
            OrganizationItemStatus::NotAttempted => unreachable!("single preflighted item"),
        }
    }

    fn apply_conversation_organization(
        &mut self,
        references: &[ConversationReference],
        targets: &[(ListedSource, ListedConversation)],
        change: &ConversationOrganizationChange,
    ) -> Result<Vec<OrganizationItemResult>, RuntimeError> {
        if let ConversationOrganizationChange::MoveToProject { path } = change {
            self.move_sessions_to_project(targets, path.as_deref())?;
        }
        let items = self.write_conversation_organization(references, targets, change)?;
        self.settle_unread_holds(targets, &items, change);
        Ok(items)
    }

    fn write_conversation_organization(
        &mut self,
        references: &[ConversationReference],
        targets: &[(ListedSource, ListedConversation)],
        change: &ConversationOrganizationChange,
    ) -> Result<Vec<OrganizationItemResult>, RuntimeError> {
        let mut batch = self.plan_organization(references, targets, change)?;
        for index in 0..batch.plans.len() {
            let plan = &batch.plans[index];
            let result = plan
                .native
                .as_ref()
                .map(|native| self.apply_organization_native(&plan.source.summary, native));
            if !self.record_organization_effect(&mut batch, index, result) {
                return Ok(batch.items);
            }
        }
        Ok(self.commit_organization_batch(batch, false))
    }

    /// Moving a conversation records a session override in the project library.
    /// `None` removes the override so the conversation follows its working directory again.
    pub(in crate::local) fn move_sessions_to_project(
        &mut self,
        targets: &[(ListedSource, ListedConversation)],
        project_id: Option<&str>,
    ) -> Result<(), RuntimeError> {
        let sessions = targets
            .iter()
            .map(|(source, _)| self.project_address(&source.summary.runtime_id, &source.summary.id))
            .collect();
        let selection = project_id.map(|id| velune_application_api::ProjectOverride::Assign {
            project_id: id.to_owned(),
        });
        self.change_project_membership(self.project_library().revision, sessions, selection)
    }

    fn plan_organization(
        &self,
        references: &[ConversationReference],
        targets: &[(ListedSource, ListedConversation)],
        change: &ConversationOrganizationChange,
    ) -> Result<OrganizationBatch, RuntimeError> {
        use OrganizationItemStatus as Status;
        let items: Vec<_> = references
            .iter()
            .map(|reference| OrganizationItemResult {
                runtime_id: reference.runtime_id.clone(),
                conversation_id: reference.conversation_id.clone(),
                status: Status::NotAttempted,
            })
            .collect();
        let mut next = self.organization.clone();
        let mut plans = Vec::with_capacity(targets.len());
        let now = unix_ms_now();
        let archiving = matches!(change, ConversationOrganizationChange::Archive);
        let changing_archive =
            archiving || matches!(change, ConversationOrganizationChange::Unarchive);
        let changing_read = matches!(
            change,
            ConversationOrganizationChange::MarkRead
                | ConversationOrganizationChange::NoteDisplayed { .. }
                | ConversationOrganizationChange::MarkUnread
        );
        for ((source, listed), reference) in targets.iter().zip(references) {
            let summary = &source.summary;
            if self.displayed_before_marked_unread(&summary.id, change) {
                plans.push(OrganizationPlan {
                    source: source.clone(),
                    local_write: false,
                    native: None,
                });
                continue;
            }
            if changing_read
                && let Some(native) = self.organization_read_plan(source, reference, change)?
            {
                plans.push(OrganizationPlan {
                    source: source.clone(),
                    local_write: false,
                    native: Some(native),
                });
                continue;
            }
            let native_archive = changing_archive && self.archives_natively(summary);
            let mut native = (native_archive && archiving != source.archived_natively)
                .then_some(OrganizationNativeWrite::Archive { archiving });
            let position = next
                .conversations
                .iter()
                .position(|marks| marks.conversation_id == summary.id);
            let committed = self
                .marks(&summary.id)
                .cloned()
                .unwrap_or_else(|| ConversationMarks {
                    conversation_id: summary.id.clone(),
                    ..Default::default()
                });
            let mut marks = position
                .map(|index| next.conversations[index].clone())
                .unwrap_or_else(|| committed.clone());
            match change {
                ConversationOrganizationChange::Pin | ConversationOrganizationChange::Unpin => {
                    let pin = matches!(change, ConversationOrganizationChange::Pin);
                    if pin && listed.archived {
                        return Err(RuntimeError::invalid("已归档的会话不能置顶"));
                    }
                    native = self.plan_pin(summary, pin)?;
                    if pin && native.is_none() && !self.native_pinned(summary) {
                        marks.pinned_at_unix_ms.get_or_insert(now);
                    } else {
                        // A second local pin would mask a later native unpin.
                        marks.pinned_at_unix_ms = None;
                    }
                }
                ConversationOrganizationChange::Archive => {
                    if !native_archive {
                        marks.archived_at_unix_ms.get_or_insert(now);
                    }
                    if let Some(id) = self.current_failure_id(summary) {
                        marks.dismissed_failures.insert(id);
                    }
                }
                ConversationOrganizationChange::Unarchive => marks.archived_at_unix_ms = None,
                ConversationOrganizationChange::MarkRead
                | ConversationOrganizationChange::NoteDisplayed { .. } => {
                    marks.marked_unread = false;
                    // The watermark only advances: an older listing cannot make shown content unread.
                    marks.seen_activity_unix_ms = marks
                        .seen_activity_unix_ms
                        .max(reference.displayed_activity_unix_ms);
                    if matches!(change, ConversationOrganizationChange::MarkRead)
                        && let Some(id) = self.current_failure_id(summary)
                    {
                        marks.dismissed_failures.insert(id);
                    }
                }
                ConversationOrganizationChange::MarkUnread => marks.marked_unread = true,
                // The library owns project membership; see `move_sessions_to_project`.
                ConversationOrganizationChange::MoveToProject { .. } => {}
            }
            let local_write = marks != committed;
            if local_write {
                if let Some(index) = position {
                    next.conversations[index] = marks;
                } else {
                    next.conversations.push(marks);
                }
            }
            plans.push(OrganizationPlan {
                source: source.clone(),
                local_write,
                native,
            });
        }

        Ok(OrganizationBatch {
            plans,
            items,
            next,
            changing_archive,
        })
    }

    fn record_organization_effect(
        &mut self,
        batch: &mut OrganizationBatch,
        index: usize,
        result: Option<Result<OrganizationEvidence, RuntimeError>>,
    ) -> bool {
        use OrganizationEvidence as Evidence;
        use OrganizationItemStatus as Status;
        let plan = &batch.plans[index];
        let evidence = match result {
            Some(Ok(evidence)) => evidence,
            Some(Err(error)) => {
                let unknown = error.delivery_unknown();
                let failure = crate::conversation_stage_failure("native", error);
                batch.items[index].status = if unknown {
                    Status::Unknown { failure }
                } else {
                    Status::Rejected { failure }
                };
                for (item, prior) in batch.items[..index].iter_mut().zip(&batch.plans) {
                    if prior.local_write && prior.native.is_some() {
                        item.status = Status::Partial {
                            evidence: Evidence::NativeApplied,
                            pending: crate::conversation_stage_failure(
                                "organization_store",
                                RuntimeError::invalid("批次已中止，本地变更未提交"),
                            ),
                        };
                    }
                }
                return false;
            }
            None if plan.local_write => return true,
            None => Evidence::AlreadySatisfied,
        };
        batch.items[index].status = Status::Applied { evidence };
        if batch.changing_archive {
            self.supersede_automatic_unarchive(&plan.source.summary.id);
        }
        true
    }

    fn commit_organization_batch(
        &mut self,
        batch: OrganizationBatch,
        from_worker: bool,
    ) -> Vec<OrganizationItemResult> {
        use OrganizationEvidence as Evidence;
        use OrganizationItemStatus as Status;
        let OrganizationBatch {
            mut items,
            plans,
            mut next,
            changing_archive,
        } = batch;
        if from_worker {
            // Publish only the field this worker owns. Other views may have
            // changed read marks or project membership while the request ran.
            let mut latest = self.organization.clone();
            for plan in plans.iter().filter(|plan| plan.local_write) {
                let id = &plan.source.summary.id;
                let Some(updated) = next
                    .conversations
                    .iter()
                    .find(|marks| &marks.conversation_id == id)
                else {
                    continue;
                };
                let marks = match latest
                    .conversations
                    .iter()
                    .position(|m| &m.conversation_id == id)
                {
                    Some(pos) => &mut latest.conversations[pos],
                    None => {
                        latest.conversations.push(ConversationMarks {
                            conversation_id: id.clone(),
                            ..Default::default()
                        });
                        latest.conversations.last_mut().unwrap()
                    }
                };
                if changing_archive {
                    marks.archived_at_unix_ms = updated.archived_at_unix_ms;
                } else {
                    marks.pinned_at_unix_ms = updated.pinned_at_unix_ms;
                }
            }
            next = latest;
        }
        next.conversations.retain(|marks| !marks.is_empty());
        let stored = if plans.iter().any(|plan| plan.local_write) {
            self.store_organization(next)
                .map_err(|error| crate::conversation_stage_failure("organization_store", error))
        } else {
            Ok(())
        };
        for (plan, item) in plans
            .iter()
            .zip(&mut items)
            .filter(|(plan, _)| plan.local_write)
        {
            item.status = match (&stored, plan.native.is_some()) {
                (Ok(()), true) => Status::Applied {
                    evidence: Evidence::NativeAndLocal,
                },
                (Ok(()), false) => Status::Applied {
                    evidence: Evidence::LocalCommitted,
                },
                (Err(pending), true) => Status::Partial {
                    evidence: Evidence::NativeApplied,
                    pending: pending.clone(),
                },
                (Err(failure), false) => Status::Rejected {
                    failure: failure.clone(),
                },
            };
            if changing_archive && plan.native.is_none() && stored.is_ok() {
                self.supersede_automatic_unarchive(&plan.source.summary.id);
            }
        }
        items
    }

    fn organization_read_plan(
        &self,
        source: &ListedSource,
        reference: &ConversationReference,
        change: &ConversationOrganizationChange,
    ) -> Result<Option<OrganizationNativeWrite>, RuntimeError> {
        let summary = &source.summary;
        let read = matches!(
            change,
            ConversationOrganizationChange::MarkRead
                | ConversationOrganizationChange::NoteDisplayed { .. }
        );
        if summary.read_state().is_none() && reference.native_read_state.is_none() {
            let observed = reference.displayed_activity_unix_ms;
            // Unread makes no claim about what was seen, so no version can invalidate it.
            if !read {
                return Ok(None);
            }
            if observed.is_none() {
                return Err(read_activity_conflict(
                    "缺少已展示的活动版本，请更新客户端或刷新会话后重试",
                ));
            }
            if observed
                .is_some_and(|seen| summary.updated_at_unix_ms != Some(seen) || source.provisional)
            {
                tracing::info!(target: "velune_application", event = "conversation_read_rejected",
                    conversation_id = %summary.id, runtime_id = %summary.runtime_id, change = ?change,
                    displayed_activity_unix_ms = ?observed, listed_activity_unix_ms = ?summary.updated_at_unix_ms,
                    provisional = source.provisional);
                return Err(read_activity_conflict("会话已更新，请查看后重试"));
            }
            return Ok(None);
        }
        let (owner, native) = self.native_segment(summary);
        let expected_id = format!("{owner}:{native}");
        let receipt = reference
            .native_read_state
            .as_ref()
            .filter(|receipt| receipt.conversation_id == expected_id)
            .ok_or_else(|| RuntimeError::invalid("会话已读状态已改变，请刷新后重试"))?;
        let (runtime_id, _) = receipt
            .conversation_id
            .split_once(':')
            .ok_or_else(|| RuntimeError::invalid("原生会话身份无效"))?;
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .configured_instance()?;
        if runtime.type_id != RuntimeKind::Codex166 {
            return Err(RuntimeError::invalid("此运行时没有原生已读状态"));
        }
        if summary.id != receipt.conversation_id && summary.read_state().is_none() {
            self.reach(runtime, &receipt.conversation_id)?
                .ok_or_else(|| RuntimeError::not_found("会话", &receipt.conversation_id))?;
        }
        Ok(Some(OrganizationNativeWrite::Read {
            config: Box::new(self.history_config(runtime)?),
            runtime_id: runtime_id.to_owned(),
            receipt: receipt.clone(),
            read,
        }))
    }

    fn apply_organization_native(
        &mut self,
        summary: &ConversationSummary,
        native: &OrganizationNativeWrite,
    ) -> Result<OrganizationEvidence, RuntimeError> {
        match native {
            OrganizationNativeWrite::Pin(write) => return self.finish_pin(write, write.run()?),
            OrganizationNativeWrite::Read {
                config,
                runtime_id,
                receipt,
                read,
            } => {
                let result = velune_agent_runtime::native::update_read_state(
                    config, runtime_id, receipt, *read,
                )
                .map_err(|error| {
                    if error.code() == "read_state_conflict" {
                        let mut failure = crate::Failure::new(
                            crate::FailureClass::Stale,
                            "会话已更新，未覆盖新的已读状态；请查看后重试",
                        );
                        failure.code = error.code().into();
                        RuntimeError::from(failure)
                    } else {
                        RuntimeError::runtime_operation("修改原生已读状态", error.into())
                    }
                })?;
                let unchanged = result.as_ref() == receipt;
                self.keep_native_read_state(&std::sync::Arc::new(result));
                if unchanged {
                    return Ok(OrganizationEvidence::AlreadySatisfied);
                }
            }
            OrganizationNativeWrite::Archive { archiving } => {
                if *archiving
                    && self
                        .resolve_runtime_address(&summary.runtime_id)
                        .configured_instance()?
                        .type_id
                        != RuntimeKind::Cohub
                {
                    if std::iter::once(&self.session)
                        .chain(&self.parked)
                        .any(|session| session.presents(&summary.id) && session.executing())
                    {
                        return Err(RuntimeError::invalid("请先停止正在执行的任务，再归档会话"));
                    }
                    self.for_each_session(|core| {
                        if core.session.presents(&summary.id)
                            && core.session.active_state.live().is_some()
                        {
                            core.invalidate_execution()?;
                            core.session.source = None;
                            if let Ok(Some(target)) = core.control_target() {
                                core.control_observations.invalidate(&target);
                            }
                        }
                        Ok(())
                    })?;
                }
                self.change_native_archive(summary, *archiving)?;
                self.reached.borrow_mut().remove(&summary.id);
            }
        }
        Ok(OrganizationEvidence::NativeApplied)
    }

    pub(in crate::local) fn forget_conversation(&mut self, id: &str) -> Result<(), RuntimeError> {
        self.supersede_automatic_unarchive(id);
        if !self
            .organization
            .conversations
            .iter()
            .any(|m| m.conversation_id == id)
            && !self.organization.generated_titles.contains_key(id)
        {
            return Ok(());
        }
        let mut next = self.organization.clone();
        next.conversations
            .retain(|marks| marks.conversation_id != id);
        next.generated_titles.remove(id);
        self.store_organization(next)
    }

    fn supersede_automatic_unarchive(&mut self, id: &str) {
        *self.archive_generations.entry(id.to_owned()).or_default() += 1;
        self.pending_unarchives.remove(id);
    }

    pub(in crate::local) fn capture_archive_basis(&mut self) -> Option<ArchiveBasis> {
        if self.session.side.is_some() {
            return None;
        }
        let id = self.session.conversation_id()?.to_owned();
        self.marks(&id)?.archived_at_unix_ms?;
        let generation = *self.archive_generations.get(&id).unwrap_or(&0);
        Some(ArchiveBasis { id, generation })
    }

    pub(in crate::local) fn apply_accepted_unarchive(
        &mut self,
        basis: Option<ArchiveBasis>,
    ) -> Result<(), String> {
        let Some(basis) = basis else { return Ok(()) };
        if self.archive_generations.get(&basis.id).unwrap_or(&0) != &basis.generation {
            return Ok(());
        }
        let id = &basis.id;
        let mut next = self.organization.clone();
        for marks in next
            .conversations
            .iter_mut()
            .filter(|m| &m.conversation_id == id)
        {
            marks.archived_at_unix_ms = None;
        }
        next.conversations.retain(|marks| !marks.is_empty());
        match self.store_organization(next) {
            Ok(()) => {
                self.supersede_automatic_unarchive(id);
                Ok(())
            }
            Err(error) => {
                self.pending_unarchives.insert(id.clone(), basis);
                Err(format!("无法保存解除归档，请单独重试解除归档：{error}"))
            }
        }
    }

    pub(in crate::local) fn with_unarchive_result<T>(
        result: Result<T, RuntimeError>,
        archive: Result<(), String>,
    ) -> Result<T, RuntimeError> {
        let Err(detail) = archive else { return result };
        match result {
            Err(RuntimeError::Contract(mut failure))
                if failure.code == "message_delivery_accepted" =>
            {
                failure.message.push_str(&format!("。{detail}"));
                Err(RuntimeError::Contract(failure))
            }
            Err(error) => Err(error),
            Ok(_) => {
                let mut failure = crate::Failure::new(
                    crate::FailureClass::Unavailable,
                    format!("输入已受理。{detail}"),
                )
                .with_code("message_delivery_accepted");
                failure.phase = "conversation_unarchive".into();
                Err(RuntimeError::from(failure))
            }
        }
    }

    pub(in crate::local) fn retry_pending_unarchive(&mut self, id: &str) {
        if let Some(basis) = self.pending_unarchives.remove(id) {
            let _ = self.apply_accepted_unarchive(Some(basis));
        }
    }

    pub(in crate::local) fn store_organization(
        &mut self,
        next: crate::config::ConversationOrganization,
    ) -> Result<(), RuntimeError> {
        self.repository.store_conversation_organization(&next)?;
        self.replace_organization(next);
        Ok(())
    }

    fn archives_natively(&self, summary: &ConversationSummary) -> bool {
        !self
            .conversation_links
            .iter()
            .any(|link| link.id == summary.id)
            && self
                .runtime_instances
                .iter()
                .find(|runtime| runtime.id == summary.runtime_id)
                .is_some_and(|runtime| {
                    velune_agent_runtime::version::variant(runtime.type_id)
                        .can_archive_conversations
                })
    }

    fn change_native_archive(
        &self,
        summary: &ConversationSummary,
        archiving: bool,
    ) -> Result<(), RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&summary.runtime_id)
            .configured_instance()?;
        let native_id = summary
            .id
            .strip_prefix(&format!("{}:", runtime.id))
            .ok_or_else(|| RuntimeError::invalid_conversation_id(&summary.id, &runtime.id))?;
        if runtime.type_id == RuntimeKind::Cohub {
            return self.archive_cohub_conversation(runtime, native_id, archiving);
        }
        let config = self.history_configuration(runtime)?;
        velune_agent_runtime::native::manage_thread_at(
            &config,
            native_id,
            if archiving {
                velune_agent_runtime::native::ThreadChange::Archive
            } else {
                velune_agent_runtime::native::ThreadChange::Unarchive
            },
        )
        .map_err(|error| {
            RuntimeError::runtime_operation(
                "Codex 原生归档失败；请检查运行时版本与目录后重试",
                error.into(),
            )
        })
    }
}
