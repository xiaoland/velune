use super::*;
use crate::conversation::{ExecutionKind, Message, MessageRole, TurnOutcome};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
use velune_agent_runtime::execution::ExecutionTarget;

mod shutdown;
mod startup;
pub(super) use shutdown::{Shutdown, candidate};
pub(super) use startup::Recovery;

const FILE: &str = "restart-resume-turns.json";
const SCHEMA: u32 = 2;
const TTL_MS: i64 = 900_000;
const POLL_INTERVAL: Duration = Duration::from_millis(10);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ledger {
    schema_version: u32,
    created_at_unix_ms: i64,
    turns: Vec<RestartResumeTurn>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RestartResumeTurn {
    runtime_id: String,
    kind: RuntimeKind,
    native_conversation_id: String,
    public_id: String,
    origin_runtime_id: String,
    link_digest: Option<String>,
    source: PhysicalSource,
    selection: Option<crate::ModelSelection>,
    effort: Option<String>,
    permission_mode: Option<String>,
    history_digest: String,
    #[serde(default = "resume_pending")]
    resume_pending: bool,
    queue: VecDeque<follow_up::QueuedTurn>,
}

fn resume_pending() -> bool {
    true
}

impl RestartResumeTurn {
    fn ids(&self) -> [&str; 2] {
        [&self.public_id, &self.native_conversation_id]
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PhysicalSource {
    target: ExecutionTarget,
    agent_dir: PathBuf,
    os_home: Option<PathBuf>,
    resources: PathBuf,
}

impl PhysicalSource {
    fn matches(&self, other: &Self) -> bool {
        self.target.target_identity_key() == other.target.target_identity_key()
            && self.agent_dir == other.agent_dir
            && self.os_home == other.os_home
            && self.resources == other.resources
    }
}

impl From<runtime_execution::ExecutionContext> for PhysicalSource {
    fn from(context: runtime_execution::ExecutionContext) -> Self {
        Self {
            target: context.target,
            agent_dir: context.agent_dir,
            os_home: context.os_home,
            resources: context.resources,
        }
    }
}

enum LedgerFile {
    Missing,
    Known(Ledger),
    Preserved,
}

fn read_ledger(path: &Path) -> LedgerFile {
    note_ledger_read(path.parent().unwrap_or(path));
    let result = (|| -> Result<LedgerFile, RuntimeError> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(LedgerFile::Missing);
            }
            Err(error) => return Err(error.into()),
        };
        if !metadata.is_file() {
            return Err(RuntimeError::invalid("重启续跑账本不是普通文件"));
        }
        let header: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
        let version = header["schemaVersion"].as_u64();
        if version != Some(1) && version != Some(u64::from(SCHEMA)) {
            return Err(RuntimeError::invalid("重启续跑账本版本未知"));
        }
        let mut ledger: Ledger = serde_json::from_value(header)?;
        if version == Some(1) {
            for turn in &mut ledger.turns {
                turn.resume_pending = true;
                for item in &mut turn.queue {
                    item.delivery = follow_up::QueueDelivery::Ready;
                }
            }
        }
        Ok(LedgerFile::Known(ledger))
    })();
    match result {
        Ok(ledger) => ledger,
        Err(error) => {
            tracing::warn!(target: "velune_application", event = "restart_resume_ledger_preserved", detail = %error);
            LedgerFile::Preserved
        }
    }
}

#[cfg(test)]
static LEDGER_READS: std::sync::Mutex<std::collections::BTreeMap<PathBuf, usize>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(test)]
pub(crate) fn ledger_read_count(home: &Path) -> usize {
    LEDGER_READS
        .lock()
        .unwrap()
        .get(home)
        .copied()
        .unwrap_or_default()
}

#[cfg(test)]
fn note_ledger_read(home: &Path) {
    *LEDGER_READS
        .lock()
        .unwrap()
        .entry(home.to_owned())
        .or_default() += 1;
}

#[cfg(not(test))]
fn note_ledger_read(_home: &Path) {}

fn remove_ledger(path: &Path) -> Result<(), RuntimeError> {
    fs::remove_file(path).map_err(|error| RuntimeError::context("清除重启续跑账本", error))?;
    sync_ledger_directory(path.parent().expect("ledger directory"))
        .map_err(|error| RuntimeError::context("持久化重启续跑账本删除", error))
}

fn sync_ledger_directory(_home: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    fs::File::open(_home)?.sync_all()?;
    Ok(())
}

pub(super) fn clear_ledger(home: &Path) -> Result<(), RuntimeError> {
    let path = home.join(FILE);
    if let LedgerFile::Known(mut ledger) = read_ledger(&path)
        && (ledger.turns.is_empty() || ledger.turns.iter().any(|turn| turn.resume_pending))
    {
        ledger.turns.retain(|turn| !turn.queue.is_empty());
        for turn in &mut ledger.turns {
            turn.resume_pending = false;
        }
        write_ledger(&path, ledger)?;
    }
    Ok(())
}

