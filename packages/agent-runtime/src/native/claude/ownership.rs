use super::*;
use std::time::{Duration, Instant};

const CHECK_INTERVAL: Duration = Duration::from_secs(5);
const TAIL_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Default)]
pub(in crate::native) struct Ownership {
    pid: Option<u32>,
    anchor: Option<String>,
    suspect: Option<String>,
    next_check: Option<Instant>,
    yielded: bool,
}

impl NativeSession {
    pub(in crate::native) fn claude_observe_owner(&mut self, response: &Value) {
        if let Some(pid) = response["pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
        {
            self.claude.ownership.pid = Some(pid);
        }
    }

    pub(in crate::native) fn claude_observe_transcript(&mut self, record: &Value) {
        if matches!(record["type"].as_str(), Some("assistant" | "user"))
            && record["parent_tool_use_id"].is_null()
            && let Some(id) = record["uuid"].as_str()
        {
            self.claude.ownership.anchor = Some(id.into());
            self.claude.ownership.suspect = None;
        }
    }

    pub(in crate::native) fn claude_owner_deadline(&self) -> Option<Instant> {
        (self.config.kind == NativeKind::ClaudeCode
            && self.claude.idle_since.is_some()
            && !self.turn_running()
            && !self.claude.ownership.yielded
            && !self.side
            && self.claude.ownership.pid.is_some())
        .then(|| {
            self.claude
                .ownership
                .next_check
                .unwrap_or_else(Instant::now)
        })
    }

    pub(in crate::native) fn claude_check_owner(&mut self, before_send: bool) -> Result<()> {
        if self.claude.ownership.yielded && before_send {
            return Err(external_owner_error());
        }
        if self.config.kind != NativeKind::ClaudeCode
            || self.side
            || self.detached.replaying
            || self.claude.ownership.yielded
            || self.claude.idle_since.is_none()
            || self.turn_running()
        {
            return Ok(());
        }
        let Some(pid) = self.claude.ownership.pid else {
            return Ok(());
        };
        let now = Instant::now();
        if !before_send && self.claude.ownership.next_check.is_some_and(|at| at > now) {
            return Ok(());
        }
        self.claude.ownership.next_check = Some(now + CHECK_INTERVAL);
        let Some(id) = self.native_id.as_deref() else {
            return Ok(());
        };
        let external =
            match self
                .config
                .execution
                .claude_other_owner(&self.config.agent_dir, id, pid)
            {
                Ok(external) => external,
                Err(error) if before_send => return Err(error.into()),
                Err(error) => {
                    tracing::warn!(%error, "Claude ownership probe failed");
                    return Ok(());
                }
            };
        let journal_head = self.claude_external_head();
        // Require the same unexpected journal head in two polls. The journal
        // can be flushed just before the native stream delivers its own reply.
        let changed = journal_head.as_ref().is_some_and(|head| {
            before_send || self.claude.ownership.suspect.as_ref() == Some(head)
        });
        self.claude.ownership.suspect = journal_head;
        if !external && !changed {
            return Ok(());
        }
        self.terminate_detached_process()?;
        self.rpc.shutdown();
        self.tunnel = None;
        self.process_ended = true;
        self.claude.ownership.yielded = true;
        self.claude_settle_task_inventory();
        if before_send {
            return Err(external_owner_error());
        }
        Ok(())
    }

    fn claude_external_head(&self) -> Option<String> {
        let anchor = self.claude.ownership.anchor.as_deref()?;
        let cwd = self.snapshot.as_ref()?.conversation.cwd.as_deref()?;
        let directory = crate::import::claude_project_directory(
            &self.config.execution,
            &self.config.agent_dir,
            Path::new(cwd),
        );
        let path = self.config.execution.join_path(
            &directory,
            Path::new(&format!("{}.jsonl", self.native_id.as_deref()?)),
        );
        let tail = self
            .config
            .execution
            .read_jsonl_tail(&path, TAIL_LIMIT)
            .ok()?;
        external_head(&tail, anchor)
    }

    pub fn claude_yielded_to_external(&self) -> bool {
        self.claude.ownership.yielded
    }
}

// Only messages following an observed durable SDK row can establish a change.
// Native wakeup prompts and tool results may be internal to the CLI.
fn external_head(tail: &[u8], anchor: &str) -> Option<String> {
    let mut after_anchor = false;
    let mut changed = None;
    for record in tail
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
    {
        let Some(uuid) = record["uuid"].as_str() else {
            continue;
        };
        if uuid == anchor {
            after_anchor = true;
            changed = None;
            continue;
        }
        if !after_anchor || record["isSidechain"] == true || record["isMeta"] == true {
            continue;
        }
        let external_input = record["type"] == "user"
            && record["origin"].is_null()
            && record["toolUseResult"].is_null()
            && record["sourceToolAssistantUUID"].is_null();
        if record["type"] == "assistant" || external_input {
            changed = Some(uuid.into());
        }
    }
    changed
}

fn external_owner_error() -> Error {
    Error::with_code(
        "Claude Code 会话已由其他进程续写，请刷新后重试。",
        "history_source_changed",
    )
}
