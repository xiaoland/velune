use super::*;
use std::{collections::BTreeSet, time::Instant};

pub(super) struct TaskRefresh {
    pub(super) request_id: String,
    pub(super) deadline: Instant,
    pub(super) accepted: bool,
}

#[derive(Default)]
pub(super) struct TaskNotifications {
    background_runs: BTreeSet<String>,
    pending: BTreeMap<String, bool>,
    unscoped_result: bool,
}

impl TaskNotifications {
    fn background_run(task: &Value) -> Option<&str> {
        if task["ambient"] == true
            || task["is_backgrounded"] == false
            || task["status"]
                .as_str()
                .is_some_and(claude::wakeups::terminal_status)
        {
            return None;
        }
        task["run_id"].as_str().filter(|run| !run.is_empty())
    }

    fn started(&mut self, task: &Value) {
        if (task["is_backgrounded"] == true || task["task_type"] == "mcp_task")
            && let Some(run) = Self::background_run(task)
        {
            self.background_runs.insert(run.into());
        }
    }

    fn replace_background(&mut self, tasks: &[Value]) {
        self.background_runs = tasks
            .iter()
            .filter_map(Self::background_run)
            .map(str::to_owned)
            .collect();
    }

    fn terminal(&mut self, run: &str, status: &str, state: &claude::SessionState) {
        if claude::wakeups::terminal_status(status) && self.background_runs.remove(run) {
            self.pending
                .insert(run.into(), *state == claude::SessionState::Running);
        }
    }

    fn acknowledge_stop(&mut self, run: &str) {
        self.pending.remove(run);
        self.background_runs.remove(run);
    }

    pub(super) fn observe_state(&mut self, state: &claude::SessionState) {
        match state {
            claude::SessionState::Running => {
                self.unscoped_result = false;
                self.pending.values_mut().for_each(|ran| *ran = true);
            }
            claude::SessionState::Idle => {
                if self.unscoped_result {
                    self.pending.retain(|_, ran| !*ran);
                }
                self.unscoped_result = false;
            }
            _ => {}
        }
    }

    pub(super) fn observe_result(&mut self, record: &Value) {
        if let Some(run) = record["origin"]["runId"].as_str() {
            self.pending.remove(run);
        } else {
            self.unscoped_result = true;
        }
    }

    pub(super) fn pending_run(&self, run: &str) -> bool {
        self.pending.contains_key(run)
    }

    pub(super) fn pending(&self) -> bool {
        !self.pending.is_empty()
    }
}

impl NativeSession {
    pub(super) fn claude_settle_task_inventory(&mut self) {
        self.claude.task_inventory_settled = true;
        self.claude.task_refresh = None;
        self.claude.task_refresh_issue = None;
        self.claude.task_issue = None;
    }

    pub(super) fn claude_refresh_background_tasks(&mut self) {
        self.claude_expire_task_refresh();
        if self.failed
            || self.process_ended
            || self.side
            || self.native_id.is_none()
            || self.claude.bound_session_id != self.native_id
            || self.claude.task_refresh.is_some()
            || self.detached_cleanup_pending()
        {
            return;
        }
        let Some(sequence) = self.claude.task_sequence.checked_add(1) else {
            self.claude.task_refresh_issue = Some("无法发送 Claude 后台任务刷新请求。");
            return;
        };
        self.claude.task_sequence = sequence;
        let request_id = format!("velune-background-refresh-{sequence}");
        let deadline = Instant::now() + rpc::CONTROL_TIMEOUT;
        let request = json!({"type":"control_request","request_id":request_id,"request":{"subtype":"initialize"}});
        if self
            .rpc
            .enqueue_claude_frame_receipt(
                &request,
                crate::transport::WriteClass::Ordinary,
                deadline,
                4096,
            )
            .is_ok()
        {
            self.claude.task_refresh = Some(TaskRefresh {
                request_id,
                deadline,
                accepted: false,
            });
        } else {
            self.claude.task_refresh_issue = Some("无法发送 Claude 后台任务刷新请求。");
        }
    }

