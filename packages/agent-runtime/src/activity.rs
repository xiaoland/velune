use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, SystemTime},
};

mod claude_children;
use claude_children::read_session_facts;
mod tail;
pub(crate) use tail::record_unix_ms;
use tail::unfinished;
pub(crate) use tail::{CodexTurnBoundary, codex_turn_boundary};
pub use tail::{LastTurnFailure, last_turn_failed, scan_last_turn_failure};

pub use claude_children::{ChildFacts, Notice, SessionFacts, claude_running_ids};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionFormat {
    Codex,
    ClaudeCode,
    Pi,
}

impl SessionFormat {
    pub fn for_runtime(kind: crate::version::RuntimeKind) -> Option<Self> {
        use crate::version::RuntimeKind as Kind;
        match kind {
            Kind::Codex166 => Some(Self::Codex),
            Kind::ClaudeCode => Some(Self::ClaudeCode),
            Kind::Pi => Some(Self::Pi),
            Kind::DeepSeek | Kind::Acp | Kind::Devin | Kind::Cohub => None,
        }
    }

    fn depth(self) -> usize {
        match self {
            Self::Codex => 4,
            Self::ClaudeCode | Self::Pi => 2,
        }
    }

    fn native_id(self, path: &Path) -> Option<String> {
        let stem = path.file_stem()?.to_str()?;
        match self {
            Self::Codex => {
                let name = stem.strip_prefix("rollout-")?;
                let name = name.split_once('_').map_or(name, |(thread, _)| thread);
                (name.len() > 36).then(|| name[name.len() - 36..].to_owned())
            }
            Self::ClaudeCode => Some(stem.to_owned()),
            Self::Pi => path.to_str().map(str::to_owned),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signature {
    pub modified: SystemTime,
    pub len: u64,
}

pub fn signature(path: &Path) -> Option<Signature> {
    let metadata = fs::metadata(path).ok()?;
    Some(Signature {
        modified: metadata.modified().ok()?,
        len: metadata.len(),
    })
}

fn pi_header(path: &Path) -> Option<Value> {
    let mut line = String::new();
    BufReader::new(File::open(path).ok()?.take(65536))
        .read_line(&mut line)
        .ok()?;
    let value: Value = serde_json::from_str(&line).ok()?;
    (value["type"] == "session" && value["id"].as_str().is_some_and(|id| !id.is_empty()))
        .then_some(value)
}

fn pi_run_id(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        name.len() == 36
            && name.bytes().enumerate().all(|(index, value)| {
                if matches!(index, 8 | 13 | 18 | 23) {
                    value == b'-'
                } else {
                    value.is_ascii_hexdigit()
                }
            })
    })
}

fn pi_run_slot(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .and_then(|name| name.strip_prefix("run-"))
        .is_some_and(|slot| {
            slot.parse::<u32>()
                .is_ok_and(|index| index.to_string() == slot)
        })
}

fn pi_header_id(header: &Value) -> Option<&str> {
    header["id"]
        .as_str()
        .filter(|id| !id.is_empty() && !id.chars().any(char::is_control))
}

fn pi_layout_parent(path: &Path) -> Option<PathBuf> {
    let source = |stem: &Path| {
        let mut file = stem.as_os_str().to_os_string();
        file.push(".jsonl");
        PathBuf::from(file)
    };
    let directory = path.parent()?;
    let run = directory.parent()?;
    if path.file_name()? == "session.jsonl"
        && pi_run_slot(directory.file_name()?)
        && pi_run_id(run.file_name()?)
    {
        return Some(source(run.parent()?));
    }
    if run.file_name()? == "forks" {
        return Some(source(run.parent()?));
    }
    None
}

fn pi_path_admitted(path: &Path, root: &Path, depth: usize) -> bool {
    if depth > 16 || !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file()) {
        return false;
    }
    let Ok(within) = path.strip_prefix(root) else {
        return false;
    };
    if within
        .components()
        .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return false;
    }
    let mut directory = path.parent();
    while let Some(current) = directory.filter(|directory| *directory != root) {
        if !fs::symlink_metadata(current).is_ok_and(|metadata| metadata.is_dir()) {
            return false;
        }
        directory = current.parent();
    }
    if matches!(within.components().count(), 1 | 2) {
        return path
            .extension()
            .is_some_and(|extension| extension == "jsonl");
    }
    let Some(parent) = pi_layout_parent(path) else {
        return false;
    };
    pi_header(path).is_some_and(|header| {
        header["parentSession"].as_str().map(Path::new) == Some(parent.as_path())
    }) && pi_header(&parent).is_some()
        && pi_path_admitted(&parent, root, depth + 1)
}

