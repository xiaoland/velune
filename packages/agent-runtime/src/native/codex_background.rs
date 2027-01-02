use super::*;
use crate::work::BackgroundWorkKind;
use std::time::Instant;

const LIST_METHOD: &str = "thread/backgroundTerminals/list";
const STOP_METHOD: &str = "thread/backgroundTerminals/terminate";

#[derive(Default)]
pub(super) struct Terminals {
    tasks: BTreeMap<String, Entry>,
    list: Option<List>,
    stops: BTreeMap<u64, (String, Instant)>,
    inventory: Inventory,
    issue: Option<&'static str>,
}

#[derive(Default, PartialEq, Eq)]
enum Inventory {
    #[default]
    Unobserved,
    Known,
    Unknown,
}

struct Entry {
    process: String,
    title: String,
    status: BackgroundTaskStatus,
    stop_confirmed: bool,
}

struct List {
    request: u64,
    deadline: Instant,
    entries: BTreeMap<String, (Entry, DataRetention)>,
    cursors: BTreeMap<String, DataRetention>,
    changed: BTreeMap<String, DataRetention>,
}

impl Entry {
    fn active(&self) -> bool {
        matches!(
            self.status,
            BackgroundTaskStatus::Running | BackgroundTaskStatus::Stopping
        )
    }
}

impl Terminals {
    pub(super) fn contains(&self, task: &str) -> bool {
        self.tasks.contains_key(task)
    }

    pub(super) fn active_work(&self) -> impl Iterator<Item = BackgroundTask> + '_ {
        self.tasks
            .values()
            .filter(|task| self.inventory != Inventory::Unknown && task.active())
            .map(|task| BackgroundTask {
                parent_conversation_id: None,
                conversation_id: None,
                kind: BackgroundWorkKind::Task,
                state: match task.status {
                    BackgroundTaskStatus::Stopping => BackgroundState::Stopping,
                    _ => BackgroundState::Running,
                },
            })
    }

    pub(super) fn settling(&self) -> bool {
        self.inventory == Inventory::Unknown || self.list.is_some()
    }

    fn has_active(&self) -> bool {
        self.tasks.values().any(Entry::active)
    }

    fn list_failed(&mut self, issue: &'static str) {
        self.inventory = Inventory::Unknown;
        self.issue = Some(issue);
    }

    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.list
            .as_ref()
            .map(|list| list.deadline)
            .into_iter()
            .chain(self.stops.values().map(|(_, deadline)| *deadline))
            .min()
    }

    fn expire_list(&mut self, now: Instant) {
        if self.list.as_ref().is_some_and(|list| list.deadline <= now) {
            self.list = None;
            self.list_failed("Codex 后台终端状态未知，查询超时。");
        }
    }

    fn prune(&mut self) {
        while self.tasks.len() > 128
            && let Some(id) = self
                .tasks
                .iter()
                .find_map(|(id, entry)| (!entry.active()).then(|| id.clone()))
        {
            self.tasks.remove(&id);
        }
    }

    fn task_list(&self, connected: bool) -> BackgroundTaskList {
        let live = connected && self.inventory == Inventory::Known;
        let tasks = self
            .tasks
            .iter()
            .map(|(id, entry)| BackgroundTaskInfo {
                id: id.clone(),
                kind: "shell".into(),
                title: entry.title.clone(),
                status: if !live && entry.active() {
                    BackgroundTaskStatus::Unknown
                } else {
                    entry.status
                },
                conversation_id: None,
                child_session_id: None,
                can_stop: live && entry.status == BackgroundTaskStatus::Running,
                can_read_output: false,
            })
            .collect();
        BackgroundTaskList {
            managed_elsewhere: false,
            tasks,
            live,
            issue: if connected {
                self.issue
                    .or(self.list.as_ref().map(|_| "正在核对 Codex 后台终端。"))
                    .map(str::to_owned)
            } else {
                None
            },
        }
    }
}

impl NativeSession {
    pub fn has_active_background_terminals(&self) -> bool {
        self.codex.terminals.has_active()
    }

    pub fn codex_background_checking(&self) -> bool {
        self.config.kind == NativeKind::Codex166
            && !self.failed
            && !self.process_ended
            && self.codex.terminals.settling()
    }