    pub(super) fn claude_background_record(&mut self, record: &Value) {
        self.claude_expire_task_refresh();
        if record["type"] == "control_response" {
            let response = &record["response"];
            if response["subtype"] == "success" {
                self.claude_observe_owner(&response["response"]);
                self.claude_observe_work_in_flight(&response["response"]);
            }
            if let Some(refresh) = &mut self.claude.task_refresh
                && response["request_id"] == refresh.request_id.as_str()
            {
                if response["subtype"] == "success" {
                    refresh.accepted = true;
                } else {
                    self.claude.task_refresh = None;
                    self.claude.task_refresh_issue = Some("Claude 未接受后台任务刷新请求。");
                }
                return;
            }
            if let Some((id, _)) = response["request_id"]
                .as_str()
                .and_then(|id| self.claude.task_stops.remove(id))
            {
                if response["subtype"] == "success" {
                    if let Some((native, _)) = self
                        .claude
                        .task_runs
                        .iter()
                        .find(|(_, public)| **public == id)
                        && let Some(run) =
                            id.strip_prefix(&format!("{}:{}:{native}", self.epoch, native.len()))
                    {
                        self.claude.task_notifications.acknowledge_stop(run);
                    }
                    return;
                }
                self.claude.task_issue =
                    Some("运行时未接受单项停止请求，任务状态将继续同步。".into());
                let detail = response["error"]
                    .as_str()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if detail.contains("stop_task")
                    && (detail.contains("unsupported")
                        || detail.contains("unknown")
                        || detail.contains("not supported"))
                {
                    self.claude.task_stop_capable = false;
                    for task in self.claude.task_infos.values_mut() {
                        task.can_stop = false;
                    }
                }
                if self.claude.task_runs.values().any(|current| current == &id)
                    && let Some(task) = self.claude.task_infos.get_mut(&id)
                    && task.status == BackgroundTaskStatus::Stopping
                {
                    task.status = BackgroundTaskStatus::Running;
                    task.can_stop = false;
                }
            }
            return;
        }
        if record["type"] != "system" {
            return;
        }
        let subtype = record["subtype"].as_str().unwrap_or("");
        if subtype == "background_tasks_changed" {
            let session = record["session_id"].as_str();
            if let (Some(observed), Some(expected)) = (session, self.native_id.as_deref())
                && observed != expected
            {
                return;
            }
            let Some(tasks) = record["tasks"].as_array() else {
                return;
            };
            if session.is_some()
                && session == self.native_id.as_deref()
                && self
                    .claude
                    .task_refresh
                    .as_ref()
                    .is_some_and(|refresh| refresh.accepted)
            {
                self.claude.task_refresh = None;
                self.claude.task_refresh_issue = None;
            }
            if self.claude.background_followup_capable {
                self.claude.task_notifications.replace_background(tasks);
            }
            let mut current = BTreeSet::new();
            for task in tasks {
                if let Some(id) = self.claude_observe_task(task) {
                    current.insert(id);
                }
            }
            for (id, task) in &mut self.claude.task_infos {
                if !current.contains(id)
                    && matches!(
                        task.status,
                        BackgroundTaskStatus::Running | BackgroundTaskStatus::Stopping
                    )
                {
                    task.status = BackgroundTaskStatus::Unknown;
                    task.can_stop = false;
                }
            }
            self.claude_prune_background_tasks();
            return;
        }
        if matches!(subtype, "task_started" | "task_progress") {
            if self.claude_observe_task(record).is_some()
                && subtype == "task_started"
                && self.claude.background_followup_capable
            {
                self.claude.task_notifications.started(record);
            }
        } else if matches!(subtype, "task_notification" | "task_updated") {
            let Some(native_id) = record["task_id"].as_str() else {
                return;
            };
            let public = record["run_id"]
                .as_str()
                .map(|run| format!("{}:{}:{native_id}{run}", self.epoch, native_id.len()))
                .or_else(|| self.claude.task_runs.get(native_id).cloned())
                .or_else(|| self.claude_observe_task(record));
            let Some(public) = public else { return };
            let current_run = self.claude.task_runs.get(native_id) == Some(&public);
            if !current_run && subtype == "task_updated" {
                return;
            }
            self.data.retain(DataOwner::Task(public.clone()));
            if !self.claude.task_infos.contains_key(&public) {
                self.claude.task_order.push_back(public.clone());
                self.claude.task_infos.insert(
                    public.clone(),
                    BackgroundTaskInfo {
                        id: public.clone(),
                        kind: record["task_type"].as_str().unwrap_or("task").into(),
                        title: crate::background::text(
                            record["description"].as_str().unwrap_or("后台任务"),
                            512,
                        )
                        .0,
                        status: BackgroundTaskStatus::Unknown,
                        conversation_id: None,
                        child_session_id: None,
                        can_stop: false,
                        can_read_output: false,
                    },
                );
            }
            let state = record["status"]
                .as_str()
                .or_else(|| record["patch"]["status"].as_str());
            if subtype == "task_notification" && matches!(state, Some("completed" | "failed")) {
                let run = record["run_id"].as_str().unwrap_or(&public);
                self.diagnostic_task_notification(
                    "reminder_delivery",
                    "delivered",
                    run,
                    if state == Some("completed") {
                        "task_completed"
                    } else {
                        "task_failed"
                    },
                );
            }
            if self.claude.background_followup_capable
                && let (Some(run), Some(status)) = (record["run_id"].as_str(), state)
            {
                let was_pending = self.claude.task_notifications.pending_run(run);
                self.claude
                    .task_notifications
                    .terminal(run, status, &self.claude.session_state);
                if subtype == "task_updated"
                    && !was_pending
                    && self.claude.task_notifications.pending_run(run)
                {
                    self.diagnostic_task_notification(
                        "reminder_delivery",
                        "delivered",
                        run,
                        if status == "completed" {
                            "task_completed"
                        } else {
                            "task_failed"
                        },
                    );
                }
            }
            if let Some(task) = self.claude.task_infos.get_mut(&public) {
                if let Some(state) = state {
                    task.status = crate::background::status(state);
                }
                task.can_stop = self.claude.task_stop_capable
                    && task.status == BackgroundTaskStatus::Running
                    && current_run;
            }
            if current_run
                && let Some(child) = self
                    .claude
                    .task_infos
                    .get(&public)
                    .and_then(|t| t.conversation_id.clone())
            {
                self.claude_observe_agent_task(&child, record, false);
            }
            if let Some(summary) = record["summary"]
                .as_str()
                .or_else(|| record["output"].as_str())
            {
                self.claude
                    .task_outputs
                    .insert(public.clone(), crate::background::text(summary, 65_536));
                if let Some(task) = self.claude.task_infos.get_mut(&public) {
                    task.can_read_output = true;
                }
            }
            if let Some(path) = record["output_file"]
                .as_str()
                .filter(|path| path.len() < 4096)
            {
                self.claude
                    .task_output_files
                    .insert(public.clone(), path.into());
                if let Some(task) = self.claude.task_infos.get_mut(&public) {
                    task.can_read_output = true;
                }
            }
        }
        self.claude_prune_background_tasks();
    }

