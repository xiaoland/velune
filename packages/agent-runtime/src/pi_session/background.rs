use super::{PendingAction, PiSession};
use crate::conversation::{
    BackgroundTaskInfo, BackgroundTaskList, BackgroundTaskOutput, BackgroundTaskStatus,
};
use crate::work::{BackgroundState, BackgroundTask, BackgroundWorkKind};
use crate::{Error, PiOperation, Result};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

#[derive(Default)]
pub(super) struct BackgroundWork {
    active: BTreeMap<String, BackgroundState>,
    pub(super) task_items: BTreeMap<String, BackgroundTaskInfo>,
    pub(super) task_reads: crate::background::Reads,
    stop_targets: Option<Value>,
    pub(super) task_issue: Option<String>,
    pub(super) children: BTreeMap<String, (BackgroundState, bool)>,
    pub(super) pending_notifications: HashSet<String>,
    pub(super) settled_notifications: HashSet<String>,
    pub(super) pending_sync: bool,
    pub(super) refresh_queued: bool,
    pub(super) error: Option<String>,
    diagnostic_error: Option<String>,
}

impl BackgroundWork {
    fn settle_notification(&mut self, id: &str) {
        self.settled_notifications.insert(id.to_owned());
        self.pending_notifications.remove(id);
    }
}

impl PiSession {
    pub fn work(&self) -> Vec<BackgroundTask> {
        self.background
            .active
            .iter()
            .map(|(id, state)| BackgroundTask {
                parent_conversation_id: None,
                conversation_id: self
                    .background
                    .task_items
                    .get(id)
                    .and_then(|task| task.conversation_id.clone()),
                state: *state,
                kind: match self
                    .background
                    .task_items
                    .get(id)
                    .map(|task| task.kind.as_str())
                {
                    Some("shell" | "delegate") => BackgroundWorkKind::Task,
                    Some("subagent") => BackgroundWorkKind::Subagent,
                    _ => BackgroundWorkKind::Unknown,
                },
            })
            .chain(self.background.children.iter().map(|(path, (state, _))| {
                BackgroundTask {
                    parent_conversation_id: None,
                    conversation_id: self
                        .snapshot()
                        .map(|snapshot| format!("{}:{path}", snapshot.conversation.runtime_id)),
                    state: *state,
                    kind: BackgroundWorkKind::Subagent,
                }
            }))
            .collect()
    }

    pub(crate) fn work_status(&self) -> crate::work::WorkStatus {
        use crate::work::WorkStatus;
        if !self.background.active.is_empty() || !self.background.children.is_empty() {
            WorkStatus::Active
        } else if self.has_pending_metadata() {
            WorkStatus::Settling
        } else {
            WorkStatus::Settled
        }
    }

    pub fn can_stop_child(&self, id: &str) -> bool {
        if self
            .background_tasks()
            .tasks
            .iter()
            .any(|task| task.conversation_id.as_deref() == Some(id) && task.can_stop)
        {
            return true;
        }
        self.snapshot()
            .and_then(|snapshot| id.strip_prefix(&format!("{}:", snapshot.conversation.runtime_id)))
            .and_then(|path| self.background.children.get(path))
            .is_some_and(|(_, can_stop)| *can_stop)
    }

    pub fn background_tasks(&self) -> BackgroundTaskList {
        let live = self.running.is_some()
            && !self.background.pending_sync
            && self.background.error.is_none();
        let tasks = self
            .background
            .task_items
            .values()
            .cloned()
            .map(|mut task| {
                if !live {
                    task.status = BackgroundTaskStatus::Unknown;
                    task.can_stop = false;
                    task.can_read_output = false;
                }
                task
            })
            .collect();
        BackgroundTaskList {
            managed_elsewhere: false,
            tasks,
            live,
            issue: self
                .background
                .task_issue
                .clone()
                .or_else(|| self.background.error.clone()),
        }
    }
    pub fn read_background_task_output(
        &mut self,
        task: &str,
        request: Option<&str>,
    ) -> Result<BackgroundTaskOutput> {
        if let Some(request) = request {
            return self
                .background
                .task_reads
                .read(task, request)
                .ok_or_else(|| Error::Sdk("任务输出请求已失效，请重新读取".into()));
        }
        if !self
            .background_tasks()
            .tasks
            .iter()
            .any(|entry| entry.id == task && entry.can_read_output)
        {
            return Err(Error::Sdk("当前不能读取此后台任务的输出".into()));
        }
        let output = self.background.task_reads.begin(task);
        self.enqueue_background(
            json!({"operation":"task_output","taskId":task,"requestId":output.request_id}),
        )?;
        Ok(output)
    }
    pub fn stop_background_task(&mut self, task: &str) -> Result<()> {
        if !self
            .background_tasks()
            .tasks
            .iter()
            .any(|entry| entry.id == task && entry.can_stop)
        {
            return Err(Error::Sdk("当前不能独立停止此后台任务".into()));
        }
        self.enqueue_background(json!({"operation":"stop_task","taskId":task}))?;
        if let Some(entry) = self.background.task_items.get_mut(task) {
            entry.status = BackgroundTaskStatus::Stopping;
            entry.can_stop = false;
        }
        Ok(())
    }

