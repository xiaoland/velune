use super::{HistoryConfig, HistoryError, HistoryFailureKind, Request};
use crate::{
    background,
    conversation::{
        BackgroundTaskInfo, BackgroundTaskList, BackgroundTaskOutput, BackgroundTaskOutputStatus,
        BackgroundTaskStatus as Status,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};

const LIMIT: usize = 128;
const OUTPUT_LIMIT: usize = 65_536;
const UNREADABLE: &str = "无法读取 Claude 后台任务记录。";
const PARTIAL: &str = "只能读取部分 Claude 后台任务记录。";

#[derive(Deserialize, Serialize)]
pub(super) struct Cursor {
    identity: String,
    offset: u64,
    anchor: String,
    size: u64,
    modified: u64,
    damage: Option<Damage>,
}

#[derive(Deserialize, Serialize)]
struct Damage {
    offset: u64,
    length: u64,
    digest: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Transcript {
    cursor: Cursor,
    reset: bool,
    records: Vec<Value>,
    project: String,
    owner_started_at: Option<u64>,
    has_more: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Shell,
    Monitor,
    Mcp,
    Agent,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Shell => "local_bash",
            Self::Monitor => "monitor",
            Self::Mcp => "mcp_task",
            Self::Agent => "local_agent",
        }
    }
}

enum Tool {
    Task(Kind, Option<String>),
    Stop(String),
}

struct Entry {
    kind: Kind,
    title: Option<String>,
    terminal: Option<Status>,
    observed_at: Option<u64>,
    file: Option<String>,
    result: Option<(String, bool)>,
    sequence: u64,
}

#[derive(Default)]
pub struct ClaudeTasks {
    cursor: Option<Cursor>,
    tools: BTreeMap<String, Tool>,
    tool_order: VecDeque<String>,
    tasks: BTreeMap<String, Entry>,
    sequence: u64,
    project: String,
    owner_started_at: Option<u64>,
    readable: bool,
}

impl ClaudeTasks {
    pub fn refresh(&mut self, config: &HistoryConfig, native_id: &str) -> Result<(), HistoryError> {
        self.owner_started_at = None;
        self.readable = false;
        loop {
            let response = Request::BackgroundTasks {
                native_id,
                cursor: self.cursor.as_ref(),
            }
            .run(config, "")?;
            let reply: Transcript = serde_json::from_slice(&response).map_err(|_| {
                HistoryError::new(HistoryFailureKind::ProviderRead, "background_tasks")
            })?;
            if reply.reset {
                *self = Self::default();
            }
            self.cursor = Some(reply.cursor);
            self.project = reply.project;
            self.observe_records(reply.records);
            self.prune_finished();
            if !reply.has_more {
                self.owner_started_at = reply.owner_started_at;
                self.readable = true;
                return Ok(());
            }
        }
    }

    fn observe_records(&mut self, records: Vec<Value>) {
        for record in records {
            match record["type"].as_str() {
                Some("assistant") => self.observe_tools(&record["blocks"]),
                Some("user") => self.observe_receipt(&record),
                Some("status") => self.observe_attachment(&record),
                Some("notice") => {
                    if let Some(text) = record["text"].as_str() {
                        self.observe_notice(text);
                    }
                }
                Some("notice_blocks") => {
                    if let Some(text) = first_text(&record["blocks"]) {
                        self.observe_notice(text);
                    }
                }
                _ => {}
            }
        }
    }

    fn observe_tools(&mut self, blocks: &Value) {
        for block in array(blocks) {
            let (Some(id), Some(name)) = (block["id"].as_str(), block["name"].as_str()) else {
                continue;
            };
            let title = || nonempty(&block["description"]).map(|s| background::text(s, 512).0);
            let tool = match name {
                "Bash" => Tool::Task(Kind::Shell, title()),
                "Monitor" => Tool::Task(Kind::Monitor, title()),
                "Agent" | "Task" => Tool::Task(Kind::Agent, title()),
                "TaskStop" => {
                    let Some(target) = nonempty(&block["task_id"]) else {
                        continue;
                    };
                    Tool::Stop(target.into())
                }
                _ => {
                    let Some((server, tool)) =
                        name.strip_prefix("mcp__").and_then(|s| s.split_once("__"))
                    else {
                        continue;
                    };
                    Tool::Task(
                        Kind::Mcp,
                        title().or_else(|| Some(format!("{server}/{tool}"))),
                    )
                }
            };
            if self.tools.insert(id.into(), tool).is_none() {
                self.tool_order.push_back(id.into());
            }
        }
        while self.tool_order.len() > 1024 {
            if let Some(id) = self.tool_order.pop_front() {
                self.tools.remove(&id);
            }
        }
    }

