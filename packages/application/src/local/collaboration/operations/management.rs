use super::*;
use crate::local::organization::ListedSource;
use crate::{
    ConversationOrganizationChange as OrganizationChange, ListedConversation, ScheduledRun,
    ScheduledTarget, ScheduledTask, ScheduledTaskStatus, ScheduledTasksOperation,
};
use base64::{Engine, engine::general_purpose::STANDARD};

mod schedules;

mod background;
mod uploads;

fn check_revision(expected: &str, current: &str) -> Result<()> {
    if expected == current {
        Ok(())
    } else {
        Err(
            Error::new(Code::RevisionConflict, "对象已改变，请重新读取后重试")
                .with_details(json!({"current_revision": current})),
        )
    }
}

pub(crate) enum McpMutation {
    Fork(crate::local::editing::ForkRead),
    Edit(Box<McpEdit>, Option<crate::local::editing::EditRead>),
}

pub(crate) enum McpMutationPlan {
    Run(McpMutationReceipt, McpMutation),
    Reply(Result),
}

pub(crate) struct McpEdit {
    runtime: String,
    conversation: String,
    message: String,
    placement: crate::conversation::EditPlacement,
    revision: String,
    model: Option<crate::ModelSelection>,
    turn: crate::ComposedTurn,
}

pub(crate) struct McpMutationReceipt {
    principal: String,
    keys: Vec<String>,
    device: String,
    pub(crate) conversation: String,
}

impl CoreRuntime {
    pub(super) fn mcp_list_conversations(
        &self,
        caller: &McpCaller,
        filters: &api::Filters,
        runtime: Option<&str>,
    ) -> Result<(Vec<ListedConversation>, Option<Value>)> {
        if let Scope::Sessions(sessions) = &caller.scope {
            if let Some(uri) = &filters.agents_uri {
                return self
                    .mcp_scoped_agent_matches(caller, uri, runtime, Action::Read)
                    .map(|items| (items, None));
            }
            return sessions
                .iter()
                .filter(|(_, access)| access.read)
                .filter(|(id, _)| {
                    runtime
                        .is_none_or(|runtime| self.conversation_lookup_runtime(id) == Some(runtime))
                })
                .filter_map(|(id, _)| self.mcp_indexed_conversation(id).transpose())
                .map(|source| source.map(|source| self.listed(&source)))
                .collect::<Result<Vec<_>>>()
                .map(|items| (items, None));
        }
        if let Some(uri) = &filters.agents_uri {
            let result = self.resolve_agent_uri(uri, runtime).map_err(failure)?;
            let partial = history_gaps(&result.failures, &[]);
            return Ok((
                result
                    .conversations
                    .into_iter()
                    .filter(|item| caller.permits(&item.conversation.id, Action::Read))
                    .collect(),
                partial,
            ));
        }
        let (sources, evidence) = self.query_history(filters.archived, runtime, false, None);
        let partial = history_gaps(&evidence.failures, &evidence.pending);
        let mut items = BTreeMap::new();
        for source in sources.into_iter().filter(|source| !source.provisional) {
            items.insert(source.summary.id.clone(), self.listed(&source));
        }
        Ok((items.into_values().collect(), partial))
    }

    pub(super) fn mcp_indexed_conversation(&self, id: &str) -> Result<Option<ListedSource>> {
        self.resolve_listed_conversation(id).map_err(|error| {
            let cause = crate::Failure::from(error);
            Error::new(Code::Unavailable, "无法确认此会话的历史")
                .with_details(json!({"code":cause.code,"phase":cause.phase}))
        })
    }