fn session_files(
    format: SessionFormat,
    root: &Path,
    mut visit: impl FnMut(&Path, &fs::Metadata, Option<&Value>),
) {
    fn walk(
        directory: &Path,
        depth: usize,
        visit: &mut dyn FnMut(&Path, &fs::Metadata, Option<&Value>),
    ) {
        let Ok(entries) = fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() && depth > 1 && entry.file_name() != "subagents" {
                walk(&path, depth - 1, visit);
            } else if kind.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension == "jsonl")
                && let Ok(metadata) = entry.metadata()
            {
                visit(&path, &metadata, None);
            }
        }
    }
    if format == SessionFormat::Pi {
        fn pi_walk(
            directory: &Path,
            workspace: bool,
            depth: usize,
            parent: Option<&Path>,
            modern: bool,
            visit: &mut dyn FnMut(&Path, &fs::Metadata, Option<&Value>),
        ) {
            if depth > 16 {
                return;
            }
            let Ok(entries) = fs::read_dir(directory) else {
                return;
            };
            for entry in entries.flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if workspace && kind.is_dir() {
                    pi_walk(&path, false, depth + 1, None, false, visit);
                }
                if !kind.is_file() || path.extension().is_none_or(|ext| ext != "jsonl") {
                    continue;
                }
                if modern && entry.file_name() != "session.jsonl" {
                    continue;
                }
                let header = pi_header(&path);
                if let Some(parent) = parent
                    && header.as_ref().is_none_or(|header| {
                        header["parentSession"].as_str().map(Path::new) != Some(parent)
                    })
                {
                    continue;
                }
                if let Ok(metadata) = entry.metadata() {
                    visit(&path, &metadata, header.as_ref());
                }
                if header.is_none() {
                    continue;
                }
                let stem = path.with_extension("");
                if !fs::symlink_metadata(&stem).is_ok_and(|meta| meta.is_dir()) {
                    continue;
                }
                let forks = stem.join("forks");
                if fs::symlink_metadata(&forks).is_ok_and(|meta| meta.is_dir())
                    && let Ok(runs) = fs::read_dir(forks)
                {
                    for run in runs.flatten() {
                        if run.file_type().is_ok_and(|kind| kind.is_dir()) {
                            pi_walk(&run.path(), false, depth + 1, Some(&path), false, visit);
                        }
                    }
                }
                if let Ok(runs) = fs::read_dir(stem) {
                    for run in runs.flatten() {
                        if pi_run_id(&run.file_name())
                            && run.file_type().is_ok_and(|kind| kind.is_dir())
                            && let Ok(slots) = fs::read_dir(run.path())
                        {
                            for slot in slots.flatten() {
                                if pi_run_slot(&slot.file_name())
                                    && slot.file_type().is_ok_and(|kind| kind.is_dir())
                                {
                                    pi_walk(
                                        &slot.path(),
                                        false,
                                        depth + 1,
                                        Some(&path),
                                        true,
                                        visit,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        pi_walk(root, true, 0, None, false, &mut visit);
    } else {
        walk(root, format.depth(), &mut visit);
    }
}

fn latest(found: &mut Option<(PathBuf, SystemTime)>, path: &Path, metadata: &fs::Metadata) {
    let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    if found.as_ref().is_none_or(|(_, at)| modified > *at) {
        *found = Some((path.to_owned(), modified));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStore {
    pub format: SessionFormat,
    pub agent_dir: PathBuf,
    pub sessions: PathBuf,
}

impl SessionStore {
    pub fn locate(&self, native_id: &str) -> Option<PathBuf> {
        if self.format == SessionFormat::Pi {
            if crate::history::pi_session_id(native_id).is_some() {
                return self.paths().remove(native_id);
            }
            let path = Path::new(native_id);
            return pi_path_admitted(path, &self.sessions, 0).then(|| path.to_owned());
        }
        if self.format == SessionFormat::ClaudeCode
            && let Some((session, agent)) = native_id.split_once("/agent-")
        {
            if agent.is_empty()
                || !agent
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            {
                return None;
            }
            let parent = self.locate(session)?;
            let directory = parent.parent()?.join(session).join("subagents");
            let path = directory.join(format!("agent-{agent}.jsonl"));
            return (path.is_file()
                && !path.is_symlink()
                && !directory.is_symlink()
                && !directory.parent().is_some_and(|parent| parent.is_symlink()))
            .then_some(path);
        }
        let mut found: Option<(PathBuf, SystemTime)> = None;
        session_files(self.format, &self.sessions, |path, metadata, _| {
            if self.format.native_id(path).as_deref() == Some(native_id) {
                latest(&mut found, path, metadata);
            }
        });
        found.map(|(path, _)| path)
    }

    /// Whether a file event at `relative` (below `sessions`) may change
    /// `native_id`, judged by the path alone. Events that do not name a
    /// transcript (watchers may coalesce to directories) conservatively match.
    /// `None` when identity is not in the path (Pi SDK ids live in headers).
    pub fn event_may_touch(&self, relative: &Path, native_id: &str) -> Option<bool> {
        let transcript = relative.extension().is_some_and(|ext| ext == "jsonl");
        Some(match self.format {
            SessionFormat::Pi => return None,
            _ if !transcript => true,
            SessionFormat::Codex => self.format.native_id(relative).as_deref() == Some(native_id),
            SessionFormat::ClaudeCode => {
                let (parent, agent) = match native_id.split_once('/') {
                    Some((parent, agent)) => (parent, Some(agent)),
                    None => (native_id, None),
                };
                let stem = relative.file_stem().and_then(|stem| stem.to_str());
                let parts: Vec<_> = relative.iter().filter_map(|part| part.to_str()).collect();
                match parts.as_slice() {
                    // <project>/<session>.jsonl; removing a parent also affects its subagents.
                    [_, _] => stem == Some(parent),
                    // <project>/<session>/subagents/<agent>.jsonl
                    [_, session, "subagents", _] => *session == parent && stem == agent,
                    _ => true,
                }
            }
        })
    }

    pub fn paths(&self) -> HashMap<String, PathBuf> {
        if self.format == SessionFormat::Pi {
            let mut by_id: HashMap<String, Option<PathBuf>> = HashMap::new();
            let mut paths = HashMap::new();
            session_files(self.format, &self.sessions, |path, _, header| {
                if let Some(path_text) = path.to_str() {
                    paths.insert(path_text.to_owned(), path.to_owned());
                    if let Some(id) = header.and_then(pi_header_id) {
                        let reference = format!("pi-session:{id}");
                        by_id
                            .entry(reference)
                            .and_modify(|path| *path = None)
                            .or_insert_with(|| Some(path.to_owned()));
                    }
                }
            });
            paths.extend(by_id.into_iter().filter_map(|(id, path)| Some((id, path?))));
            return paths;
        }
        let mut found = HashMap::<String, Option<(PathBuf, SystemTime)>>::new();
        session_files(self.format, &self.sessions, |path, metadata, _| {
            if let Some(id) = self.format.native_id(path) {
                latest(found.entry(id).or_default(), path, metadata);
            }
        });
        found
            .into_iter()
            .filter_map(|(id, found)| Some((id, found?.0)))
            .collect()
    }

    pub fn running(&self, processes: &mut Processes) -> Vec<String> {
        match self.format {
            SessionFormat::Codex => {
                let writers = self.codex_writers();
                if writers.is_empty() {
                    return Vec::new();
                }
                let mut segments = HashMap::<String, Option<(PathBuf, SystemTime)>>::new();
                session_files(self.format, &self.sessions, |path, metadata, _| {
                    if let Some(id) = self.format.native_id(path)
                        && writers.contains(&id)
                    {
                        latest(segments.entry(id).or_default(), path, metadata);
                    }
                });
                segments
                    .into_iter()
                    .filter_map(|(id, found)| {
                        let (path, _) = found?;
                        unfinished(self.format, &path).then_some(id)
                    })
                    .collect()
            }
            SessionFormat::ClaudeCode => self.claude_busy(processes),
            SessionFormat::Pi => {
                let pis = processes.pi();
                if pis.is_empty() {
                    return Vec::new();
                }
                let mut running = Vec::new();
                let mut counts = HashMap::<String, usize>::new();
                session_files(self.format, &self.sessions, |path, metadata, header| {
                    let id = header.and_then(pi_header_id);
                    if let Some(id) = id {
                        *counts.entry(id.to_owned()).or_default() += 1;
                    }
                    if pi_running(path, metadata, pis)
                        && let Some(path) = path.to_str()
                    {
                        running.push((path.to_owned(), id.map(str::to_owned)));
                    }
                });
                running
                    .into_iter()
                    .map(|(path, id)| match id.as_deref() {
                        Some(id) if counts[id] == 1 => format!("pi-session:{id}"),
                        _ => path,
                    })
                    .collect()
            }
        }
    }

    pub fn is_running(&self, native_id: &str, path: &Path, processes: &mut Processes) -> bool {
        match self.format {
            SessionFormat::Codex => {
                locked(&self.codex_lock(native_id)) && unfinished(self.format, path)
            }
            SessionFormat::ClaudeCode => {
                self.claude_busy(processes).iter().any(|id| id == native_id)
            }
            SessionFormat::Pi => {
                fs::metadata(path).is_ok_and(|metadata| pi_running(path, &metadata, processes.pi()))
            }
        }
    }

    fn codex_lock(&self, thread_id: &str) -> PathBuf {
        self.agent_dir
            .join("thread-writer-locks")
            .join(format!("{thread_id}.lock"))
    }

    fn codex_writers(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.agent_dir.join("thread-writer-locks")) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let id = path.file_stem()?.to_str()?;
                (path
                    .extension()
                    .is_some_and(|extension| extension == "lock")
                    && !id.starts_with('.')
                    && locked(&path))
                .then(|| id.to_owned())
            })
            .collect()
    }

    pub(crate) fn claude_other_owner(&self, native_id: &str, own_pid: u32) -> bool {
        let Ok(entries) = fs::read_dir(self.agent_dir.join("sessions")) else {
            return false;
        };
        #[cfg(not(target_os = "linux"))]
        let mut processes = Processes::default();
        entries.flatten().any(|entry| {
            let Some(pid) = entry
                .path()
                .file_stem()
                .and_then(|name| name.to_str())
                .and_then(|name| name.parse::<u32>().ok())
            else {
                return false;
            };
            if pid == own_pid || entry.path().extension().is_none_or(|ext| ext != "json") {
                return false;
            }
            let Some(record) = fs::read(entry.path())
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            else {
                return false;
            };
            if record["sessionId"] != native_id || record["pid"].as_u64() != Some(u64::from(pid)) {
                return false;
            }
            #[cfg(target_os = "linux")]
            {
                fs::read_to_string(format!("/proc/{pid}/stat"))
                    .ok()
                    .and_then(|stat| {
                        let start = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?;
                        Some(record["procStart"] == start)
                    })
                    .unwrap_or(false)
            }
            #[cfg(not(target_os = "linux"))]
            {
                record["procStart"]
                    .as_str()
                    .is_some_and(|start| processes.alive(pid, Some(start)))
            }
        })
    }

    fn claude_busy(&self, processes: &mut Processes) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.agent_dir.join("sessions")) else {
            return Vec::new();
        };
        let live = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let pid: u32 = path
                    .file_name()?
                    .to_str()?
                    .strip_suffix(".json")?
                    .parse()
                    .ok()?;
                let record: Value = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
                (record["pid"].as_u64() == Some(u64::from(pid))).then_some(())?;
                let session = record["sessionId"].as_str()?.to_owned();
                processes
                    .alive(pid, record["procStart"].as_str())
                    .then_some((
                        session,
                        matches!(record["status"].as_str(), Some("busy" | "waiting")),
                    ))
            })
            .collect::<Vec<_>>();
        let facts: Vec<SessionFacts> = live
            .into_iter()
            .map(|(session, busy)| match self.locate(&session) {
                Some(transcript) => read_session_facts(&session, &transcript, busy),
                None => SessionFacts {
                    session,
                    busy,
                    children: Vec::new(),
                    notices: Vec::new(),
                },
            })
            .collect();
        claude_running_ids(&facts)
    }
}

fn pi_running(path: &Path, metadata: &fs::Metadata, pis: &[PiProcess]) -> bool {
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    let candidates: Vec<&PiProcess> = pis
        .iter()
        .filter(|process| modified + Duration::from_secs(2) >= process.started)
        .collect();
    if candidates.is_empty() {
        return false;
    }
    let Some(cwd) = pi_session_cwd(path) else {
        return false;
    };
    candidates.iter().any(|process| process.cwd == cwd) && unfinished(SessionFormat::Pi, path)
}

fn pi_session_cwd(path: &Path) -> Option<PathBuf> {
    let mut line = String::new();
    BufReader::new(File::open(path).ok()?)
        .read_line(&mut line)
        .ok()?;
    let header: Value = serde_json::from_str(&line).ok()?;
    (header["type"] == "session").then_some(())?;
    header["cwd"].as_str().map(PathBuf::from)
}

#[cfg(unix)]
fn locked(path: &Path) -> bool {
    use std::os::fd::AsRawFd;
    let Ok(file) = File::open(path) else {
        return false;
    };
    // SAFETY: an all-zero `flock` is a valid value of the plain C struct.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as _;
    lock.l_whence = libc::SEEK_SET as _;
    // SAFETY: the descriptor is open for the call and `lock` outlives it.
    let status = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut lock) };
    status == 0 && i64::from(lock.l_type) != i64::from(libc::F_UNLCK)
}

