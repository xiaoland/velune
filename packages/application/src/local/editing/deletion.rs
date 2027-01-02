use super::*;

pub(in crate::local) enum DeletionCompletion {
    Portable(Box<PortableDeletion>),
    Pi {
        conversation: String,
        history: Box<browsing::LoadedHistory>,
    },
}

pub(in crate::local) struct PortableDeletion {
    current: ConversationSnapshot,
    revision: EditRevision,
    link: crate::config::ConversationLink,
    index: usize,
    message_id: String,
    truncate: bool,
    sources: Vec<browsing::HistorySnapshot>,
    verified: super::sources::LoadedEditSources,
    target: browsing::LoadedHistory,
    native_origins: BTreeMap<String, Vec<String>>,
    ownership: Option<velune_agent_runtime::import::ImportOwnership>,
    config: velune_agent_runtime::history::HistoryConfig,
}

impl CoreRuntime {
    pub(crate) fn prepare_delete_source_read(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
        expected_revision: &str,
    ) -> Result<Option<super::sources::EditSourceRead>, RuntimeError> {
        let source = self.conversation_source_address(runtime_id, conversation_id)?;
        let runtime_id = source.source_runtime_id.as_str();
        let current = self
            .current_snapshot()
            .filter(|snapshot| {
                snapshot.conversation.id == conversation_id
                    && snapshot.conversation.runtime_id == runtime_id
            })
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        let plan = self.deletion_plan(&current).operation(message_id, false);
        plan.target()?;
        if matches!(&plan, HistoryOperationPlan::Native(point) if point.pi_entry().is_some() && point.direct())
        {
            return Ok(None);
        }
        self.check_edit_revision(&current, Some(expected_revision))?;
        self.ensure_work_ended()?;
        self.require_input_access()?;
        self.prepare_edit_sources(&current).map(Some)
    }

    #[cfg(test)]
    pub(super) fn deletion_source(
        &self,
        snapshot: &ConversationSnapshot,
        message_id: &str,
    ) -> Option<(usize, Vec<String>)> {
        let plan = self.deletion_plan(snapshot).operation(message_id, false);
        match plan {
            HistoryOperationPlan::Native(point) => Some(point.into_target().into_source()),
            HistoryOperationPlan::Rebuild(target) => Some(target.into_source()),
            _ => None,
        }
    }

