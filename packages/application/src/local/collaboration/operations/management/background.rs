use super::*;
use velune_conversation::{BackgroundTaskInfo, BackgroundTaskStatus};

#[derive(serde::Deserialize, Serialize)]
struct BackgroundIdentity {
    runtime: String,
    conversation: String,
    task: String,
}

impl BackgroundIdentity {
    fn decode(id: &str) -> Result<Self> {
        serde_json::from_str(id).map_err(|_| invalid("无效的后台任务引用"))
    }

    fn reference(&self, device: &str) -> String {
        reference(
            device,
            Object::BackgroundTask(serde_json::to_string(self).expect("task identity")),
        )
    }

    fn fact(&self, caller: &McpCaller, device: &str, task: &BackgroundTaskInfo) -> Value {
        json!({
            "ref": self.reference(device),
            "conversation_ref": conversation_ref(device, &self.conversation),
            "runtime_ref": reference(device, Object::Runtime(self.runtime.clone())),
            "kind": task.kind, "title": task.title, "state": task.status, "live": true,
            "can_stop": task.can_stop && caller.permits(&self.conversation, Action::Stop),
            "can_read_output": task.can_read_output && caller.permits(&self.conversation, Action::Read),
        })
    }
}

fn unavailable(live: bool) -> Error {
    let message = if live {
        "当前连接没有该执行的可确认状态"
    } else {
        "没有实时后台任务连接"
    };
    Error::new(Code::Unavailable, message)
        .with_details(json!({"live": live, "can_stop": false, "can_read_output": false}))
}

impl CoreRuntime {
    pub(in super::super) fn mcp_find_background(
        &mut self,
        caller: &McpCaller,
        device: &str,
        parent: Option<&str>,
        filters: &api::Filters,
        cursor: Option<&str>,
        limit: Option<usize>,
    ) -> Result {
        let parent = if let Some(raw) = parent {
            let parsed = self.mcp_read_ref(caller, device, raw, Action::Read)?;
            let Object::Conversation(id) = target_on(device, &parsed.to_string())? else {
                return Err(invalid("后台任务的 parent 须为会话引用"));
            };
            caller.authorize(&id, Action::Read)?;
            Some(id)
        } else {
            None
        };
        let sessions: Vec<_> = std::iter::once(&self.session)
            .chain(&self.parked)
            .filter(|session| session.side.is_none())
            .filter_map(|session| Some((session.conversation_id()?, session.projected()?)))
            .filter(|(id, snapshot)| {
                parent.as_deref().is_none_or(|parent| parent == *id)
                    && caller.permits(id, Action::Read)
                    && filters
                        .runtime_id
                        .as_deref()
                        .is_none_or(|r| r == snapshot.context_runtime_id)
            })
            .map(|(id, snapshot)| (id.to_owned(), snapshot.context_runtime_id.clone()))
            .collect();
        let text = filters.text.as_deref().map(str::to_lowercase);
        let mut items = BTreeMap::new();
        let mut any_live = false;
        for (conversation, runtime) in sessions {
            let observation = self
                .background_tasks(&runtime, &conversation, false)
                .map_err(failure)?;
            if !observation.live {
                continue;
            }
            any_live = true;
            for task in observation.tasks {
                if text
                    .as_ref()
                    .is_some_and(|text| !task.title.to_lowercase().contains(text))
                {
                    continue;
                }
                let key = BackgroundIdentity {
                    runtime: runtime.clone(),
                    conversation: conversation.clone(),
                    task: task.id.clone(),
                };
                items.insert(key.reference(device), key.fact(caller, device, &task));
            }
        }
        let mut result = page(items.into_values().collect(), cursor, limit)?;
        result["live"] = json!(any_live);
        if parent.is_some() && !any_live {
            result["state"] = json!("unavailable");
        }
        Ok(result)
    }

    fn mcp_background_fact(&mut self, key: &BackgroundIdentity) -> Result<BackgroundTaskInfo> {
        let observation = self
            .background_tasks(&key.runtime, &key.conversation, false)
            .map_err(failure)?;
        if !observation.live {
            return Err(unavailable(false));
        }
        observation
            .tasks
            .into_iter()
            .find(|task| task.id == key.task)
            .ok_or_else(|| unavailable(true))
    }

    pub(in super::super) fn mcp_read_background(
        &mut self,
        caller: &McpCaller,
        device: &str,
        raw: &str,
        view: Option<View>,
        cursor: Option<&str>,
    ) -> Result {
        let key = BackgroundIdentity::decode(raw)?;
        caller.authorize(&key.conversation, Action::Read)?;
        let task = self.mcp_background_fact(&key)?;
        let mut fact = key.fact(caller, device, &task);
        if view == Some(View::Output) {
            if !task.can_read_output {
                return Err(Error::new(Code::Unsupported, "运行时未提供此项后台输出"));
            }
            let output = self
                .read_background_task_output(&key.runtime, &key.conversation, &key.task, cursor)
                .map_err(failure)?;
            const LIMIT: usize = 64 * 1024;
            let boundary = output
                .text
                .floor_char_boundary(LIMIT.min(output.text.len()));
            if output.status == velune_conversation::BackgroundTaskOutputStatus::Checking {
                fact["next_cursor"] = json!(output.request_id);
            }
            fact["output"] = json!({
                "state": output.status, "text": &output.text[..boundary],
                "truncated": output.truncated || boundary < output.text.len(),
            });
        }
        Ok(fact)
    }

    pub(in super::super) fn mcp_stop_background(
        &mut self,
        caller: &McpCaller,
        device: &str,
        raw: &str,
    ) -> Result {
        use BackgroundTaskStatus::*;
        let key = BackgroundIdentity::decode(raw)?;
        caller.authorize(&key.conversation, Action::Stop)?;
        let mut task = self.mcp_background_fact(&key)?;
        match task.status {
            Stopping | Completed | Failed | Cancelled => {}
            Unknown => return Err(unavailable(true)),
            Running => {
                if !task.can_stop {
                    return Err(Error::new(
                        Code::Unsupported,
                        "运行时未提供此项后台任务的精确停止",
                    ));
                }
                let observed = self
                    .stop_background_task(&key.runtime, &key.conversation, &key.task)
                    .map_err(failure)?;
                if let Some(current) = observed.tasks.into_iter().find(|current| {
                    observed.live
                        && current.id == key.task
                        && matches!(current.status, Completed | Failed | Cancelled)
                }) {
                    task = current;
                } else {
                    task.status = Stopping;
                    task.can_stop = false;
                }
            }
        }
        let fact = key.fact(caller, device, &task);
        if caller.permits(&key.conversation, Action::Read) {
            Ok(fact)
        } else {
            Ok(json!({"ref": key.reference(device), "state": fact["state"]}))
        }
    }
}