#[cfg(not(unix))]
fn locked(_: &Path) -> bool {
    false
}

struct Process {
    pid: u32,
    parent: u32,
    elapsed: Duration,
    started: String,
    command: String,
}

struct PiProcess {
    cwd: PathBuf,
    started: SystemTime,
}

#[derive(Default)]
pub struct Processes {
    table: Option<Vec<Process>>,
    pis: Option<Vec<PiProcess>>,
}

impl Processes {
    fn table(&mut self) -> &[Process] {
        self.table.get_or_insert_with(read_processes)
    }

    fn alive(&mut self, pid: u32, started: Option<&str>) -> bool {
        let started = started.map(|value| value.split_whitespace().collect::<Vec<_>>().join(" "));
        self.table().iter().any(|process| {
            process.pid == pid
                && started
                    .as_ref()
                    .is_none_or(|value| *value == process.started)
        })
    }

    fn pi(&mut self) -> &[PiProcess] {
        if self.pis.is_none() {
            let own = std::process::id();
            let now = SystemTime::now();
            let found: Vec<(u32, SystemTime)> = self
                .table()
                .iter()
                .filter(|process| process.parent != own && is_pi(&process.command))
                .map(|process| (process.pid, now - process.elapsed))
                .collect();
            let cwds = working_directories(found.iter().map(|(pid, _)| *pid));
            self.pis = Some(
                found
                    .into_iter()
                    .filter_map(|(pid, started)| {
                        Some(PiProcess {
                            cwd: cwds.get(&pid)?.clone(),
                            started,
                        })
                    })
                    .collect(),
            );
        }
        self.pis.as_deref().expect("read")
    }
}