    fn claude_observe_task(&mut self, record: &Value) -> Option<String> {
        if record["ambient"] == true {
            return None;
        }
        let native = record["task_id"].as_str().filter(|id| !id.is_empty())?;
        let run = record["run_id"].as_str();
        let public = run.map_or_else(
            || {
                self.claude
                    .task_runs
                    .get(native)
                    .cloned()
                    .unwrap_or_else(|| format!("{}:{}:{native}", self.epoch, native.len()))
            },
            |run| format!("{}:{}:{native}{run}", self.epoch, native.len()),
        );
        let previous = self.claude.task_runs.get(native);
        let new_run = previous.is_none_or(|id| id != &public);
        if new_run
            && previous.is_some()
            && (record["subtype"] == "task_progress"
                || (record["subtype"] == "task_started"
                    && self.claude.task_infos.contains_key(&public)))
        {
            return None;
        }
        if record["subtype"] == "task_progress"
            && self.claude.task_infos.get(&public).is_some_and(|task| {
                matches!(
                    task.status,
                    BackgroundTaskStatus::Completed
                        | BackgroundTaskStatus::Failed
                        | BackgroundTaskStatus::Cancelled
                )
            })
        {
            return None;
        }
        if new_run
            && let Some(previous) = self.claude.task_runs.insert(native.into(), public.clone())
            && let Some(task) = self.claude.task_infos.get_mut(&previous)
            && matches!(
                task.status,
                BackgroundTaskStatus::Running | BackgroundTaskStatus::Stopping
            )
        {
            task.status = BackgroundTaskStatus::Unknown;
            task.can_stop = false;
        }
        let kind = record["task_type"].as_str().unwrap_or("task");
        let conversation_id = self
            .claude_agent_conversation(native)
            .filter(|id| kind == "local_agent" || self.sub_agents.contains(id));
        if let Some(child) = &conversation_id {
            self.sub_agents.insert(child.clone());
            self.claude_observe_agent_task(child, record, new_run);
        }
        let title = record["description"]
            .as_str()
            .filter(|value| !value.is_empty())
            .unwrap_or(kind);
        let can_stop = self.claude.task_stop_capable;
        if !self.claude.task_infos.contains_key(&public) {
            self.claude.task_order.push_back(public.clone());
        }
        self.data.retain(DataOwner::Task(public.clone()));
        let entry = self
            .claude
            .task_infos
            .entry(public.clone())
            .or_insert_with(|| BackgroundTaskInfo {
                id: public.clone(),
                kind: kind.into(),
                title: crate::background::text(title, 512).0,
                status: BackgroundTaskStatus::Running,
                conversation_id: conversation_id.clone(),
                child_session_id: None,
                can_stop,
                can_read_output: false,
            });
        if record["subtype"] != "task_progress" && entry.status == BackgroundTaskStatus::Unknown {
            entry.status = BackgroundTaskStatus::Running;
            entry.can_stop = can_stop;
        }
        if record.get("description").is_some() {
            entry.title = crate::background::text(title, 512).0;
        }
        if conversation_id.is_some() {
            entry.conversation_id = conversation_id;
        }
        Some(public)
    }