    pub(super) fn codex_background_tasks(&self) -> Result<Retained<BackgroundTaskList>> {
        let retention = self
            .data
            .try_clone(|owner| matches!(owner, DataOwner::Task(_)))?;
        let connected = !self.failed && !self.process_ended && self.native_id.is_some();
        Ok(Retained::from_parts(
            self.codex.terminals.task_list(connected),
            retention,
        ))
    }

    pub fn refresh_background_tasks(&mut self, manual: bool) {
        if manual {
            match self.config.kind {
                NativeKind::Codex166 => self.codex_start_terminal_list(),
                NativeKind::ClaudeCode => self.claude_refresh_background_tasks(),
                NativeKind::DeepSeek => {}
            }
        }
    }

    pub(super) fn codex_stop_background_task(&mut self, task: &str) -> Result<()> {
        self.codex_retry_terminal_list();
        let terminals = &mut self.codex.terminals;
        let (Some(thread), Some(entry)) = (&self.native_id, terminals.tasks.get_mut(task)) else {
            return Err(Error::new("当前不能独立停止此 Codex 后台终端"));
        };
        if self.failed
            || self.process_ended
            || terminals.inventory != Inventory::Known
            || entry.status != BackgroundTaskStatus::Running
        {
            return Err(Error::new("当前不能独立停止此 Codex 后台终端"));
        }
        let deadline = Instant::now() + rpc::CONTROL_TIMEOUT;
        let request = self.rpc.enqueue_request_with_class(
            STOP_METHOD,
            &json!({"threadId": thread, "processId": entry.process}),
            crate::transport::WriteClass::ProtocolReplyCancel,
            deadline,
        )?;
        entry.status = BackgroundTaskStatus::Stopping;
        terminals.stops.insert(request, (task.into(), deadline));
        Ok(())
    }

    pub(super) fn codex_start_terminal_list(&mut self) {
        let terminals = &mut self.codex.terminals;
        if self.failed || self.process_ended || terminals.list.is_some() {
            return;
        }
        let Some(thread) = &self.native_id else {
            return;
        };
        let deadline = Instant::now() + rpc::CONTROL_TIMEOUT;
        match self
            .rpc
            .enqueue_request(LIST_METHOD, &json!({"threadId": thread}), deadline)
        {
            Ok(request) => {
                terminals.list = Some(List {
                    request,
                    deadline,
                    entries: Default::default(),
                    cursors: Default::default(),
                    changed: Default::default(),
                });
            }
            Err(_) => terminals.list_failed("Codex 后台终端状态未知，查询暂未发出。"),
        }
    }

    pub(super) fn codex_poll_terminals(&mut self) {
        let now = Instant::now();
        let terminals = &mut self.codex.terminals;
        terminals.expire_list(now);
        terminals.stops.retain(|_, (id, deadline)| {
            if *deadline > now {
                return true;
            }
            if let Some(task) = terminals.tasks.get_mut(id)
                && task.status == BackgroundTaskStatus::Stopping
            {
                task.status = BackgroundTaskStatus::Running;
                terminals.issue = Some("Codex 后台终端停止请求超时。");
            }
            false
        });
    }

    pub(super) fn codex_retry_terminal_list(&mut self) {
        if self.codex.terminals.inventory == Inventory::Unknown {
            self.codex_start_terminal_list();
        }
    }

    pub(super) fn codex_terminal_item(&mut self, method: &str, params: &Value) {
        let item = &params["item"];
        if item["type"] != "commandExecution" || item["source"] != "unifiedExecStartup" {
            return;
        }
        let (Some(item_id), Some(process)) = (item["id"].as_str(), item["processId"].as_str())
        else {
            return;
        };
        let id = terminal_id(&self.epoch, item_id, process);
        let terminals = &mut self.codex.terminals;
        if method == "item/started" {
            if let std::collections::btree_map::Entry::Vacant(slot) =
                terminals.tasks.entry(id.clone())
            {
                slot.insert(Entry {
                    process: process.into(),
                    title: item["command"].as_str().unwrap_or(process).into(),
                    status: BackgroundTaskStatus::Running,
                    stop_confirmed: false,
                });
                self.data.retain(DataOwner::Task(id.clone()));
            }
        } else if let Some(task) = terminals.tasks.get_mut(&id) {
            task.status = match item["status"].as_str() {
                Some("completed") => BackgroundTaskStatus::Completed,
                Some("failed" | "declined") if task.stop_confirmed => {
                    BackgroundTaskStatus::Cancelled
                }
                Some("failed" | "declined") => BackgroundTaskStatus::Failed,
                _ => return,
            };
        }
        if let Some(list) = &mut terminals.list {
            list.changed.insert(id, self.data.branch());
        }
        terminals.prune();
        if terminals.inventory == Inventory::Unobserved {
            terminals.inventory = Inventory::Known;
        }
        self.codex_retry_terminal_list();
    }