    pub(crate) fn delete_user_message(
        &mut self,
        runtime_id: &str,
        conversation_id: &str,
        message_id: &str,
        truncate: bool,
        expected_revision: &str,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        use sha2::{Digest, Sha256};
        let source = self.conversation_source_address(runtime_id, conversation_id)?;
        let runtime_id = source.source_runtime_id.as_str();
        let current = self
            .current_snapshot()
            .filter(|s| {
                s.conversation.id == conversation_id && s.conversation.runtime_id == runtime_id
            })
            .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
        let revision = self.check_edit_revision(&current, Some(expected_revision))?;
        let plan = self.deletion_plan(&current).operation(message_id, truncate);
        let tail_runtime = self
            .resolve_runtime_address(plan.target()?.runtime_id())
            .configured_instance()?
            .clone();
        if let HistoryOperationPlan::Native(point) = &plan
            && point.pi_entry().is_some()
            && point.direct()
            && let Some(result) = self.try_start_pi_mutation(
                &current,
                point,
                &tail_runtime,
                &revision,
                pi_async::PiMutation::Delete,
            )?
        {
            return Ok(result);
        }
        self.ensure_work_ended()?;
        self.require_input_access()?;
        let (index, native_message_ids) = match &plan {
            HistoryOperationPlan::Native(point) => point.source(),
            HistoryOperationPlan::Rebuild(target) => target.source(),
            _ => return Err(RuntimeError::invalid("这条消息当前不支持原生删除")),
        };
        let (link, sources, _) = match self.edit_read.take() {
            Some(LoadedEditRead::Sources(loaded)) => {
                self.finish_edit_sources(&current, loaded, None)?
            }
            Some(LoadedEditRead::Native(_)) => return Err(edit_history_changed("deletion_source")),
            None => self.read_edit_sources(&current, None)?,
        };
        let source = sources
            .last()
            .ok_or_else(|| RuntimeError::invalid("会话缺少原生来源"))?;
        let fresh_plan = self
            .deletion_plan_from_source(&current, source)
            .operation(message_id, truncate);
        if !fresh_plan.target()?.matches_source(source)
            || fresh_plan.target()?.source() != (index, native_message_ids.clone())
        {
            return Err(edit_history_changed("deletion_source"));
        }
        let runtime = self
            .resolve_runtime_address(&source.conversation.runtime_id)
            .configured_instance()?
            .clone();
        let native_id = source
            .conversation
            .id
            .strip_prefix(&format!("{}:", runtime.id))
            .ok_or_else(|| RuntimeError::invalid("原生会话身份无效"))?;
        let selection = self.session.model_selection.clone().flatten();
        self.prepare_with_selection(source.try_clone()?, selection.as_ref(), false)?;
        self.require_input_access()?;
        self.ensure_work_ended()?;
        let reads = self.prepare_edit_sources(&current)?;
        let target_read = self.prepare_history_read(&runtime.id, &source.conversation.id)?;
        let native_id = native_id.to_owned();
        let message_id = message_id.to_owned();
        if let HistoryOperationPlan::Native(point) = fresh_plan {
            if !point.revalidate(source) || !point.exact_pi_entry(source) {
                return Err(edit_history_changed("deletion_source"));
            }
            let config = self.pi_history_config(&runtime)?;
            self.invalidate_execution()?;
            self.backup_edit_links()?;
            let directory = self.options.home_directory.join("conversation-edits");
            let runtime_id = runtime.id.clone();
            let operation = move |_: &ActiveState| {
                let location = pi_location::PiLocation::resolve(&config, &runtime_id, &native_id)?;
                let digest = format!("{:x}", Sha256::digest(std::fs::read(location.path())?));
                reads
                    .load()?
                    .check_sources(&sources.iter().collect::<Vec<_>>())?;
                point.delete_pi(&config, location.path(), &digest, &directory)?;
                let history = target_read
                    .load()
                    .map_err(|error| RuntimeError::operation_completed(error.to_string()))?;
                Ok(DeletionCompletion::Pi {
                    conversation: current.conversation.id,
                    history: Box::new(history),
                })
            };
            self.run_history_deletion(operation)?;
        } else {
            let config = self.history_config(&runtime)?;
            let importer = self.context_importer(&runtime)?;
            let cwd = PathBuf::from(
                source
                    .conversation
                    .cwd
                    .as_deref()
                    .ok_or_else(|| RuntimeError::invalid("会话缺少工作目录"))?,
            );
            let managed = matches!(selection, Some(crate::ModelSelection::Managed { .. }));
            let perform = move |state: &ActiveState| -> Result<DeletionCompletion, RuntimeError> {
                let read = || {
                    let loaded = reads.load()?;
                    loaded.check_sources(&sources.iter().collect::<Vec<_>>())?;
                    Ok::<_, RuntimeError>(loaded)
                };
                let native = state
                    .live()
                    .and_then(LiveConversation::snapshot)
                    .ok_or_else(|| RuntimeError::invalid("原编辑连接已关闭"))?;
                if native.conversation.id != sources.last().expect("native tail").conversation.id {
                    return Err(edit_history_changed("prepared_source"));
                }
                read()?;
                let export = || {
                    if truncate {
                        velune_agent_runtime::history::export_context_before(
                            &config,
                            &native_id,
                            &native_message_ids[0],
                        )
                    } else if native_message_ids.is_empty() {
                        velune_agent_runtime::history::export_context(&config, &native_id)
                    } else {
                        velune_agent_runtime::history::export_context_without_many(
                            &config,
                            &native_id,
                            &native_message_ids,
                        )
                    }
                    .map_err(|error| RuntimeError::context("导出删除后的原生上下文", error))
                };
                let context = export()?;
                read()?;
                let continuation::ImportedHistory {
                    native_id,
                    native_origins,
                    ownership,
                } = importer.run(&cwd, &context, managed)?;
                let verify = (|| {
                    let target = target_read.with_native_id(native_id).load()?;
                    let verified = read()?;
                    if export()?.as_ref() != context.as_ref() {
                        return Err(RuntimeError::invalid(
                            "原生上下文已在删除期间改变，请刷新后重试",
                        ));
                    }
                    Ok((target, verified))
                })();
                let (target, verified) = match verify {
                    Ok(result) => result,
                    Err(error) => {
                        if let Some(owner) = ownership
                            && let Err(cleanup) =
                                velune_agent_runtime::import::cleanup_owned_import(&config, &owner)
                        {
                            return Err(RuntimeError::copy_created(format!(
                                "{error}；新副本无法清理：{cleanup}；恢复路径：{}",
                                owner.source_path().display()
                            )));
                        }
                        return Err(error);
                    }
                };
                Ok(DeletionCompletion::Portable(Box::new(PortableDeletion {
                    current,
                    revision,
                    link,
                    index,
                    message_id,
                    truncate,
                    sources,
                    verified,
                    target,
                    native_origins,
                    ownership,
                    config,
                })))
            };
            self.run_history_deletion(perform)?;
        }
        self.snapshot_result()
    }