    pub fn stop_child(&mut self, id: &str) -> Result<()> {
        if let Some(task) = self
            .background_tasks()
            .tasks
            .iter()
            .find(|task| task.conversation_id.as_deref() == Some(id) && task.can_stop)
            .map(|task| task.id.clone())
        {
            return self.stop_background_task(&task);
        }
        if !self.can_stop_child(id) {
            return Err(Error::Sdk("Pi 子会话不能独立停止".into()));
        }
        let path = id
            .strip_prefix(&format!(
                "{}:",
                self.snapshot().unwrap().conversation.runtime_id
            ))
            .unwrap()
            .to_owned();
        self.enqueue_background(json!({"operation":"stop_child", "sessionFile":&path}))?;
        if let Some((state, can_stop)) = self.background.children.get_mut(&path) {
            *state = BackgroundState::Stopping;
            *can_stop = false;
        }
        Ok(())
    }

    pub fn has_pending_metadata(&self) -> bool {
        self.background.pending_sync
            || self.running.as_ref().is_some_and(|running| {
                running.client.pi_cleanup_required() || running.background_request_pending()
            })
            || self.background.refresh_queued
            || self.background.task_reads.pending()
            || self.background.error.is_some()
            || !self.background.pending_notifications.is_empty()
    }

    pub(super) fn set_background_error(&mut self, error: Option<String>) {
        let changed = self.background.error != error;
        self.background.error = error;
        if changed && (self.snapshot().is_some() || self.background.error.is_none()) {
            self.project_background_error();
        }
    }

    pub(super) fn project_background_error(&mut self) {
        let Some(error) = self.background.error.as_deref() else {
            self.background.diagnostic_error = None;
            return;
        };
        if self.background.diagnostic_error.as_deref() == Some(error) {
            return;
        }
        let Some(running) = &mut self.running else {
            return;
        };
        tracing::warn!(code = "pi_background_work_unknown", error = %error, "Pi 后台工作状态无法确认");
        running.projection.apply_event(&json!({
            "type":"extension_error",
            "extensionPath":"Velune Pi background work bridge",
            "event":"background-work-sync",
            "error":format!("Velune 后台工作桥接：{error}"),
        }));
        self.background.diagnostic_error = Some(error.to_owned());
    }

    pub(crate) fn refresh_background_tasks(&mut self) {
        let Some(running) = &self.running else { return };
        if running.background_request_pending() {
            return;
        }
        if let Err(error) =
            self.enqueue(PiOperation::GetCommands, PendingAction::DiscoverBackground)
        {
            self.set_background_error(Some(error.to_string()));
        }
    }

    fn enqueue_background(&mut self, frame: Value) -> Result<()> {
        let revision = self.running()?.background_frame_revision;
        self.enqueue(
            PiOperation::Background(frame),
            PendingAction::Background(revision),
        )
        .map(drop)
    }

    pub(super) fn refresh_background(&mut self) {
        if self.running.as_ref().is_some_and(|running| {
            running.background_request_pending() || running.projection.is_manually_compacting()
        }) {
            self.background.refresh_queued = true;
            return;
        }
        self.background.refresh_queued = false;
        match self.enqueue_background(json!({"operation":"snapshot"})) {
            Ok(_) => {}
            Err(error) => self.set_background_error(Some(error.to_string())),
        }
    }

    pub(super) fn reset_background_session(&mut self) {
        self.background = BackgroundWork {
            pending_sync: true,
            ..Default::default()
        };
    }