    pub fn background_tasks(&self) -> Result<Retained<BackgroundTaskList>> {
        if self.config.kind == NativeKind::Codex166 {
            return self.codex_background_tasks();
        }
        let retention = self
            .data
            .try_clone(|owner| matches!(owner, DataOwner::Task(_) | DataOwner::TaskIssue))?;
        if self.config.kind != NativeKind::ClaudeCode {
            return Ok(Retained::from_parts(
                BackgroundTaskList::default(),
                retention,
            ));
        }
        let connected = !self.failed && !self.process_ended;
        let live = connected || (!self.failed && self.claude.task_inventory_settled);
        let tasks = self
            .claude
            .task_infos
            .values()
            .filter(|task| task.kind != "local_agent" && task.conversation_id.is_none())
            .cloned()
            .map(|mut task| {
                if !connected
                    && matches!(
                        task.status,
                        BackgroundTaskStatus::Running | BackgroundTaskStatus::Stopping
                    )
                {
                    task.status = BackgroundTaskStatus::Unknown;
                    task.can_stop = false;
                }
                task
            })
            .collect();
        Ok(Retained::from_parts(
            BackgroundTaskList {
                managed_elsewhere: false,
                tasks,
                live,
                issue: self
                    .claude
                    .task_refresh_issue
                    .map(str::to_owned)
                    .or_else(|| self.claude.task_issue.clone()),
            },
            retention,
        ))
    }
    pub fn read_background_task_output(
        &mut self,
        task: &str,
        request: Option<&str>,
    ) -> Result<Retained<BackgroundTaskOutput>> {
        if let Some(request) = request {
            let retention = self
                .claude
                .task_read_retention
                .iter()
                .find(|(id, _)| id == request)
                .ok_or_else(|| Error::new("任务输出请求已失效，请重新读取"))?
                .1
                .try_clone()
                .map_err(retention_error)?;
            return self
                .claude
                .task_reads
                .read(task, request)
                .map(|output| Retained::from_parts(output, retention))
                .ok_or_else(|| Error::new("任务输出请求已失效，请重新读取"));
        }
        let retention = self
            .data
            .try_clone(|owner| matches!(owner, DataOwner::Task(id) if id == task))?;
        let recorded_file = self.claude.task_output_files.get(task);
        let file = recorded_file.and_then(|path| {
            let session = self.native_id.as_deref()?;
            let native_task = self
                .claude
                .task_runs
                .iter()
                .find_map(|(native, public)| (task == public).then_some(native.as_str()))?;
            crate::history::read_claude_task_output_file(
                &self.history_configuration(),
                session,
                None,
                native_task,
                path,
            )
        });
        let (value, truncated, issue) = match (file, recorded_file) {
            (Some((value, truncated)), _) => (value, truncated, None),
            (None, Some(_)) => (
                String::new(),
                false,
                Some("无法读取任务的输出文件。".into()),
            ),
            (None, None) => {
                let (value, truncated) = self
                    .claude
                    .task_outputs
                    .get(task)
                    .cloned()
                    .ok_or_else(|| Error::new("运行时尚未提供此任务的输出"))?;
                (value, truncated, None)
            }
        };
        let output = self.claude.task_reads.begin(task);
        self.claude
            .task_reads
            .finish(&output.request_id, task, &value, truncated, issue);
        while self.claude.task_read_retention.len() >= 8 {
            self.claude.task_read_retention.pop_front();
        }
        let result_retention = retention.try_clone().map_err(retention_error);
        self.claude
            .task_read_retention
            .push_back((output.request_id.clone(), retention));
        let result_retention = result_retention?;
        self.claude
            .task_reads
            .read(task, &output.request_id)
            .map(|output| Retained::from_parts(output, result_retention))
            .ok_or_else(|| Error::new("任务输出请求已失效"))
    }
    pub(super) fn claude_stop_background(&mut self) -> Result<()> {
        let tasks: Vec<_> = self
            .claude
            .task_infos
            .values()
            .filter(|task| task.can_stop)
            .map(|task| task.id.clone())
            .collect();
        let mut result = Ok(());
        for task in tasks {
            if let Err(error) = self.claude_stop_task(&task)
                && result.is_ok()
            {
                result = Err(error);
            }
        }
        result
    }