    fn run_history_deletion(
        &mut self,
        operation: impl FnOnce(&ActiveState) -> Result<DeletionCompletion, RuntimeError>
        + Send
        + 'static,
    ) -> Result<(), RuntimeError> {
        use super::execution_workers::{ExecutionCommandKind, OperationOutcome};
        if self.submission_scope(ExecutionCommandKind::Delete) {
            self.start_live_operation_with_outcome(LiveOperation::Delete, move |state| {
                OperationOutcome::completed(operation(state).map(OperationCompletion::Delete))
            })
        } else {
            let result = operation(&self.session.active_state)?;
            self.finish_history_deletion(result)
        }
    }

    pub(in crate::local) fn finish_history_deletion(
        &mut self,
        operation: DeletionCompletion,
    ) -> Result<(), RuntimeError> {
        match operation {
            DeletionCompletion::Portable(deletion) => self.finish_portable_deletion(*deletion),
            DeletionCompletion::Pi {
                conversation,
                history,
            } => {
                if self.session.conversation_id() != Some(conversation.as_str()) {
                    return Err(RuntimeError::operation_completed(
                        "原会话已删除消息，当前会话已改变",
                    ));
                }
                let fresh = self.finish_history_read(*history)?;
                self.session.set_history(fresh);
                Ok(())
            }
        }
    }