fn is_pi(command: &str) -> bool {
    matches!(command.split_whitespace().next(), Some("pi" | "pi-rpc"))
        || command
            .split_whitespace()
            .any(|argument| argument.contains("/pi-coding-agent/"))
}

fn read_processes() -> Vec<Process> {
    let Ok(output) = velune_process::command("ps")
        .args(["axww", "-o", "pid=,ppid=,etime=,lstart=,command="])
        .env("TZ", "UTC")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let parent = fields.next()?.parse().ok()?;
            let elapsed = elapsed(fields.next()?)?;
            let started: Vec<&str> = fields.by_ref().take(5).collect();
            (started.len() == 5).then_some(())?;
            Some(Process {
                pid,
                parent,
                elapsed,
                started: started.join(" "),
                command: fields.collect::<Vec<_>>().join(" "),
            })
        })
        .collect()
}

fn elapsed(value: &str) -> Option<Duration> {
    let (days, clock) = match value.split_once('-') {
        Some((days, clock)) => (days.parse::<u64>().ok()?, clock),
        None => (0, value),
    };
    let mut seconds = 0;
    for part in clock.split(':') {
        seconds = seconds * 60 + part.parse::<u64>().ok()?;
    }
    Some(Duration::from_secs(days * 86_400 + seconds))
}

fn working_directories(pids: impl Iterator<Item = u32>) -> HashMap<u32, PathBuf> {
    let pids: Vec<String> = pids.map(|pid| pid.to_string()).collect();
    if pids.is_empty() {
        return HashMap::new();
    }
    let Ok(output) = velune_process::command("lsof")
        .args(["-a", "-d", "cwd", "-Fn", "-p", &pids.join(",")])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return HashMap::new();
    };
    let mut found = HashMap::new();
    let mut pid = None;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(value) = line.strip_prefix('p') {
            pid = value.parse().ok();
        } else if let (Some(value), Some(pid)) = (line.strip_prefix('n'), pid) {
            found.insert(pid, PathBuf::from(value));
        }
    }
    found
}

#[cfg(test)]
mod pi_fork_discovery_tests;

#[cfg(test)]
mod claude_children_tests;

#[cfg(test)]
mod event_identity_tests;