fn store_ledger(home: &Path, mut turns: Vec<RestartResumeTurn>) -> Result<(), RuntimeError> {
    let path = home.join(FILE);
    match read_ledger(&path) {
        LedgerFile::Known(mut previous) => {
            previous.turns.retain(|turn| !turn.queue.is_empty());
            for mut saved in previous.turns {
                if let Some(new) = turns.iter_mut().find(|turn| turn.same_session(&saved)) {
                    saved
                        .queue
                        .retain(|item| !new.queue.iter().any(|queued| queued.id == item.id));
                    saved.queue.append(&mut new.queue);
                    new.queue = saved.queue;
                } else {
                    saved.resume_pending = false;
                    turns.push(saved);
                }
            }
        }
        LedgerFile::Preserved if !turns.is_empty() => return Err(unknown_ledger()),
        _ if turns.is_empty() => return Ok(()),
        _ => {}
    }
    write_ledger(
        &path,
        Ledger {
            schema_version: SCHEMA,
            created_at_unix_ms: organization::unix_ms_now(),
            turns,
        },
    )
}

impl RestartResumeTurn {
    fn same_session(&self, other: &Self) -> bool {
        self.public_id == other.public_id
            && self.native_conversation_id == other.native_conversation_id
            && self.runtime_id == other.runtime_id
            && self.source.matches(&other.source)
    }
}

fn unknown_ledger() -> RuntimeError {
    RuntimeError::invalid("原重启续跑账本无法识别，已保留原件")
}

fn write_ledger(path: &Path, mut ledger: Ledger) -> Result<(), RuntimeError> {
    if ledger.turns.is_empty() {
        return remove_ledger(path);
    }
    ledger.schema_version = SCHEMA;
    crate::repository::commit(path, &serde_json::to_vec(&ledger)?)
        .map_err(|error| RuntimeError::context("写入重启续跑账本", error))?;
    sync_ledger_directory(path.parent().expect("ledger directory"))
        .map_err(|error| RuntimeError::context("持久化重启续跑账本", error))
}

pub(super) fn edit_saved_queue(
    home: &Path,
    id: &str,
    edit: impl FnOnce(&mut VecDeque<follow_up::QueuedTurn>, usize) -> Result<(), RuntimeError>,
) -> Result<(), RuntimeError> {
    let path = home.join(FILE);
    let LedgerFile::Known(mut ledger) = read_ledger(&path) else {
        return Err(unknown_ledger());
    };
    let (turn, index) = ledger
        .turns
        .iter_mut()
        .find_map(|turn| {
            let index = turn.queue.iter().position(|item| item.id == id)?;
            Some((turn, index))
        })
        .ok_or_else(|| RuntimeError::invalid("已恢复的排队项不在账本中"))?;
    edit(&mut turn.queue, index)?;
    ledger
        .turns
        .retain(|turn| turn.resume_pending || !turn.queue.is_empty());
    write_ledger(&path, ledger)
}

fn within_ttl(created_at: i64, now: i64) -> bool {
    now.checked_sub(created_at)
        .is_some_and(|elapsed| (0..TTL_MS).contains(&elapsed))
}

pub(super) struct Admission {
    created_at: i64,
    pub(super) history_digest: String,
}

impl Admission {
    pub(super) fn deadline(&self) -> Result<Instant, RuntimeError> {
        let now = organization::unix_ms_now();
        if !within_ttl(self.created_at, now) {
            return Err(RuntimeError::invalid("重启续跑已过有效期"));
        }
        Ok(Instant::now() + Duration::from_millis((TTL_MS - (now - self.created_at)) as u64))
    }
}

fn latest_user(snapshot: &crate::conversation::ConversationSnapshot) -> Option<&Message> {
    snapshot
        .messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::User)
}

fn interrupted(outcome: Option<TurnOutcome>) -> bool {
    matches!(outcome, Some(TurnOutcome::Cancelled | TurnOutcome::Failed))
}

fn history_digest(loaded: &browsing::LoadedHistory) -> Result<String, RuntimeError> {
    let snapshot = &loaded.snapshot;
    if !snapshot.follow_up.can_resume
        || snapshot.conversation.parent_conversation_id.is_some()
        || snapshot
            .pending_interactions
            .iter()
            .any(crate::conversation::RuntimeInteraction::requires_live_reply)
    {
        return Err(RuntimeError::invalid("原生历史未确认可续跑的中断终态"));
    }
    Ok(history::restart_resume_digest(
        snapshot.conversation.cwd.as_deref(),
        &snapshot.messages,
        &snapshot.executions,
        &loaded.native_turns,
    )?)
}

fn link_digest(link: &crate::config::ConversationLink) -> Result<String, RuntimeError> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(link)?)))
}

fn warn(turn: &RestartResumeTurn, error: impl std::fmt::Display) {
    tracing::warn!(target: "velune_application", event = "restart_resume_turn_skipped",
        runtime_id = %turn.runtime_id, detail = %error);
}

#[cfg(all(test, unix))]
mod tests;