    fn finish_portable_deletion(
        &mut self,
        operation: PortableDeletion,
    ) -> Result<(), RuntimeError> {
        let PortableDeletion {
            current,
            revision,
            mut link,
            index,
            message_id,
            truncate,
            sources,
            verified,
            target,
            native_origins,
            ownership,
            config,
        } = operation;
        let result = (|| {
            let displayed = self
                .current_snapshot()
                .ok_or_else(|| RuntimeError::invalid("会话未打开"))?;
            self.check_handoff_input(&displayed)?;
            self.check_edit_baseline(&displayed, &revision)?;
            self.require_input_access()?;
            self.ensure_work_ended()?;
            let (_, verified, _) = self.finish_edit_sources(&current, verified, None)?;
            let target = self.finish_history_read(target)?;
            self.append_deleted_tail(
                &mut link,
                &current,
                &sources,
                &target,
                index,
                &message_id,
                truncate,
                &native_origins,
            )?;
            let mut links = self.conversation_links.clone();
            links.retain(|l| l.id != link.id);
            links.push(link.clone());
            let (fresh, mut projection) = self.read_link_with(&link, |segment| {
                verified
                    .iter()
                    .chain(std::iter::once(&target))
                    .find(|history| history.conversation.id == segment.native_conversation_id)
                    .ok_or_else(|| RuntimeError::invalid("删除来源已改变"))?
                    .try_clone()
            })?;
            projection.require_handoff_history(&fresh.messages)?;
            projection.origin = current.conversation.clone();
            self.invalidate_execution()?;
            self.backup_edit_links()?;
            self.store_links(links)?;
            self.session.logical_projection = Some(projection);
            self.session.set_history(fresh);
            Ok(())
        })();
        if result.is_err()
            && let Some(owner) = ownership
        {
            let path = owner.source_path().display().to_string();
            if let Err(error) = std::thread::Builder::new().name("velune-delete-rollback".into()).spawn(move || {
                if let Err(error) = velune_agent_runtime::import::cleanup_owned_import(&config, &owner) {
                    tracing::warn!(target: "velune_application", event = "conversation_delete_rollback_failed", detail = %error);
                }
            }) {
                return Err(RuntimeError::invalid_message(format!("{}；新副本清理任务启动失败：{error}；恢复路径：{path}", result.unwrap_err())));
            }
        }
        result
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The durable link is updated from the source and the selected historical boundary together"
    )]
    fn append_deleted_tail(
        &self,
        link: &mut crate::config::ConversationLink,
        current: &ConversationSnapshot,
        sources: &[browsing::HistorySnapshot],
        target: &ConversationSnapshot,
        index: usize,
        message_id: &str,
        truncate: bool,
        native_origins: &BTreeMap<String, Vec<String>>,
    ) -> Result<(), RuntimeError> {
        use super::continuation::prefix_digest;
        use crate::config::ConversationCutoff;
        let source = sources.last().expect("native tail");
        let linked = self.link_of(&current.conversation.id).is_some();
        let selected_source = &sources[index];
        let display_native_id = if linked {
            message_id
                .strip_prefix(&format!("segment-{index}:"))
                .ok_or_else(|| RuntimeError::invalid("消息身份无效"))?
        } else {
            message_id
        };
        let boundary = selected_source
            .messages
            .iter()
            .position(|m| m.id == display_native_id && m.role == MessageRole::User)
            .ok_or_else(|| RuntimeError::invalid("用户消息来源已改变"))?;
        let old_tail = link.segments.last().expect("native tail").clone();
        let tail_index = link.segments.len() - 1;
        link.segments[tail_index].cutoff = Some(ConversationCutoff {
            message_count: source.messages.len() as u64,
            prefix_digest: prefix_digest(&source.messages)?,
        });
        if truncate {
            for segment in &mut link.segments[index + 1..] {
                segment.cutoff = Some(ConversationCutoff {
                    message_count: 0,
                    prefix_digest: prefix_digest(&[])?,
                });
                segment.imported = None;
            }
            link.segments[index].cutoff = Some(ConversationCutoff {
                message_count: boundary as u64,
                prefix_digest: prefix_digest(&selected_source.messages[..boundary])?,
            });
        } else {
            link.segments[index]
                .excluded_message_ids
                .push(display_native_id.to_owned());
        }
        let mut target_segment = self.segment_reference(target)?;
        target_segment.imported = Some(crate::config::ConversationImport {
            summary_work_id: None,
            prefix: ConversationCutoff {
                message_count: target.messages.len() as u64,
                prefix_digest: prefix_digest(&target.messages)?,
            },
        });
        let selected_at = current
            .messages
            .iter()
            .position(|m| m.id == message_id)
            .expect("selected user");
        for (position, message) in current
            .messages
            .iter()
            .enumerate()
            .filter(|(_, m)| m.role == MessageRole::User)
        {
            if message.id == message_id || (truncate && position >= selected_at) {
                continue;
            }
            let old_native_ids = old_tail
                .message_origins
                .get(&message.id)
                .cloned()
                .unwrap_or_else(|| {
                    let id = message
                        .id
                        .strip_prefix(&format!("segment-{tail_index}:"))
                        .unwrap_or(&message.id);
                    vec![id.to_owned()]
                });
            let mapped: Vec<String> = old_native_ids
                .iter()
                .flat_map(|id| native_origins.get(id).cloned().unwrap_or_default())
                .collect();
            let key = if linked {
                message.id.clone()
            } else {
                super::continuation::display_id(0, &message.id)
            };
            target_segment.message_origins.insert(key, mapped);
        }
        link.segments.push(target_segment);
        Ok(())
    }
}