    pub(super) fn codex_terminal_reply(&mut self, record: &Value) -> bool {
        let Some(request) = record["id"]
            .as_u64()
            .filter(|_| record.get("method").is_none())
        else {
            return false;
        };
        let state = &mut self.codex.terminals;
        state.expire_list(Instant::now());
        if let Some((id, _)) = state.stops.remove(&request) {
            if let Some(task) = state.tasks.get_mut(&id) {
                if record["result"]["terminated"] == true {
                    task.stop_confirmed = true;
                    if task.status == BackgroundTaskStatus::Failed {
                        task.status = BackgroundTaskStatus::Cancelled;
                    }
                } else if task.status == BackgroundTaskStatus::Stopping {
                    task.status = BackgroundTaskStatus::Running;
                    state.issue = Some("Codex 未确认停止此后台终端。");
                }
            }
            self.codex_start_terminal_list();
            return true;
        }
        if state
            .list
            .as_ref()
            .is_some_and(|list| list.request == request)
        {
            self.codex_terminal_list_page(record);
            return true;
        }
        false
    }

    fn codex_terminal_list_page(&mut self, record: &Value) {
        let state = &mut self.codex.terminals;
        let mut list = state.list.take().expect("correlated terminal list");
        let result = &record["result"];
        let Some(items) = result["data"].as_array() else {
            state.list_failed("Codex 后台终端状态未知，暂未取得清单。");
            return;
        };
        for value in items {
            let (Some(item), Some(process), Some(title)) = (
                value["itemId"].as_str(),
                value["processId"].as_str(),
                value["command"].as_str(),
            ) else {
                state.list_failed("Codex 后台终端状态未知，清单不完整。");
                return;
            };
            if item.is_empty() || process.is_empty() {
                state.list_failed("Codex 后台终端状态未知，清单缺少身份。");
                return;
            }
            let id = terminal_id(&self.epoch, item, process);
            list.entries.insert(
                id,
                (
                    Entry {
                        process: process.to_owned(),
                        title: title.to_owned(),
                        status: BackgroundTaskStatus::Running,
                        stop_confirmed: false,
                    },
                    self.data.branch(),
                ),
            );
        }
        if let Some(cursor) = result["nextCursor"].as_str() {
            if list
                .cursors
                .insert(cursor.to_owned(), self.data.branch())
                .is_none()
                && let Ok(request) = self.rpc.enqueue_request(
                    LIST_METHOD,
                    &json!({"threadId": self.native_id, "cursor": cursor}),
                    list.deadline,
                )
            {
                list.request = request;
                state.list = Some(list);
            } else {
                state.list_failed("Codex 后台终端状态未知，暂未取得完整清单。");
            }
            return;
        }
        for (id, task) in &mut state.tasks {
            if task.active() && !list.entries.contains_key(id) && !list.changed.contains_key(id) {
                task.status = BackgroundTaskStatus::Unknown;
            }
        }
        for (id, (mut entry, retention)) in list.entries {
            if list.changed.contains_key(&id) {
                continue;
            }
            if let Some(previous) = state.tasks.get(&id) {
                entry.stop_confirmed = previous.stop_confirmed;
                entry.status = match previous.status {
                    BackgroundTaskStatus::Unknown if !previous.stop_confirmed => {
                        BackgroundTaskStatus::Running
                    }
                    BackgroundTaskStatus::Unknown => BackgroundTaskStatus::Stopping,
                    status => status,
                };
            }
            self.data.insert(DataOwner::Task(id.clone()), retention);
            state.tasks.insert(id, entry);
        }
        state.prune();
        state.inventory = Inventory::Known;
        state.issue = None;
    }
}

fn terminal_id(epoch: &str, item: &str, process: &str) -> String {
    format!("codex-terminal:{epoch}:{}:{item}:{process}", item.len())
}