    fn observe_receipt(&mut self, record: &Value) {
        let receipt = &record["receipt"];
        for block in array(&record["blocks"]) {
            if block["type"] != "tool_result" || block["is_error"] == true {
                continue;
            }
            let tool = block["tool_use_id"]
                .as_str()
                .and_then(|id| self.tools.get(id));
            let tool = match tool {
                Some(Tool::Stop(target)) => {
                    if receipt["task_type"] == "local_bash"
                        && let Some(id) = nonempty(&receipt["task_id"])
                        && id == target
                        && let Some(task) = self.entry(id, Kind::Shell, None)
                    {
                        task.terminal.get_or_insert(Status::Cancelled);
                    }
                    continue;
                }
                Some(Tool::Task(kind, title)) => Some((*kind, title)),
                None => None,
            };
            let text = first_text(&block["content"]);
            let (id, kind) = if let Some(id) = nonempty(&receipt["backgroundTaskId"])
                && tool.is_none_or(|(kind, _)| kind == Kind::Shell)
            {
                (id, Kind::Shell)
            } else if let Some(id) = nonempty(&receipt["taskId"])
                && tool.is_some_and(|(kind, _)| kind == Kind::Monitor)
            {
                (id, Kind::Monitor)
            } else if tool.is_some_and(|(kind, _)| kind == Kind::Mcp)
                && receipt.is_array()
                && let Some(text) = text.filter(|s| s.starts_with("MCP tool \""))
                && let Some((_, tail)) =
                    text.split_once(". It was moved to the background as task ")
                && let Some((id, _)) = tail.split_once(" and keeps running;")
            {
                (id, Kind::Mcp)
            } else {
                continue;
            };
            let title = tool.and_then(|(_, title)| title.clone());
            let path = nonempty(&receipt["backgroundOutputPath"]).or_else(|| {
                let (_, tail) = text?.split_once(". Output is being written to: ")?;
                tail.split_once(". You will be notified")
                    .map(|(path, _)| path)
            });
            if let Some(task) = self.entry(id, kind, title) {
                task.observed_at = record["at"].as_u64().or(task.observed_at);
                task.record_file(id, path);
            }
        }
    }

    fn observe_attachment(&mut self, record: &Value) {
        let kind = match record["taskType"].as_str() {
            Some("local_bash") => Kind::Shell,
            Some("mcp_task") => Kind::Mcp,
            // local_agent receipts are not background panel tasks.
            _ => return,
        };
        if let Some(id) = nonempty(&record["taskId"])
            && let Some(task) = self.entry(
                id,
                kind,
                nonempty(&record["description"]).map(str::to_owned),
            )
        {
            task.observed_at = record["at"].as_u64().or(task.observed_at);
            task.record_file(id, nonempty(&record["outputFilePath"]));
            if let Some(state) = terminal(nonempty(&record["status"])) {
                task.terminal = Some(state);
            }
        }
    }

    fn observe_notice(&mut self, text: &str) {
        let Some(body) = text
            .trim()
            .strip_prefix("<task-notification>")
            .and_then(|body| body.strip_suffix("</task-notification>"))
        else {
            return;
        };
        // Status and paths are envelope fields, never data from the tool's output.
        let envelope = body.split("<result>").next().unwrap_or(body);
        let envelope = envelope.split("<event>").next().unwrap_or(envelope);
        let Some(id) = tag(envelope, "task-id") else {
            return;
        };
        let summary = tag(envelope, "summary");
        let tool = tag(envelope, "tool-use-id").and_then(|id| self.tools.get(id));
        let fallback = summary.and_then(|s| notice_description(s, id));
        let (kind, title) = if let Some(Tool::Task(kind, title)) = tool {
            (*kind, title.clone())
        } else if let Some((kind, title)) = fallback {
            (kind, Some(title.into()))
        } else if let Some(task) = self.tasks.get(id) {
            (task.kind, None)
        } else {
            return;
        };
        if let Some(task) = self.entry(id, kind, title) {
            task.record_file(id, tag(envelope, "output-file"));
            if let Some(state) = terminal(tag(envelope, "status")) {
                task.terminal = Some(state);
            }
            if let Some(output) = tag(body, "result").or_else(|| tag(body, "event")) {
                task.result = Some(background::text(output, OUTPUT_LIMIT));
            }
        }
    }

