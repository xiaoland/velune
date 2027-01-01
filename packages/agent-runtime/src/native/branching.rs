use super::*;

impl NativeSession {
    pub fn install_mutation_history(
        &mut self,
        source: Retained<ConversationSnapshot>,
    ) -> Result<()> {
        self.ensure_idle()?;
        let snapshot = self
            .snapshot
            .as_mut()
            .ok_or_else(|| Error::new("没有活动会话"))?;
        if snapshot.conversation.id != source.conversation.id {
            return Err(Error::new("原生编辑来源已改变"));
        }
        let (source, credit) = source.into_parts();
        snapshot.messages = source.messages;
        snapshot.executions = source.executions;
        snapshot.work_notification_ids = source.work_notification_ids;
        snapshot.retained_reply_ids = source.retained_reply_ids;
        self.resumed_execution_members.clear();
        self.install_history_data(credit);
        Ok(())
    }

    pub fn branch(&mut self, message_id: &str, placement: EditPlacement) -> Result<()> {
        self.ensure_idle()?;
        if self.side {
            return Err(Error::new("侧聊不提供消息编辑"));
        }
        let snapshot = self
            .snapshot
            .as_ref()
            .ok_or_else(|| Error::new("没有活动会话"))?;
        let index = snapshot
            .messages
            .iter()
            .position(|message| message.id == message_id && message.role == MessageRole::User)
            .ok_or_else(|| Error::new("会话中没有这条用户消息"))?;
        match self.config.kind {
            NativeKind::Codex166 => self.codex_branch(index, placement),
            NativeKind::ClaudeCode => self.claude_branch(index, placement),
            NativeKind::DeepSeek => Err(Error::new("DeepSeek 运行时不提供消息编辑")),
        }
    }
    pub fn fork_through(&mut self, message_id: &str) -> Result<()> {
        self.ensure_idle()?;
        if self.side {
            return Err(Error::new("侧聊不提供会话分叉"));
        }
        let snapshot = self
            .snapshot
            .as_ref()
            .ok_or_else(|| Error::new("没有活动会话"))?;
        let index = snapshot
            .messages
            .iter()
            .position(|message| message.id == message_id && message.role == MessageRole::User)
            .ok_or_else(|| Error::new("会话中没有这条用户消息"))?;
        match self.config.kind {
            NativeKind::Codex166 => self.codex_fork(index),
            NativeKind::ClaudeCode => self.claude_fork(index),
            NativeKind::DeepSeek => Err(Error::new("DeepSeek 运行时不提供会话分叉")),
        }
    }

    pub fn pending_fork(&self) -> Result<Option<Retained<PendingFork>>> {
        let retention = self
            .data
            .try_clone(|owner| matches!(owner, DataOwner::Metadata | DataOwner::Identity))?;
        Ok(self
            .pending_fork_value()
            .map(|value| Retained::from_parts(value, retention)))
    }
    fn pending_fork_value(&self) -> Option<PendingFork> {
        let claude::ClaudeStart::Fork { from, at, name } = &self.claude.start else {
            return None;
        };
        Some(PendingFork {
            conversation_id: self.snapshot.as_ref()?.conversation.id.clone(),
            from: from.clone(),
            at: at.clone(),
            name: name.clone(),
        })
    }

    pub fn restore_pending_fork(&mut self, pending: &Retained<PendingFork>) -> Result<()> {
        let (pending, retention) = pending.try_clone().map_err(retention_error)?.into_parts();
        self.data.merge_owner(DataOwner::Metadata, retention);
        self.ensure_idle()?;
        if self.config.kind != NativeKind::ClaudeCode
            || self
                .snapshot
                .as_ref()
                .map(|snapshot| snapshot.conversation.id.as_str())
                != Some(pending.conversation_id())
        {
            return Err(Error::new("待创建的分支与当前原生会话不匹配"));
        }
        self.claude.start = claude::ClaudeStart::Fork {
            from: pending.from.clone(),
            at: pending.at.clone(),
            name: pending.name.clone(),
        };
        Ok(())
    }
    pub(super) fn truncate_snapshot(&mut self, index: usize) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.messages.truncate(index);
            let kept: std::collections::BTreeSet<_> = snapshot
                .messages
                .iter()
                .map(|message| message.id.as_str())
                .collect();
            for record in &mut snapshot.executions.records {
                if record
                    .message_ids
                    .iter()
                    .any(|id| !kept.contains(id.as_str()))
                {
                    record.outcome = None;
                }
            }
            snapshot.executions.retain(&snapshot.messages);
            snapshot.revision += 1;
        }
        self.prune_native_data();
    }
}
