use super::*;

impl CoreRuntime {
    pub(in crate::local::collaboration::operations) fn mcp_schedule(
        &mut self,
        caller: &McpCaller,
        device: &str,
        operation: api::Schedule,
    ) -> Result {
        caller.device_scope()?;
        use api::Schedule::*;
        let schedule_id = |raw| match target_on(device, raw)? {
            Object::Schedule(id) => Ok(id),
            _ => Err(invalid("需要 schedule_ref")),
        };
        let (id, expected) = match &operation {
            Create { definition, target } => {
                let target = self.mcp_schedule_target(caller, device, target.as_ref(), None)?;
                let task = self.mcp_build_schedule(definition.clone(), target, None)?;
                let task = self.save_scheduled_task(task).map_err(failure)?;
                return Ok(Self::mcp_schedule_fact(device, &task));
            }
            Update {
                schedule_ref,
                if_revision,
                ..
            }
            | Pause {
                schedule_ref,
                if_revision,
            }
            | Enable {
                schedule_ref,
                if_revision,
            }
            | RunOnce {
                schedule_ref,
                if_revision,
                ..
            }
            | Delete {
                schedule_ref,
                if_revision,
            } => (schedule_id(schedule_ref)?, if_revision.clone()),
        };
        let canonical = reference(device, Object::Schedule(id.clone()));
        if let RunOnce {
            idempotency_key,
            submission_token,
            ..
        } = operation
        {
            return self.mcp_run_schedule(
                caller,
                device,
                &id,
                &canonical,
                &expected,
                idempotency_key.as_deref(),
                submission_token.as_deref(),
            );
        }
        let current = self.mcp_checked_schedule(&id, &expected)?;
        match operation {
            Update {
                definition, target, ..
            } => {
                let target = self.mcp_schedule_target(
                    caller,
                    device,
                    target.as_ref(),
                    Some(&current.target),
                )?;
                let task = self.mcp_build_schedule(definition, target, Some(current))?;
                let saved = self.save_scheduled_task(task).map_err(failure)?;
                Ok(Self::mcp_schedule_fact(device, &saved))
            }
            Pause { .. } | Enable { .. } => {
                let state = self
                    .scheduled_tasks(ScheduledTasksOperation::SetEnabled {
                        id: id.clone(),
                        revision: current.revision,
                        enabled: matches!(operation, Enable { .. }),
                    })
                    .map_err(failure)?;
                let task = state
                    .tasks
                    .iter()
                    .find(|task| task.id == id)
                    .ok_or_else(schedule_missing)?;
                Ok(Self::mcp_schedule_fact(device, task))
            }
            Delete { .. } => {
                self.scheduled_tasks(ScheduledTasksOperation::Delete {
                    id,
                    revision: current.revision,
                })
                .map_err(failure)?;
                Ok(json!({"schedule_ref": canonical, "state": "deleted"}))
            }
            Create { .. } | RunOnce { .. } => unreachable!("handled above"),
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The tool forwards schedule identity, authorization, and run options"
    )]
    fn mcp_run_schedule(
        &mut self,
        caller: &McpCaller,
        device: &str,
        id: &str,
        canonical: &str,
        expected: &str,
        key: Option<&str>,
        token: Option<&str>,
    ) -> Result {
        let keys = receipt_keys(key, token)?;
        if keys.is_empty() {
            return Err(invalid("运行一次需要 idempotency_key 或 submission_token"));
        }
        let fingerprint = digest(&("schedule_run_once", canonical, expected))?;
        let (admission, effect) = self
            .collaboration
            .ledger
            .as_mut()
            .expect("opened")
            .admit_effect(
                &caller.principal,
                &keys,
                &fingerprint,
                token.map(|token| (token, canonical)),
                true,
            )?;
        let start = |core: &mut Self, effect: Option<&str>| {
            let task = core.mcp_checked_schedule(id, expected)?;
            core.run_scheduled_task(&task, effect).map_err(failure)
        };
        let runs = match admission {
            Admission::New => start(self, effect.as_deref()),
            Admission::Prior(Err(error)) if error.code == Code::OutcomeUnknown => {
                let Some(effect) = effect else {
                    return Err(error);
                };
                let runs = self
                    .scheduled_tasks
                    .manual_runs(id, &effect)
                    .map_err(failure)?;
                if runs.is_empty() {
                    start(self, Some(&effect))
                } else {
                    Ok(runs)
                }
            }
            Admission::Prior(prior) => return prior,
        };
        let result = runs.and_then(|runs| {
            let refs = runs.iter().map(|run| schedule_run_ref(device, run)).collect::<Vec<_>>();
            let first = refs.first().ok_or_else(|| Error::new(Code::Busy, "该触发已存在"))?;
            Ok(json!({"schedule_ref": canonical, "run_ref": first, "run_refs": refs, "state": "accepted"}))
        });
        self.collaboration
            .ledger
            .as_mut()
            .expect("opened")
            .settle(&caller.principal, &keys, &result)
            .map_err(|_| ledger::unknown())?;
        result
    }