    fn entry(&mut self, id: &str, kind: Kind, title: Option<String>) -> Option<&mut Entry> {
        if !valid_id(id) || kind == Kind::Agent {
            return None;
        }
        self.sequence += 1;
        let task = self.tasks.entry(id.into()).or_insert(Entry {
            kind,
            title: None,
            terminal: None,
            observed_at: None,
            file: None,
            result: None,
            sequence: 0,
        });
        task.sequence = self.sequence;
        if kind != Kind::Shell {
            task.kind = kind;
        }
        if let Some(title) = title.filter(|_| task.title.is_none()) {
            task.title = Some(background::text(&title, 512).0);
        }
        Some(task)
    }

    fn prune_finished(&mut self) {
        let mut finished: Vec<_> = self
            .tasks
            .values()
            .filter(|entry| entry.terminal.is_some())
            .map(|entry| entry.sequence)
            .collect();
        if finished.len() > LIMIT {
            let cutoff = finished.len() - LIMIT;
            let cutoff = *finished.select_nth_unstable(cutoff).1;
            self.tasks
                .retain(|_, entry| entry.terminal.is_none() || entry.sequence >= cutoff);
        }
    }

    pub fn merge(
        &self,
        mut live: BackgroundTaskList,
        externally_active: bool,
    ) -> BackgroundTaskList {
        let mut matches = BTreeMap::new();
        for id in live
            .tasks
            .iter()
            .filter_map(|task| live_native_id(&task.id))
        {
            *matches.entry(id.to_owned()).or_insert(0) += 1;
        }
        // Matching is by Claude's native task ID, never by title or an MCP server's ID.
        for task in &mut live.tasks {
            let Some(id) = live_native_id(&task.id) else {
                continue;
            };
            // A transcript without run_id cannot settle one of two incarnations.
            if matches.get(id) != Some(&1) {
                continue;
            }
            let Some(entry) = self.tasks.get(id) else {
                continue;
            };
            if task.status == Status::Unknown || entry.terminal.is_some() {
                task.status = entry.terminal.unwrap_or(task.status);
            }
            if !matches!(task.status, Status::Running | Status::Stopping) {
                task.can_stop = false;
            }
            if task.kind == "local_bash" || task.kind == "task" {
                task.kind = entry.kind.label().into();
            }
            if task.title == "后台任务" || task.title == "task" || task.title == "local_bash" {
                if let Some(title) = &entry.title {
                    task.title = title.clone();
                }
            }
            task.can_read_output |= entry.can_read();
        }
        let mut history: Vec<_> = self
            .tasks
            .iter()
            .filter(|(id, _)| !matches.contains_key(*id))
            .collect();
        history.sort_unstable_by_key(|(_, entry)| std::cmp::Reverse(entry.sequence));
        let mut inactive = 0;
        live.tasks
            .extend(history.into_iter().filter_map(|(id, entry)| {
                let status = entry.terminal.unwrap_or_else(|| {
                    if self
                        .owner_started_at
                        .zip(entry.observed_at)
                        .is_some_and(|(owner, at)| at >= owner)
                    {
                        Status::Running
                    } else {
                        Status::Unknown
                    }
                });
                if status != Status::Running {
                    inactive += 1;
                    if inactive > LIMIT {
                        return None;
                    }
                }
                Some(BackgroundTaskInfo {
                    id: format!("history:{id}"),
                    kind: entry.kind.label().into(),
                    title: entry.title.clone().unwrap_or_else(|| "后台任务".into()),
                    status,
                    conversation_id: None,
                    child_session_id: None,
                    can_stop: false,
                    can_read_output: entry.can_read(),
                })
            }));
        live.managed_elsewhere |=
            externally_active || (self.owner_started_at.is_some() && !live.live);
        if !self.readable && (!live.live || live.tasks.is_empty()) {
            live.issue = live.issue.or_else(|| Some(UNREADABLE.into()));
        } else if self
            .cursor
            .as_ref()
            .is_some_and(|cursor| cursor.damage.is_some())
        {
            live.issue = live.issue.or_else(|| Some(PARTIAL.into()));
        }
        live.live |= self.readable;
        live
    }

