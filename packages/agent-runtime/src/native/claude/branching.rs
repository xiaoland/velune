use super::*;

impl NativeSession {
    pub(in crate::native) fn claude_branch(
        &mut self,
        index: usize,
        placement: EditPlacement,
    ) -> Result<()> {
        let from = self
            .native_id
            .as_deref()
            .ok_or_else(|| Error::new("没有原生会话身份"))?;
        let snapshot = self.snapshot.as_ref().expect("branched snapshot");
        let at = ClaudeEditPoints::new(snapshot)
            .before(index)
            .ok_or_else(|| {
                Error::with_code(
                    "所选位置已移出 Claude 当前原生上下文，需要从历史重建",
                    "claude_replay_boundary_unavailable",
                )
            })?
            .to_owned();
        // 这里只准备下一次启动参数，尚未写入原会话，读不到截点时可以从历史重建。
        self.claude_require_replay_boundary(from, &at, None)
            .map_err(|error| {
                Error::with_code(error.detail(), "claude_replay_boundary_unavailable")
            })?;
        match placement {
            EditPlacement::InPlace => {
                self.claude.start = ClaudeStart::ResumeAt { at };
                self.truncate_snapshot(index);
            }
            EditPlacement::Fork => {
                let from = from.to_owned();
                let id = claude_uuid()?;
                let cwd = snapshot.conversation.cwd.as_deref().map(PathBuf::from);
                let runtime_id = snapshot.conversation.runtime_id.clone();
                let history = snapshot.messages[..index].to_vec();
                self.replace_snapshot(&id, cwd.as_deref(), &runtime_id, history);
                self.claude.start = ClaudeStart::Fork {
                    from,
                    at: Some(at),
                    name: None,
                };
            }
        }
        Ok(())
    }
    pub(in crate::native) fn claude_fork(&mut self, index: usize) -> Result<()> {
        let snapshot = self.snapshot.as_ref().expect("forked snapshot");
        let from = self
            .native_id
            .clone()
            .ok_or_else(|| Error::new("没有原生会话身份"))?;
        let selected = snapshot.messages[index].id.as_str();
        let ends = snapshot.execution_ends();
        let end = ends.get(selected).ok_or_else(|| {
            Error::with_code(
                "所选输入没有独立的执行结果，请从同次工作的最后一条输入分叉",
                "claude_replay_boundary_unavailable",
            )
        })?;
        let at = end.record.replay_through.clone().ok_or_else(|| {
            Error::with_code(
                "无法确认 Claude 执行末尾，需要从历史重建",
                "claude_replay_boundary_unavailable",
            )
        })?;
        self.claude_require_replay_boundary(&from, &at, Some(selected))
            .map_err(|error| {
                Error::with_code(error.detail(), "claude_replay_boundary_unavailable")
            })?;
        let id = claude_uuid()?;
        let cwd = snapshot.conversation.cwd.as_deref().map(PathBuf::from);
        let runtime_id = snapshot.conversation.runtime_id.clone();
        let history = snapshot.messages[..=end.last_visible].to_vec();
        let mut executions = snapshot.executions.clone();
        executions.current = None;
        executions.retain(&history);
        self.replace_snapshot(&id, cwd.as_deref(), &runtime_id, history);
        self.snapshot.as_mut().expect("forked snapshot").executions = executions;
        self.claude.start = ClaudeStart::Fork {
            from,
            at: Some(at),
            name: None,
        };
        Ok(())
    }

    fn claude_require_replay_boundary(
        &self,
        from: &str,
        at: &str,
        selected: Option<&str>,
    ) -> Result<()> {
        if !crate::history::claude_replay_contains(
            &self.history_configuration(),
            from,
            at,
            selected,
        )? {
            return Err(Error::with_code(
                "所选位置已移出 Claude 当前原生上下文，需要从历史重建",
                "claude_replay_boundary_unavailable",
            ));
        }
        Ok(())
    }
}

/// The visible history supplies a candidate. The adapter still checks the
/// actual native replay log before writing.
pub struct ClaudeEditPoints<'a> {
    snapshot: &'a ConversationSnapshot,
    last_compaction: Option<usize>,
}

impl<'a> ClaudeEditPoints<'a> {
    pub fn new(snapshot: &'a ConversationSnapshot) -> Self {
        let last_compaction = snapshot.messages.iter().rposition(|message| {
            message
                .blocks
                .iter()
                .any(|block| matches!(block, MessageBlock::ContextCompaction { .. }))
        });
        Self {
            snapshot,
            last_compaction,
        }
    }

    pub fn before(&self, index: usize) -> Option<&'a str> {
        let at = self.snapshot.messages.get(index)?.branch_point.as_deref()?;
        self.last_compaction
            .is_none_or(|last| last <= index)
            .then_some(at)
    }
}