    pub(super) fn mcp_listed_fact(&self, device: &str, item: &ListedConversation) -> Result {
        let mut fact = self.conversation_fact(device, &item.conversation, item.archived);
        fact["project"] = json!(item.project);
        fact["revision"] = json!(format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&fact).map_err(|_| invalid("无法编码会话修订"))?)
        ));
        Ok(fact)
    }

    pub(super) fn mcp_conversation(
        &mut self,
        caller: &McpCaller,
        device: &str,
        mut operation: api::Conversation,
    ) -> Result {
        caller.device_scope()?;
        let parsed = self.mcp_read_ref(caller, device, operation.reference(), Action::Read)?;
        let target = parsed.to_string();
        *operation.reference_mut() = target.clone();
        let (key, token) = match &mut operation {
            api::Conversation::CreateDraft {
                idempotency_key,
                submission_token,
                ..
            }
            | api::Conversation::Fork {
                idempotency_key,
                submission_token,
                ..
            }
            | api::Conversation::EditMessage {
                idempotency_key,
                submission_token,
                ..
            } => (idempotency_key.take(), submission_token.take()),
            _ => (None, None),
        };
        let fingerprint = digest(&Request::Conversation(operation.clone()))?;
        self.mcp_idempotent(caller, &target, key, token, &fingerprint, |core| {
            core.mcp_manage_conversation(caller, device, operation)
        })
    }

    pub(crate) fn prepare_mcp_mutation(
        &mut self,
        caller: &McpCaller,
        mut operation: api::Conversation,
    ) -> Result<McpMutationPlan> {
        caller.device_scope()?;
        let device = self.mcp_device()?;
        let reference = self.mcp_read_ref(caller, &device, operation.reference(), Action::Read)?;
        let Reference::Device {
            object: Object::Conversation(conversation),
            ..
        } = &reference
        else {
            return Err(invalid("需要 conversation_ref"));
        };
        let conversation = conversation.clone();
        let canonical = reference.to_string();
        *operation.reference_mut() = canonical.clone();
        let (key, token) = match &mut operation {
            api::Conversation::Fork {
                idempotency_key,
                submission_token,
                ..
            }
            | api::Conversation::EditMessage {
                idempotency_key,
                submission_token,
                ..
            } => (idempotency_key.take(), submission_token.take()),
            _ => unreachable!("MCP history mutation route"),
        };
        let keys = receipt_keys(key.as_deref(), token.as_deref())?;
        let fingerprint = digest(&Request::Conversation(operation.clone()))?;
        if let Admission::Prior(prior) =
            self.admit_mcp_receipt(caller, &canonical, &keys, token.as_deref(), &fingerprint)?
        {
            return Ok(McpMutationPlan::Reply(prior));
        }
        let home = self.session.key;
        let work = (|| {
            let source = self
                .mcp_indexed_conversation(&conversation)?
                .ok_or_else(missing)?;
            let runtime = &source.summary.runtime_id;
            self.mcp_open_for_mutation(runtime, &conversation)?;
            match operation {
                api::Conversation::Fork { message_id, .. } => self
                    .prepare_fork(runtime, &conversation, &message_id, false)
                    .map(McpMutation::Fork)
                    .map_err(failure),
                api::Conversation::EditMessage {
                    message_id,
                    placement,
                    expected_revision,
                    input,
                    options,
                    ..
                } => {
                    let edit = self.mcp_edit_input(
                        caller,
                        &device,
                        runtime,
                        &conversation,
                        &message_id,
                        placement,
                        &expected_revision,
                        input,
                        options,
                    )?;
                    let read = self
                        .prepare_edit_read(
                            runtime,
                            &conversation,
                            &message_id,
                            edit.placement,
                            None,
                            Some(&expected_revision),
                        )
                        .map_err(failure)?;
                    Ok(McpMutation::Edit(Box::new(edit), read))
                }
                _ => unreachable!("MCP history mutation route"),
            }
        })();
        self.focus_key(home);
        Ok(match work {
            Ok(work) => McpMutationPlan::Run(
                McpMutationReceipt {
                    principal: caller.principal.clone(),
                    keys,
                    device,
                    conversation,
                },
                work,
            ),
            Err(error) => McpMutationPlan::Reply(self.settle_mcp_receipt(
                &caller.principal,
                &keys,
                Err(error),
            )),
        })
    }

    pub(crate) fn dispatch_mcp_edit(
        &mut self,
        receipt: McpMutationReceipt,
        edit: McpEdit,
        loaded: Option<crate::local::editing::LoadedEditRead>,
        reply: Reply,
    ) {
        let home = self.session.key;
        self.focus_conversation(&receipt.conversation);
        self.set_edit_read(loaded);
        let (result, ticket) = self
            .dispatch_internal_execution(execution_workers::ExecutionCommandKind::Edit, |core| {
                core.apply_mcp_edit(edit)
            });
        self.set_edit_read(None);
        let target = self.session.conversation_id().map(str::to_owned);
        self.focus_key(home);
        if let Some(ticket) = ticket {
            self.collaboration.controls.insert(
                ticket,
                Control::Edit {
                    receipt,
                    target,
                    reply,
                },
            );
            return;
        }
        let result = result
            .map_err(failure)
            .and_then(|_| target.ok_or_else(missing));
        let _ = reply.send(self.finish_mcp_edit_receipt(receipt, result));
    }

    pub(super) fn finish_mcp_edit_receipt(
        &mut self,
        receipt: McpMutationReceipt,
        result: Result<String>,
    ) -> Result {
        let result = result.map(|id| {
            json!({
                "conversation_ref": conversation_ref(&receipt.device, &id),
                "state":"accepted",
            })
        });
        self.settle_mcp_receipt(&receipt.principal, &receipt.keys, result)
    }

    pub(crate) fn finish_mcp_fork(
        &mut self,
        receipt: &McpMutationReceipt,
        loaded: crate::local::editing::LoadedFork,
    ) -> Result<std::result::Result<crate::local::editing::ForkRead, Value>> {
        let home = self.session.key;
        self.focus_conversation(&receipt.conversation);
        let result = self
            .finish_fork(loaded)
            .map_err(failure)
            .and_then(|step| match step {
                crate::local::editing::ForkStep::Completed(_) => self
                    .mcp_conversation_receipt(&receipt.device, "forked")
                    .map(Err),
                crate::local::editing::ForkStep::Read(read) => Ok(Ok(read)),
            });
        self.focus_key(home);
        match result {
            Ok(Ok(read)) => Ok(Ok(read)),
            Ok(Err(fact)) => self
                .settle_mcp_receipt(&receipt.principal, &receipt.keys, Ok(fact))
                .map(Err),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn fail_mcp_mutation(
        &mut self,
        receipt: &McpMutationReceipt,
        error: Error,
    ) -> Result {
        self.settle_mcp_receipt(&receipt.principal, &receipt.keys, Err(error))
    }

    fn mcp_manage_conversation(
        &mut self,
        caller: &McpCaller,
        device: &str,
        operation: api::Conversation,
    ) -> Result {
        let target = target_on(device, operation.reference())?;
        if let api::Conversation::CreateDraft {
            cwd,
            project_ref,
            model,
            ..
        } = operation
        {
            let Object::Runtime(runtime) = target else {
                return Err(invalid("新会话需要 runtime_ref"));
            };
            self.resolve_runtime_address(&runtime)
                .configured_instance()
                .map_err(failure)?;
            let model = model
                .as_deref()
                .map(|name| self.collaboration_model(&runtime, name))
                .transpose()?;
            self.create_mcp_conversation(caller, &runtime, cwd, project_ref, model, None)?;
            return self.mcp_conversation_receipt(device, "draft");
        }
        let Object::Conversation(id) = target else {
            return Err(invalid("需要 conversation_ref"));
        };
        let source = self.mcp_indexed_conversation(&id)?.ok_or_else(missing)?;
        let runtime = &source.summary.runtime_id;
        let listed = self.listed(&source);
        let fact = self.mcp_listed_fact(device, &listed)?;
        let revision = fact["revision"].as_str().expect("conversation revision");
        let (if_revision, change) = match operation {
            api::Conversation::Rename {
                title, if_revision, ..
            } => {
                if let Some(expected) = if_revision {
                    check_revision(&expected, revision)?;
                }
                self.focus_existing(&id);
                self.rename_conversation(runtime, &id, &title)
                    .map_err(failure)?;
                return self.mcp_conversation_mutation_fact(device, &id);
            }
            api::Conversation::Archive { if_revision, .. } => {
                (if_revision, OrganizationChange::Archive)
            }
            api::Conversation::Restore { if_revision, .. } => {
                (if_revision, OrganizationChange::Unarchive)
            }
            api::Conversation::Move {
                if_revision,
                project_id,
                ..
            } => (
                if_revision,
                OrganizationChange::MoveToProject { path: project_id },
            ),
            api::Conversation::Fork { message_id, .. } => {
                self.mcp_open_for_mutation(runtime, &id)?;
                self.fork_message(runtime, &id, &message_id)
                    .map_err(failure)?;
                return self.mcp_conversation_receipt(device, "forked");
            }
            api::Conversation::EditMessage {
                message_id,
                placement,
                expected_revision,
                input,
                options,
                ..
            } => {
                self.mcp_open_for_mutation(runtime, &id)?;
                let edit = self.mcp_edit_input(
                    caller,
                    device,
                    runtime,
                    &id,
                    &message_id,
                    placement,
                    &expected_revision,
                    input,
                    options,
                )?;
                self.apply_mcp_edit(edit).map_err(failure)?;
                return self.mcp_conversation_receipt(device, "accepted");
            }
            api::Conversation::CreateDraft { .. } => unreachable!("draft handled above"),
        };
        if let Some(expected) = if_revision {
            check_revision(&expected, revision)?;
        }
        self.organize_indexed_conversation(&source, change)
            .map_err(failure)?;
        self.mcp_conversation_mutation_fact(device, &id)
    }

    fn mcp_conversation_mutation_fact(&self, device: &str, id: &str) -> Result {
        let source = self.mcp_indexed_conversation(id)?.ok_or_else(missing)?;
        let mut fact = self.mcp_listed_fact(device, &self.listed(&source))?;
        fact["conversation_ref"] = json!(conversation_ref(device, id));
        Ok(fact)
    }

    fn mcp_open_for_mutation(&mut self, _runtime: &str, id: &str) -> Result<()> {
        self.focus_existing(id).then_some(()).ok_or_else(missing)
    }

    fn mcp_conversation_receipt(&self, device: &str, state: &str) -> Result {
        let id = self.session.conversation_id().ok_or_else(missing)?;
        Ok(json!({"conversation_ref": conversation_ref(device, id), "state": state}))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The tool forwards the selected target, revision, and edit parameters"
    )]
    fn mcp_edit_input(
        &mut self,
        caller: &McpCaller,
        device: &str,
        runtime: &str,
        id: &str,
        message_id: &str,
        placement: api::EditPlacement,
        expected_revision: &str,
        input: api::Input,
        options: Option<api::EditOptions>,
    ) -> Result<McpEdit> {
        use crate::conversation::EditPlacement;
        let snapshot = self.current_snapshot().ok_or_else(missing)?;
        let placement = match placement {
            api::EditPlacement::InPlace => EditPlacement::InPlace,
            api::EditPlacement::Fork => EditPlacement::Fork,
        };
        let message = snapshot
            .messages
            .iter()
            .find(|message| message.id == message_id)
            .ok_or_else(|| Error::new(Code::NotFound, "没有这条消息"))?;
        let editing_runtime = self
            .mcp_editing_runtime(&snapshot, message_id, placement)
            .map_err(failure)?;
        let revision = self.edit_revision(&snapshot).ok_or_else(unsupported)?;
        check_revision(expected_revision, &revision)?;
        let options = options.unwrap_or_default();
        let new_attachments = input.attachments.unwrap_or_default();
        if input.text.len() > 128 * 1024 || new_attachments.len() > 32 {
            return Err(invalid("消息最多 128 KiB，最多追加 32 件附件"));
        }
        let new_paths = self.mcp_attachment_paths(caller, device, Some(id), &new_attachments)?;
        let mut attachments = self.mcp_retained_attachments(message)?;
        attachments.extend(new_paths);
        let model = options
            .model
            .as_deref()
            .map(|name| self.collaboration_model(&editing_runtime, name))
            .transpose()?;
        Ok(McpEdit {
            runtime: runtime.to_owned(),
            conversation: id.to_owned(),
            message: message_id.to_owned(),
            placement,
            revision: expected_revision.to_owned(),
            model,
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: input.text,
                attachments,
                effort: options.effort,
                permission_mode: options.permission_mode,
            },
        })
    }

    fn apply_mcp_edit(&mut self, edit: McpEdit) -> std::result::Result<(), RuntimeError> {
        self.edit_message_with_revision(
            &edit.runtime,
            &edit.conversation,
            &edit.message,
            edit.placement,
            None,
            Some(&edit.revision),
            edit.model,
            edit.turn,
            None,
        )
        .map(|_| ())
    }
}

pub(super) fn incomplete_history(
    failures: &[crate::HistoryFailure],
    pending: &[crate::SearchPending],
) -> Error {
    Error::new(Code::Unavailable, "部分会话历史未能读取，请重试")
        .with_details(history_gaps(failures, pending).unwrap_or_default())
}

fn history_gaps(
    failures: &[crate::HistoryFailure],
    pending: &[crate::SearchPending],
) -> Option<Value> {
    if failures.is_empty() && pending.is_empty() {
        return None;
    }
    let issues = failures
        .iter()
        .map(|issue| {
            json!({
                "runtime_id": issue.runtime_id, "stage": issue.stage,
                "code": issue.failure.code, "phase": issue.failure.phase,
            })
        })
        .collect::<Vec<_>>();
    let pending = pending
        .iter()
        .map(|gap| json!({"runtime_id":gap.runtime_id,"stage":gap.stage}))
        .collect::<Vec<_>>();
    Some(json!({"failures":issues,"pending":pending}))
}

#[cfg(test)]
mod tests;