    pub fn output(
        &self,
        config: &HistoryConfig,
        session: &str,
        task: &str,
    ) -> Option<BackgroundTaskOutput> {
        let id = task
            .strip_prefix("history:")
            .or_else(|| live_native_id(task))?;
        let entry = self.tasks.get(id)?;
        if !entry.can_read() {
            return None;
        }
        let file = entry
            .file
            .as_deref()
            .and_then(|path| read_output_file(config, session, Some(&self.project), id, path));
        let result = file.or_else(|| entry.result.clone());
        let (status, text, truncated, issue) = match result {
            Some((text, truncated)) => (BackgroundTaskOutputStatus::Ready, text, truncated, None),
            None => (
                BackgroundTaskOutputStatus::Failed,
                String::new(),
                false,
                Some("无法读取任务的输出文件。".into()),
            ),
        };
        Some(BackgroundTaskOutput {
            request_id: format!("claude-transcript:{id}"),
            task_id: task.into(),
            status,
            text,
            truncated,
            issue,
        })
    }
}

impl Entry {
    fn can_read(&self) -> bool {
        self.file.is_some() || self.result.is_some()
    }

    fn record_file(&mut self, id: &str, path: Option<&str>) {
        if let Some(path) = path.filter(|path| {
            path.starts_with('/')
                && path.len() < 4096
                && path.ends_with(&format!("/tasks/{id}.output"))
        }) {
            self.file = Some(path.into());
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn array(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.is_empty())
}

fn first_text(value: &Value) -> Option<&str> {
    value
        .as_str()
        .or_else(|| array(value).find_map(|block| nonempty(&block["text"])))
}

fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(&format!("<{name}>"))?;
    let (value, _) = rest.split_once(&format!("</{name}>"))?;
    Some(value.trim()).filter(|value| !value.is_empty())
}

fn notice_description<'a>(summary: &'a str, id: &str) -> Option<(Kind, &'a str)> {
    if let Some((title, _)) = summary
        .strip_prefix("Background command \"")
        .and_then(|s| s.rsplit_once('"'))
    {
        return Some((Kind::Shell, title));
    }
    if let Some((title, _)) = summary
        .strip_prefix("Monitor \"")
        .and_then(|s| s.rsplit_once('"'))
    {
        return Some((Kind::Monitor, title));
    }
    let (title, _) = summary
        .strip_prefix(&format!("MCP task {id} ("))?
        .rsplit_once(')')?;
    Some((Kind::Mcp, title))
}

fn terminal(state: Option<&str>) -> Option<Status> {
    match background::status(state?) {
        status @ (Status::Completed | Status::Failed | Status::Cancelled) => Some(status),
        _ => None,
    }
}

#[cfg(test)]
mod tests;

pub(crate) fn live_native_id(public: &str) -> Option<&str> {
    let (_, rest) = public.split_once(':')?;
    let (len, reference) = rest.split_once(':')?;
    reference
        .get(..len.parse::<usize>().ok()?)
        .filter(|id| valid_id(id))
}

pub(crate) fn read_output_file(
    config: &HistoryConfig,
    session: &str,
    project: Option<&str>,
    id: &str,
    path: &str,
) -> Option<(String, bool)> {
    #[derive(Deserialize)]
    struct FileOutput {
        available: bool,
        #[serde(default)]
        text: String,
        #[serde(default)]
        truncated: bool,
    }
    let reply = Request::BackgroundOutput {
        native_id: session,
        project,
        task_id: id,
        path,
    }
    .run(config, "")
    .ok()?;
    let result: FileOutput = serde_json::from_slice(&reply).ok()?;
    result.available.then(|| {
        let (text, bounded) = background::text(&result.text, OUTPUT_LIMIT);
        (text, result.truncated || bounded)
    })
}