    pub(super) fn apply_background_frame(&mut self, frame: &Value) {
        let expected = self
            .snapshot()
            .and_then(|snapshot| {
                snapshot
                    .conversation
                    .id
                    .strip_prefix(&format!("{}:", snapshot.conversation.runtime_id))
            })
            .map(std::path::Path::new)
            .filter(|path| self.config.execution.validate_path(path).is_ok())
            .or(self.config.session.as_deref());
        if let (Some(parent), Some(expected)) = (frame["parentSessionFile"].as_str(), expected)
            && if self.config.execution.is_local() {
                std::path::Path::new(parent) != expected
            } else {
                std::ffi::OsStr::new(parent) != expected.as_os_str()
            }
        {
            return;
        }
        if frame["version"] != 1 {
            self.background.pending_sync = true;
            self.set_background_error(Some("Pi 后台工作桥接返回了未知协议版本".into()));
            return;
        }
        if frame["kind"] == "uninitialized" {
            return;
        }
        if let Some(running) = &mut self.running {
            running.background_frame_revision = running.background_frame_revision.saturating_add(1);
        }
        if let Some(output) = frame.get("taskOutput")
            && let (Some(request), Some(task)) =
                (output["requestId"].as_str(), output["taskId"].as_str())
        {
            self.background.task_reads.finish(
                request,
                task,
                output["text"].as_str().unwrap_or(""),
                output["truncated"] == true,
                output["error"].as_str().map(str::to_owned),
            );
        }
        if let Some(operation) = frame.get("taskOperation") {
            self.background.task_issue = operation["error"].as_str().map(str::to_owned);
        }
        self.background.stop_targets = frame["stopTargets"].as_object().and_then(|targets| {
            ["taskIds", "childRunIds"]
                .iter()
                .any(|key| {
                    targets
                        .get(*key)
                        .and_then(Value::as_array)
                        .is_some_and(|ids| !ids.is_empty())
                })
                .then(|| frame["stopTargets"].clone())
        });
        if let Some(results) = frame["stopResults"].as_array() {
            let failures = results
                .iter()
                .filter(|result| {
                    !matches!(
                        result["outcome"].as_str(),
                        Some("accepted" | "stopped" | "already_terminal")
                    )
                })
                .map(|result| {
                    let id = result["taskId"]
                        .as_str()
                        .or_else(|| result["runId"].as_str())
                        .unwrap_or_default();
                    let detail = result["error"]
                        .as_str()
                        .or_else(|| result["outcome"].as_str())
                        .unwrap_or_default();
                    format!("{id}（{detail}）")
                })
                .collect::<Vec<_>>();
            self.background.task_issue = (!failures.is_empty())
                .then(|| format!("Pi 后台工作停止未确认：{}", failures.join("、")));
        }
        if let Some(receipts) = frame["persistedNotificationIds"].as_array() {
            for id in receipts
                .iter()
                .filter_map(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                self.background.settle_notification(id);
            }
        }
        match frame["kind"].as_str() {
            Some("unsupported") => {
                self.background.active.clear();
                self.background.task_items.clear();
                self.background.pending_notifications.clear();
                self.background.pending_sync = false;
                self.set_background_error(None);
            }
            Some("snapshot") => {
                self.background.active.clear();
                self.background.task_items.clear();
                if let Some(tasks) = frame["tasks"].as_array() {
                    for task in tasks {
                        let Some(id) = task["id"].as_str().filter(|id| !id.is_empty()) else {
                            continue;
                        };
                        let status =
                            crate::background::status(task["status"].as_str().unwrap_or("unknown"));
                        let kind = task["kind"].as_str().unwrap_or("task");
                        let title = task["description"]
                            .as_str()
                            .filter(|value| !value.is_empty())
                            .or_else(|| task["command"].as_str())
                            .unwrap_or(kind);
                        self.background.task_items.insert(
                            id.into(),
                            BackgroundTaskInfo {
                                id: id.into(),
                                kind: kind.into(),
                                title: crate::background::text(title, 512).0,
                                status,
                                conversation_id: task["childSessionFile"].as_str().and_then(
                                    |path| {
                                        self.snapshot().map(|snapshot| {
                                            format!("{}:{path}", snapshot.conversation.runtime_id)
                                        })
                                    },
                                ),
                                child_session_id: task["childSessionId"]
                                    .as_str()
                                    .map(str::to_owned),
                                can_stop: status == BackgroundTaskStatus::Running
                                    && task["canStop"] == true,
                                can_read_output: task["canReadOutput"] == true,
                            },
                        );
                        if task["status"] == "running" {
                            self.background
                                .active
                                .insert(id.into(), BackgroundState::Running);
                        } else if task["notifyOnCompletion"] == true
                            && !self.background.settled_notifications.contains(id)
                        {
                            self.background.pending_notifications.insert(id.into());
                        }
                    }
                }
                self.background.pending_sync = false;
                self.set_background_error(None);
            }
            Some("unknown") => {
                self.background.pending_sync = true;
                self.set_background_error(Some(
                    frame["error"]
                        .as_str()
                        .unwrap_or("Pi 后台工作状态暂时无法读取")
                        .to_owned(),
                ));
            }
            _ => {
                self.background.pending_sync = true;
                self.set_background_error(Some("Pi 后台工作桥接返回了未知状态".into()));
            }
        }
        if let Some(running) = &mut self.running {
            running
                .projection
                .update_sub_agents(&self.config.execution, &frame["subAgents"], true);
            running
                .projection
                .update_sub_agents(&self.config.execution, &frame["children"], false);
        }
        if let Some(children) = frame["children"].as_array() {
            self.background.children.clear();
            for child in children {
                if let Some(path) = child["sessionFile"].as_str().filter(|path| {
                    self.config
                        .execution
                        .validate_path(std::path::Path::new(path))
                        .is_ok()
                }) {
                    let state = if child["state"] == "stopping" {
                        BackgroundState::Stopping
                    } else {
                        BackgroundState::Running
                    };
                    self.background.children.insert(
                        path.into(),
                        (
                            state,
                            child["canStop"] == true && frame["childrenUnknown"] != true,
                        ),
                    );
                }
            }
        }
        if frame["childrenUnknown"] == true {
            self.background.pending_sync = true;
        }
    }

