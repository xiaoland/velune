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
        let at = snapshot.messages[index]
            .branch_point
            .clone()
            .ok_or_else(|| Error::new("Claude Code 不能替换会话的第一条消息"))?;
        if snapshot.messages[index + 1..]
            .iter()
            .flat_map(|message| &message.blocks)
            .any(|block| matches!(block, MessageBlock::ContextCompaction { .. }))
        {
            return Err(Error::with_code(
                "所选消息之后有 Claude 上下文压缩，需要从原始历史重建",
                "claude_replay_boundary_unavailable",
            ));
        }
        self.claude_require_replay_boundary(from, &at, None)?;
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
        self.claude_require_replay_boundary(&from, &at, Some(selected))?;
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
