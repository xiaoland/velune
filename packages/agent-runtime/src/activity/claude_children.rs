//! Which Claude sub-agents are still running.
//!
//! Claude launches sub-agents asynchronously: the tool result returns at
//! launch, the parent can be idle while they work, and a finished agent can be
//! resumed with SendMessage. The tool result is therefore not evidence of
//! completion. Readers (this module for a local config directory, the Cage
//! guest probe for a guest) only report raw facts as `SessionFacts`;
//! `claude_running_ids` is the single place that turns them into a state.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::UNIX_EPOCH,
};

/// A write to the agent's transcript this much after its end evidence means it
/// was resumed rather than still flushing its final record.
const RESUME_SLACK_MS: u64 = 2_000;
/// How much of the parent transcript tail is searched for notifications.
const NOTICE_TAIL_BYTES: u64 = 16 * 1024 * 1024;
/// How much of an agent transcript tail is searched for its last message.
const INTERRUPTION_TAIL_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFacts {
    pub session: String,
    /// The process reports `busy` or `waiting`.
    pub busy: bool,
    #[serde(default)]
    pub children: Vec<ChildFacts>,
    #[serde(default)]
    pub notices: Vec<Notice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildFacts {
    pub agent: String,
    /// `agent-<id>.meta.json` carries `"finished": true`.
    pub finished: bool,
    /// The transcript ends in an interruption. A stopped agent (TaskStop) gets
    /// neither a finished meta nor a notification; resuming it appends records.
    #[serde(default)]
    pub interrupted: bool,
    pub meta_ms: Option<u64>,
    pub transcript_ms: Option<u64>,
}

/// The newest `<task-notification>` for an agent in the parent transcript
/// (only its `task-id`, `status` and record time are read).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub agent: String,
    pub status: String,
    pub at_ms: u64,
}

/// Ids of the running turns of live processes: `<session>` when busy and
/// `<session>/agent-<id>` for each sub-agent that has not ended. An agent has
/// ended at the latest of its meta `finished` write and a terminal
/// notification (completed, failed, killed, including API-error aborts), and
/// is running again when its transcript was written after that (SendMessage).
/// A transcript that ends in an interruption is a stopped agent.
pub fn claude_running_ids(facts: &[SessionFacts]) -> Vec<String> {
    let mut running = Vec::new();
    for session in facts {
        if session.busy {
            running.push(session.session.clone());
        }
        for child in session.children.iter().filter(|child| !child.interrupted) {
            let notice = session
                .notices
                .iter()
                .filter(|notice| notice.agent == child.agent && notice.status != "running")
                .map(|notice| notice.at_ms)
                .max();
            let finished = child.finished.then_some(child.meta_ms.unwrap_or(0));
            let ended = notice.into_iter().chain(finished).max();
            let resumed = |ended: u64| {
                child
                    .transcript_ms
                    .is_some_and(|written| written > ended + RESUME_SLACK_MS)
            };
            if ended.is_none_or(resumed) {
                running.push(format!("{}/agent-{}", session.session, child.agent));
            }
        }
    }
    running.sort();
    running
}

fn modified_ms(path: &Path) -> Option<u64> {
    let age = fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH);
    u64::try_from(age.ok()?.as_millis()).ok()
}

/// Facts for one live process whose parent transcript is `transcript`.
pub(super) fn read_session_facts(session: &str, transcript: &Path, busy: bool) -> SessionFacts {
    let children = transcript
        .parent()
        .map(|dir| read_children(&dir.join(session).join("subagents")))
        .unwrap_or_default();
    // Notifications only matter to an agent whose meta is not finished yet.
    let notices = if children.iter().any(|child| !child.finished) {
        read_notices(transcript)
    } else {
        Vec::new()
    };
    SessionFacts {
        session: session.to_owned(),
        busy,
        children,
        notices,
    }
}

fn read_children(directory: &Path) -> Vec<ChildFacts> {
    let linked = |path: &Path| path.is_symlink();
    if linked(directory) || directory.parent().is_some_and(linked) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut found: Vec<ChildFacts> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let agent = name
                .to_str()?
                .strip_prefix("agent-")?
                .strip_suffix(".meta.json")?
                .to_owned();
            let transcript = directory.join(format!("agent-{agent}.jsonl"));
            (!entry.path().is_symlink() && transcript.is_file()).then_some(())?;
            let meta: Value =
                serde_json::from_reader(File::open(entry.path()).ok()?.take(64 * 1024)).ok()?;
            let finished = meta["finished"] == true;
            Some(ChildFacts {
                agent,
                finished,
                interrupted: !finished && ends_interrupted(&transcript),
                meta_ms: modified_ms(&entry.path()),
                transcript_ms: modified_ms(&transcript),
            })
        })
        .collect();
    found.sort_by(|a, b| a.agent.cmp(&b.agent));
    found
}

/// The last `limit` bytes of a transcript, without a record cut by the start.
fn read_tail(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(limit);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    if start > 0 {
        let cut = tail.iter().position(|byte| *byte == b'\n')?;
        tail.drain(..=cut);
    }
    Some(tail)
}

/// Whether the last message in the transcript is Claude's interruption marker.
fn ends_interrupted(transcript: &Path) -> bool {
    let tail = read_tail(transcript, INTERRUPTION_TAIL_BYTES).unwrap_or_default();
    let last = tail
        .rsplit(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find(|record| record["type"] == "user" || record["type"] == "assistant");
    last.is_some_and(|record| {
        let content = &record["message"]["content"];
        record["type"] == "user"
            && content
                .as_str()
                .or_else(|| content[0]["text"].as_str())
                .is_some_and(|text| text.starts_with("[Request interrupted by user"))
    })
}

fn read_notices(transcript: &Path) -> Vec<Notice> {
    let tail = read_tail(transcript, NOTICE_TAIL_BYTES).unwrap_or_default();
    let mut newest: Vec<Notice> = Vec::new();
    for line in tail.split(|byte| *byte == b'\n') {
        if !line
            .windows(17)
            .any(|window| window == b"task-notification")
        {
            continue;
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        if record["type"] != "user" || record["origin"]["kind"] != "task-notification" {
            continue;
        }
        let text = record["message"]["content"].as_str().unwrap_or_default();
        let (Some(agent), Some(status), Some(at_ms)) = (
            tag(text, "task-id"),
            tag(text, "status"),
            record["timestamp"].as_str().and_then(timestamp_ms),
        ) else {
            continue;
        };
        newest.retain(|notice| notice.agent != agent);
        newest.push(Notice {
            agent: agent.to_owned(),
            status: status.to_owned(),
            at_ms,
        });
    }
    newest
}

fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let rest = &text[text.find(&format!("<{name}>"))? + name.len() + 2..];
    Some(rest[..rest.find(&format!("</{name}>"))?].trim()).filter(|value| !value.is_empty())
}

fn timestamp_ms(text: &str) -> Option<u64> {
    let time =
        time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc3339).ok()?;
    u64::try_from(time.unix_timestamp_nanos() / 1_000_000).ok()
}
