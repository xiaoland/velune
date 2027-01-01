use super::*;
use velune_application_api::{
    ConversationDeletionReceipt, ConversationListing, ConversationRenameEffect,
    ConversationRenameReceipt, DeletionAssociation, DeletionEvidence, SegmentDeletion,
    SegmentEffect,
};

pub(in crate::local) enum NativeManagement {
    Renamed(Result<Box<ConfigurationSnapshot>, RuntimeError>),
    Deleted(DeletionEvidence, Result<(), RuntimeError>),
    DeletionAccepted(RuntimeError),
}

pub(in crate::local) fn rename_effect(error: RuntimeError) -> ConversationRenameEffect {
    let unknown = error.delivery_unknown();
    let failure = crate::conversation_stage_failure("native", error);
    if unknown {
        ConversationRenameEffect::Unknown { failure }
    } else {
        ConversationRenameEffect::Rejected { failure }
    }
}

pub(in crate::local) fn segment_effect(error: RuntimeError) -> SegmentEffect {
    let confirmation =
        matches!(&error, RuntimeError::Contract(failure) if failure.phase == "native_confirmation");
    let unknown = confirmation || error.delivery_unknown();
    let failure = if confirmation {
        error.into()
    } else {
        crate::conversation_stage_failure("native", error)
    };
    if unknown {
        SegmentEffect::Unknown { failure }
    } else {
        SegmentEffect::Rejected { failure }
    }
}

pub(in crate::local) fn deletion_confirmation_error(error: RuntimeError) -> RuntimeError {
    RuntimeError::from(crate::conversation_stage_failure(
        "native_confirmation",
        error,
    ))
}

pub(in crate::local) fn native_management_error(
    context: &str,
    error: velune_agent_runtime::LiveError,
) -> RuntimeError {
    RuntimeError::from(crate::conversation_stage_failure(
        "native",
        RuntimeError::runtime_operation(context, error),
    ))
}

#[derive(Clone, Copy)]
pub(in crate::local) enum ConversationChange<'a> {
    Rename(&'a str),
    Delete,
}

impl CoreRuntime {
    pub(crate) fn rename_conversation(
        &mut self,
        runtime_id: &str,
        id: &str,
        title: &str,
    ) -> Result<ConversationRenameReceipt, RuntimeError> {
        if let Some(link) = self.management_link(runtime_id, id)? {
            self.ensure_writer_reaped(runtime_id, id)?;
            return self.rename_link(link, title);
        }
        match self.manage_native_conversation(runtime_id, id, ConversationChange::Rename(title)) {
            Ok(NativeManagement::Renamed(listing)) => Ok(ConversationRenameReceipt {
                effect: ConversationRenameEffect::Applied,
                listing: conversation_listing(listing, [runtime_id]),
            }),
            Err(error) if native_failure(&error) => Ok(ConversationRenameReceipt {
                effect: rename_effect(error),
                listing: ConversationListing::NotAttempted,
            }),
            Err(error) => Err(error),
            Ok(NativeManagement::Deleted(..) | NativeManagement::DeletionAccepted(_)) => {
                unreachable!("rename requested")
            }
        }
    }

    pub(crate) fn delete_conversation(
        &mut self,
        runtime_id: &str,
        id: &str,
    ) -> Result<ConversationDeletionReceipt, RuntimeError> {
        self.ensure_writer_reaped(runtime_id, id)?;
        if self.session.holds_host_runtime() {
            return Err(RuntimeError::invalid(
                "请先停止正在执行的任务与子 Agent，再修改会话",
            ));
        }
        let mut result = if let Some(link) = self.management_link(runtime_id, id)? {
            self.delete_link(link)?
        } else {
            let (status, listing, cleanup_failures) =
                match self.manage_native_conversation(runtime_id, id, ConversationChange::Delete) {
                    Ok(NativeManagement::Deleted(evidence, refresh)) => {
                        let mut cleanup = Vec::new();
                        if let Err(error) = self.remove_agent_files(runtime_id, id, id) {
                            cleanup.push(crate::conversation_stage_failure(
                                "attachment_cleanup",
                                error,
                            ));
                        }
                        if let Err(error) = refresh {
                            cleanup
                                .push(crate::conversation_stage_failure("native_cleanup", error));
                        }
                        let listing = conversation_listing(self.list(), [runtime_id]);
                        (SegmentEffect::Deleted { evidence }, listing, cleanup)
                    }
                    Ok(NativeManagement::DeletionAccepted(error)) => (
                        SegmentEffect::Partial {
                            pending: crate::conversation_stage_failure(
                                "native_confirmation",
                                error,
                            ),
                        },
                        conversation_listing(self.list(), [runtime_id]),
                        Vec::new(),
                    ),
                    Err(error) if native_failure(&error) => (
                        segment_effect(error),
                        ConversationListing::NotAttempted,
                        Vec::new(),
                    ),
                    Err(error) => return Err(error),
                    Ok(NativeManagement::Renamed(_)) => unreachable!("delete requested"),
                };
            ConversationDeletionReceipt {
                segments: vec![SegmentDeletion {
                    runtime_id: runtime_id.to_owned(),
                    conversation_id: id.to_owned(),
                    status,
                }],
                association: DeletionAssociation::NotApplicable,
                listing,
                cleanup_failures,
            }
        };
        if result.complete() {
            if let Some(side_id) = self.side_chat_for_parent(id)
                && let Err(error) = self.discard_side_chat(&side_id)
            {
                result
                    .cleanup_failures
                    .push(crate::conversation_stage_failure(
                        "side_chat_cleanup",
                        error,
                    ));
            }
            if let Err(error) = self.forget_conversation(id) {
                result
                    .cleanup_failures
                    .push(crate::conversation_stage_failure(
                        "organization_cleanup",
                        error,
                    ));
            }
            self.discard_conversation_choices(id);
        }
        Ok(result)
    }