    pub fn stop_background_task(&mut self, task: &str) -> Result<()> {
        if self.config.kind == NativeKind::Codex166 {
            return self.codex_stop_background_task(task);
        }
        self.claude_stop_task(task)
    }

    fn claude_stop_task(&mut self, task: &str) -> Result<()> {
        let native = self.claude_stop_target(task)?;
        self.claude.task_sequence = self
            .claude
            .task_sequence
            .checked_add(1)
            .ok_or_else(|| Error::new("Claude task sequence exhausted"))?;
        let request = format!("velune-background-stop-{}", self.claude.task_sequence);
        let frame = json!({"type":"control_request","request_id":request,
            "request":{"subtype":"stop_task","task_id":native}});
        self.rpc.enqueue_claude_task_stop(&frame)?;
        self.claude_mark_task_stopping(request, task);
        Ok(())
    }
    pub(super) fn claude_stop_target(&self, task: &str) -> Result<String> {
        if self.failed
            || self.process_ended
            || !self
                .claude
                .task_infos
                .get(task)
                .is_some_and(|entry| entry.can_stop)
        {
            return Err(Error::new("当前不能独立停止此后台任务"));
        }
        self.claude
            .task_runs
            .iter()
            .find_map(|(native, public)| (public == task).then_some(native.clone()))
            .ok_or_else(|| Error::new("后台任务身份已改变"))
    }
    pub(super) fn claude_mark_task_stopping(&mut self, request: String, task: &str) {
        self.claude
            .task_stops
            .insert(request, (task.into(), std::time::Instant::now()));
        if let Some(entry) = self.claude.task_infos.get_mut(task) {
            entry.status = BackgroundTaskStatus::Stopping;
            entry.can_stop = false;
        }
    }
    pub(super) fn claude_task_run_matches(&self, record: &Value, native: &str) -> bool {
        record["run_id"].as_str().is_none_or(|run| {
            self.claude.task_runs.get(native).is_some_and(|current| {
                current == &format!("{}:{}:{native}{run}", self.epoch, native.len())
            })
        })
    }
    pub(super) fn claude_expire_background_controls(&mut self) {
        self.claude_expire_task_refresh();
        let before = self.claude.task_stops.len();
        self.claude
            .task_stops
            .retain(|_, (_, started)| started.elapsed() < std::time::Duration::from_secs(10));
        if before != self.claude.task_stops.len() {
            self.claude.task_issue =
                Some("运行时尚未确认停止请求，请刷新任务状态或在原生工具中核对。".into());
        }
    }
    fn claude_expire_task_refresh(&mut self) {
        if self
            .claude
            .task_refresh
            .take_if(|refresh| refresh.deadline <= Instant::now())
            .is_some()
        {
            self.claude.task_refresh_issue = Some("Claude 后台任务刷新超时。");
        }
    }
    fn claude_prune_background_tasks(&mut self) {
        while self.claude.task_infos.len() > 128 {
            let removable = self.claude.task_order.iter().position(|id| {
                self.claude.task_infos.get(id).is_none_or(|task| {
                    !matches!(
                        task.status,
                        BackgroundTaskStatus::Running | BackgroundTaskStatus::Stopping
                    )
                })
            });
            let Some(index) = removable else { break };
            let id = self
                .claude
                .task_order
                .remove(index)
                .expect("known task cache index");
            self.claude.task_infos.remove(&id);
            self.claude.task_outputs.remove(&id);
            self.claude.task_output_files.remove(&id);
            self.claude.task_runs.retain(|_, current| current != &id);
        }
    }
}