    fn mcp_schedule_target(
        &self,
        caller: &McpCaller,
        device: &str,
        target: Option<&api::ScheduleTarget>,
        saved: Option<&ScheduledTarget>,
    ) -> Result<ScheduledTarget> {
        use api::ScheduleTarget::*;
        match target {
            None if saved.is_some() => Ok(saved.expect("saved target").clone()),
            None | Some(CurrentConversation {}) if saved.is_none() => {
                let local = caller
                    .local_session()
                    .ok_or_else(|| invalid("需要明确的执行目标"))?;
                Ok(ScheduledTarget::ExistingConversation {
                    runtime_id: local.runtime_id.clone(),
                    conversation_id: local.conversation_id.clone(),
                })
            }
            Some(ExistingConversation { conversation_ref }) => {
                let parsed = self.mcp_read_ref(caller, device, conversation_ref, Action::Read)?;
                let Object::Conversation(id) = target_on(device, &parsed.to_string())? else {
                    return Err(invalid("需要 conversation_ref"));
                };
                caller.authorize(&id, Action::Read)?;
                let source = self.mcp_indexed_conversation(&id)?.ok_or_else(missing)?;
                let address = self
                    .conversation_source_address(&source.summary.runtime_id, &id)
                    .map_err(failure)?;
                Ok(ScheduledTarget::ExistingConversation {
                    runtime_id: address.context_runtime_id,
                    conversation_id: id,
                })
            }
            Some(NewConversation {
                runtime_ref,
                working_directories,
                worktree,
            }) => {
                let Object::Runtime(id) = target_on(device, runtime_ref)? else {
                    return Err(invalid("需要 runtime_ref"));
                };
                Ok(ScheduledTarget::NewConversation {
                    runtime_id: id,
                    working_directories: working_directories.clone(),
                    worktree: *worktree,
                })
            }
            _ => Err(invalid("更新请保留已保存目标或明确指定新目标")),
        }
    }

    fn mcp_build_schedule(
        &mut self,
        definition: api::ScheduleDefinition,
        target: ScheduledTarget,
        current: Option<ScheduledTask>,
    ) -> Result<ScheduledTask> {
        let model = definition
            .model
            .as_deref()
            .map(|name| self.collaboration_model(target.runtime_id(), name))
            .transpose()?;
        let (id, revision) = current
            .map(|task| (task.id, task.revision))
            .unwrap_or_default();
        Ok(ScheduledTask {
            id,
            revision,
            name: definition.name,
            prompt: definition.prompt,
            rrule: definition.rrule,
            time_zone: definition.time_zone,
            target,
            model,
            effort: definition.effort,
            permission_mode: definition.permission_mode,
            notify_only_failures: definition.notify_only_failures,
            status: if definition.enabled {
                ScheduledTaskStatus::Active
            } else {
                ScheduledTaskStatus::Paused
            },
            next_run_at_unix_ms: None,
            source: None,
            issue: None,
        })
    }

    fn mcp_schedule_by_id(&self, id: &str) -> Result<ScheduledTask> {
        self.scheduled_tasks
            .tasks()
            .map_err(failure)?
            .into_iter()
            .find(|task| task.id == id)
            .ok_or_else(schedule_missing)
    }