    pub(in crate::local) fn management_link(
        &self,
        runtime_id: &str,
        id: &str,
    ) -> Result<Option<crate::config::ConversationLink>, RuntimeError> {
        let link = self.conversation_links.iter().find(|link| link.id == id);
        if link.is_some_and(|link| {
            link.segments
                .first()
                .is_none_or(|segment| segment.runtime_instance_id != runtime_id)
        }) {
            return Err(RuntimeError::invalid("会话来源运行时不匹配"));
        }
        Ok(link.cloned())
    }

    pub(in crate::local) fn manage_native_conversation(
        &mut self,
        runtime_id: &str,
        id: &str,
        change: ConversationChange,
    ) -> Result<NativeManagement, RuntimeError> {
        self.ensure_writer_reaped(runtime_id, id)?;
        let deleting = matches!(change, ConversationChange::Delete);
        if deleting && self.session.holds_host_runtime() {
            return Err(RuntimeError::invalid(
                "请先停止正在执行的任务与子 Agent，再修改会话",
            ));
        }
        let source = self.conversation_source_address(runtime_id, id)?;
        let runtime_id = source.source_runtime_id.as_str();
        self.resolve_runtime_address(runtime_id)
            .require_available()?;
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .require_configured()?
            .instance()
            .clone();
        if runtime.type_id.uses_acp_client() {
            return if deleting {
                self.delete_acp_conversation(&runtime, id)
            } else {
                Err(RuntimeError::unsupported(
                    "通用 ACP 没有会话重命名接口".into(),
                ))
            };
        }
        let variant = velune_agent_runtime::version::variant(runtime.type_id);
        if (deleting && !variant.can_delete_conversations)
            || (!deleting && !variant.can_rename_conversations)
        {
            return Err(RuntimeError::invalid(
                "此运行时适配器尚未接入原生会话重命名与删除接口",
            ));
        }
        let title = match change {
            ConversationChange::Delete => None,
            ConversationChange::Rename(title) => Some(
                Some(title.trim())
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| RuntimeError::rejected_input("会话名称", "会话名称不能为空"))?,
            ),
        };
        let native_id = id
            .strip_prefix(&format!("{runtime_id}:"))
            .filter(|id| !id.is_empty())
            .ok_or_else(|| RuntimeError::invalid_conversation_id(id, runtime_id))?;
        if runtime.type_id == RuntimeKind::ClaudeCode && native_id.contains('/') {
            return Err(RuntimeError::invalid(
                "Claude Code 子 Agent 会话没有自己的名称",
            ));
        }
        if let Some(title) = title {
            let mut renamed_live = false;
            let projected = self.for_each_session(|core| {
                if core.session.execution_runtime_id() == Some(runtime_id)
                    && core
                        .session
                        .projected()
                        .is_some_and(|view| view.conversation.id == id)
                    && let Some(live) = core.session.active_state.live_mut()
                {
                    live.rename(title)
                        .map_err(|error| native_management_error("原生会话重命名失败", error))?;
                    renamed_live = true;
                    core.sync_projection()?;
                }
                Ok(())
            });
            if renamed_live {
                return Ok(NativeManagement::Renamed(
                    projected
                        .and_then(|()| {
                            if runtime.type_id == RuntimeKind::Pi {
                                Ok(self.list_after_live_rename(id, title))
                            } else {
                                self.list()
                            }
                        })
                        .map(Box::new),
                ));
            }
            projected?;
        }
        // Cohub renames the conversation by id; the helper rejects unknown ones, so
        // the history index is not read first on the owner thread.
        let cohub_rename = !deleting && runtime.type_id == RuntimeKind::Cohub;
        let mut listed_summary = if cohub_rename {
            None
        } else if deleting {
            self.deletion_summary(&runtime, id)
                .map_err(deletion_confirmation_error)?
        } else {
            self.conversation_summary(&runtime, id)?
        };
        if listed_summary.is_none() && !cohub_rename && runtime.type_id == RuntimeKind::Cohub {
            listed_summary = self.reach(&runtime, id)?.map(|source| source.summary);
        }
        let listed = cohub_rename || listed_summary.is_some();
        if deleting
            && !listed
            && runtime.type_id == RuntimeKind::Pi
            && matches!(self.session.active_state, ActiveState::Pi(_))
            && self.session.execution_runtime_id() == Some(runtime_id)
            && self
                .native_snapshot()
                .is_some_and(|snapshot| snapshot.conversation.id == id)
        {
            self.session.pi()?.invalidate_history();
            self.sync_projection()?;
            if self
                .native_snapshot()
                .is_some_and(|snapshot| snapshot.conversation.id == id)
                && let ActiveState::Pi(pi) = &self.session.active_state
                && let Some(path) = pi.session_file()
                && !self
                    .execution_context(&runtime)?
                    .target
                    .path_exists(path)
                    .map_err(|error| RuntimeError::context("原生草稿路径检查", error))?
            {
                self.invalidate_execution()?;
                self.ensure_writer_reaped(runtime_id, id)?;
                self.session.active_state = ActiveState::Empty;
                self.session.model_record_key = None;
                self.session.unsubmitted_draft = None;
                return Ok(NativeManagement::Deleted(
                    DeletionEvidence::LocalDraftDiscarded,
                    Ok(()),
                ));
            }
        }
        if !listed && deleting {
            if self
                .confirm_native_absence(&runtime, id)
                .map_err(|error| match &error {
                    RuntimeError::Contract(failure) if failure.code == "pi_session_ambiguous" => {
                        RuntimeError::from(crate::conversation_stage_failure("native", error))
                    }
                    _ => deletion_confirmation_error(error),
                })?
            {
                return Ok(NativeManagement::Deleted(
                    DeletionEvidence::ConfirmedAbsent,
                    Ok(()),
                ));
            }
            return Err(deletion_confirmation_error(RuntimeError::invalid(
                "当前运行时目录无法确认会话是否仍然存在",
            )));
        }
        let pi_source = if runtime.type_id == RuntimeKind::Pi {
            let config = self.pi_history_config(&runtime)?;
            let location = pi_location::PiLocation::resolve(&config, runtime_id, native_id)
                .map_err(|error| {
                    RuntimeError::from(crate::conversation_stage_failure("native", error))
                })?;
            Some((config, location))
        } else {
            None
        };
        if !listed {
            return Err(RuntimeError::invalid("此会话不在所选代理的历史目录中"));
        }
        let current = self
            .native_snapshot()
            .is_some_and(|snapshot| snapshot.conversation.id == id);
        if current && deleting {
            self.invalidate_execution()?;
            self.ensure_writer_reaped(runtime_id, id)?;
        }
        if let Some((config, location)) = pi_source {
            history::manage_pi(&config, location.path(), title).map_err(|error| {
                native_management_error(
                    "Pi 原生会话修改失败；请检查来源目录与文件权限后重试",
                    error.into(),
                )
            })?;
        } else if runtime.type_id == RuntimeKind::Cohub {
            self.rename_cohub_conversation(
                &runtime,
                native_id,
                title.expect("Cohub only renames"),
            )?;
        } else if runtime.type_id == RuntimeKind::ClaudeCode {
            let summary = listed_summary.expect("listed conversation");
            let cwd = summary
                .cwd
                .as_deref()
                .ok_or_else(|| RuntimeError::invalid("Claude Code 会话没有工作目录，无法重命名"))?;
            let config = self.history_configuration(&runtime)?;
            velune_agent_runtime::native::rename_claude_session_at(
                &config,
                native_id,
                Path::new(&cwd),
                title.expect("Claude Code deletes no sessions"),
            )
            .map_err(|error| {
                native_management_error(
                    "Claude Code 会话重命名失败；请检查运行时版本与目录后重试",
                    error.into(),
                )
            })?;
        } else {
            let config = self.history_configuration(&runtime)?;
            velune_agent_runtime::native::manage_thread_at(
                &config,
                native_id,
                title.map_or(
                    velune_agent_runtime::native::ThreadChange::Delete,
                    velune_agent_runtime::native::ThreadChange::Rename,
                ),
            )
            .map_err(|error| {
                native_management_error(
                    "Codex 原生会话修改失败；请检查运行时版本与目录后重试",
                    error.into(),
                )
            })?;
        }
        self.session.unsubmitted_draft = None;
        if deleting {
            if current {
                self.session.active_state = ActiveState::Empty;
                self.session.model_record_key = None;
            }
            let refresh = self.deletion_summary(&runtime, id).and_then(|summary| {
                if summary.is_none() && self.confirm_native_absence(&runtime, id)? {
                    Ok(())
                } else {
                    Err(RuntimeError::invalid("运行时目录尚未反映已确认的删除"))
                }
            });
            if let Err(error) = refresh {
                return Ok(NativeManagement::DeletionAccepted(error));
            }
            Ok(NativeManagement::Deleted(
                DeletionEvidence::NativeApplied,
                Ok(()),
            ))
        } else {
            let refresh = (|| {
                let summary = if runtime.type_id == RuntimeKind::Cohub {
                    self.reached.borrow_mut().remove(id);
                    self.reach(&runtime, id)?.map(|source| source.summary)
                } else {
                    self.conversation_summary(&runtime, id)?
                };
                let summary = summary
                    .filter(|summary| summary.title.display_text() == title.expect("rename title"))
                    .ok_or_else(|| RuntimeError::invalid("运行时目录尚未反映已确认的重命名"))?;
                if current {
                    let (summary, guard) = summary.into_retained()?.into_parts();
                    self.session.invalidate_history_cache_weight();
                    if let ActiveState::History(snapshot) = &mut self.session.active_state {
                        snapshot.snapshot.conversation = summary;
                        snapshot.retention = std::mem::take(&mut snapshot.retention).merge(guard);
                        snapshot.revision = snapshot.revision.saturating_add(1);
                    }
                }
                self.list()
            })();
            Ok(NativeManagement::Renamed(refresh.map(Box::new)))
        }
    }

    // Deletion and retry need current native state, including the Codex archive.
    pub(in crate::local) fn deletion_summary(
        &self,
        runtime: &RuntimeInstance,
        id: &str,
    ) -> Result<Option<browsing::SharedSummary>, RuntimeError> {
        self.reached.borrow_mut().remove(id);
        if runtime.type_id == RuntimeKind::Codex166 {
            self.refresh_codex_delete_archive(runtime)?;
        }
        self.conversation_summary(runtime, id)
    }

    // Called only after deletion_summary found no matching session.
    pub(in crate::local) fn confirm_native_absence(
        &self,
        runtime: &RuntimeInstance,
        id: &str,
    ) -> Result<bool, RuntimeError> {
        if !self.runtime_execution_enabled(runtime) {
            return Ok(false);
        }
        match runtime.type_id {
            RuntimeKind::Codex166 => Ok(self
                .scanned_history_ids(runtime)
                .is_some_and(|ids| ids.iter().all(|candidate| candidate != id))),
            RuntimeKind::Pi => {
                let native = id
                    .strip_prefix(&format!("{}:", runtime.id))
                    .ok_or_else(|| RuntimeError::invalid_conversation_id(id, &runtime.id))?;
                if let Some(sdk_id) = history::pi_session_id(native) {
                    return pi_location::PiLocation::find_by_sdk_id(
                        &self.pi_history_config(runtime)?,
                        &runtime.id,
                        sdk_id,
                    )
                    .map(|location| location.is_none());
                }
                if !Path::new(native).is_absolute() {
                    return Err(RuntimeError::invalid_conversation_id(id, &runtime.id));
                }
                self.execution_context(runtime)?
                    .target
                    .path_exists(Path::new(native))
                    .map(|exists| !exists)
                    .map_err(|error| RuntimeError::context("原生会话路径检查", error))
            }
            RuntimeKind::Acp | RuntimeKind::Devin => Ok(self
                .acp_capability_cache
                .borrow()
                .get(&runtime.id)
                .is_some_and(|capabilities| capabilities.list_sessions)
                && self
                    .scanned_history_ids(runtime)
                    .is_some_and(|ids| ids.iter().all(|candidate| candidate != id))),
            _ => Ok(false),
        }
    }

    fn refresh_codex_delete_archive(&self, runtime: &RuntimeInstance) -> Result<(), RuntimeError> {
        let source = self.runtime_source_key(runtime)?;
        let summaries = self.read_codex_projects(runtime, true)?;
        self.archived_listing.borrow_mut().insert(
            runtime.id.clone(),
            browsing::HistoryArchive { source, summaries },
        );
        Ok(())
    }
}

fn native_failure(error: &RuntimeError) -> bool {
    matches!(error, RuntimeError::Contract(failure) if matches!(failure.phase.as_str(), "native" | "native_confirmation"))
}