    pub(super) fn observe_background_notification(&mut self, event: &Value) {
        if event["type"] != "message_end"
            || event["message"]["customType"] != "background-task-notification"
        {
            return;
        }
        if let Some(task_id) = event["message"]["details"]["id"].as_str() {
            self.background.settle_notification(task_id);
        }
    }

    pub(super) fn observe_persisted_background_notifications(&mut self, messages: &Value) {
        let Some(messages) = messages["data"]["messages"].as_array() else {
            return;
        };
        for message in messages {
            if message["customType"] != "background-task-notification" {
                continue;
            }
            if let Some(task_id) = message["details"]["id"].as_str() {
                self.background.settle_notification(task_id);
            }
        }
    }

    pub fn can_stop_background(&self) -> bool {
        self.background.stop_targets.is_some()
            && self
                .running
                .as_ref()
                .is_some_and(|running| !running.client.pi_cleanup_required())
    }

    pub fn stop_background(&mut self) -> Result<()> {
        if !self.can_stop_background() {
            return Err(Error::Sdk("Pi 当前没有可停止的后台目标".into()));
        }
        let mut command = self.background.stop_targets.clone().unwrap();
        command["operation"] = json!("stop_all");
        self.enqueue_background(command)?;
        self.background.stop_targets = None;
        self.background.task_issue = None;
        Ok(())
    }

    pub(super) fn poll_background(&mut self, settled: bool) {
        if settled && !self.turn_running() {
            self.background.pending_sync = true;
            self.background.refresh_queued = true;
        }
        if self.background.refresh_queued {
            self.refresh_background();
        }
    }

    pub(super) fn observe_cleared_background_notifications(&mut self, response: &Value) {
        if let Some(ids) = response["data"]["cancelledBackgroundNotificationIds"].as_array() {
            for id in ids
                .iter()
                .filter_map(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                self.background.settle_notification(id);
            }
        }
    }

    pub(super) fn complete_background_discovery(&mut self, response: &Value) {
        self.background.refresh_queued = false;
        if response["data"]["commands"]
            .as_array()
            .is_some_and(|commands| {
                commands
                    .iter()
                    .any(|entry| entry["name"] == "velune-background-work")
            })
        {
            self.refresh_background();
        } else {
            self.apply_background_frame(&json!({"version":1,"kind":"unsupported","tasks":[]}));
        }
    }

    pub(super) fn complete_background_request(
        &mut self,
        revision: u64,
        response: &Value,
    ) -> Result<()> {
        if response["data"]["disposition"] != "handled" {
            return Err(Error::Sdk("Pi 后台工作查询未被 Velune 扩展处理".into()));
        }
        if self.running()?.background_frame_revision <= revision {
            return Err(Error::Sdk("Pi 后台工作桥接没有返回结构化状态".into()));
        }
        Ok(())
    }
}