    fn mcp_checked_schedule(&self, id: &str, expected: &str) -> Result<ScheduledTask> {
        api::parse_revision(expected)?;
        let current = self.mcp_schedule_by_id(id)?;
        check_revision(expected, &current.revision.to_string())?;
        Ok(current)
    }

    pub(crate) fn mcp_schedule_fact(device: &str, task: &ScheduledTask) -> Value {
        let target = match &task.target {
            ScheduledTarget::NewConversation {
                runtime_id,
                working_directories,
                worktree,
            } => {
                json!({"kind": "new_conversation", "runtime_ref": reference(device, Object::Runtime(runtime_id.clone())), "working_directories": working_directories, "worktree": worktree})
            }
            ScheduledTarget::ExistingConversation {
                runtime_id,
                conversation_id,
            } => {
                json!({"kind": "existing_conversation", "runtime_ref": reference(device, Object::Runtime(runtime_id.clone())), "conversation_ref": conversation_ref(device, conversation_id)})
            }
        };
        let model = task.model.as_ref().map(crate::ModelSelection::catalog_id);
        let schedule_ref =
            (!task.id.is_empty()).then(|| reference(device, Object::Schedule(task.id.clone())));
        json!({
            "ref": schedule_ref, "schedule_ref": schedule_ref, "revision": task.revision.to_string(),
            "definition": {"name": task.name, "prompt": task.prompt, "rrule": task.rrule,
                "time_zone": task.time_zone, "enabled": task.status == ScheduledTaskStatus::Active,
                "model": model, "effort": task.effort, "permission_mode": task.permission_mode,
                "notify_only_failures": task.notify_only_failures},
            "target": target, "status": task.status, "next_run_at_unix_ms": task.next_run_at_unix_ms,
            "needs_handover": task.source.as_ref().is_some_and(|source| !source.handover_confirmed),
        })
    }

    pub(in crate::local::collaboration::operations) fn mcp_read_schedule(
        &self,
        caller: &McpCaller,
        device: &str,
        id: &str,
    ) -> Result {
        let task = self.mcp_schedule_by_id(id)?;
        let mut fact = Self::mcp_schedule_fact(device, &task);
        let canonical = fact["ref"].as_str().expect("schedule reference");
        fact["submission_token"] = json!(self.ledger().token(&caller.principal, canonical)?);
        let runs = self
            .scheduled_tasks
            .state()
            .map_err(failure)?
            .runs
            .into_iter()
            .filter(|run| run.task_id == id)
            .map(|run| schedule_run_ref(device, &run))
            .collect::<Vec<_>>();
        fact["run_refs"] = json!(runs);
        Ok(fact)
    }

    pub(in crate::local::collaboration::operations) fn mcp_read_schedule_run(
        &self,
        device: &str,
        schedule: &str,
        id: &str,
    ) -> Result {
        let run = self
            .scheduled_tasks
            .run(id)
            .map_err(failure)?
            .filter(|run| run.task_id == schedule)
            .ok_or_else(|| Error::new(Code::NotFound, "没有这次定时任务运行"))?;
        Ok(json!({
            "ref": schedule_run_ref(device, &run), "schedule_ref": reference(device, Object::Schedule(schedule.into())),
            "definition_revision": run.definition_revision.to_string(), "phase": run.phase, "due_at_unix_ms": run.due_at_unix_ms,
            "cwd": run.cwd, "turn_outcome": run.turn_outcome,
            "runtime_ref": reference(device, Object::Runtime(run.runtime_id)),
            "conversation_ref": run.conversation_id.as_deref().map(|id| conversation_ref(device, id))
        }))
    }
}

fn schedule_missing() -> Error {
    Error::new(Code::NotFound, "没有这个定时任务")
}

fn schedule_run_ref(device: &str, run: &ScheduledRun) -> String {
    reference(
        device,
        Object::ScheduleRun {
            schedule: run.task_id.clone(),
            run: run.id.clone(),
        },
    )
}
