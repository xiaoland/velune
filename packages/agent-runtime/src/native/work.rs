use super::*;
use crate::work::BackgroundWorkKind;

impl NativeSession {
    pub fn withdraw_unwritten_input(&mut self) {
        Dependencies::abort(self, Error::new("原连接关闭前，输入尚未写出"));
    }

    pub fn has_pending_metadata(&self) -> bool {
        self.codex.title.pending()
            || self.dependencies.is_some()
            || self.rpc.has_pending_writes()
            || self.codex.commands.pending()
            || (!self.failed
                && !self.process_ended
                && (self.claude.task_notifications.pending()
                    || self.claude.work_probe_capable && self.claude.task_refresh.is_some()))
    }

    pub fn work(&self) -> Result<Retained<Vec<BackgroundTask>>> {
        let retention = self.data.try_clone(|owner| {
            matches!(
                owner,
                DataOwner::Thread(_) | DataOwner::Task(_) | DataOwner::Metadata
            )
        })?;
        let work = match self.config.kind {
            NativeKind::Codex166 if self.failed || self.process_ended => Vec::new(),
            NativeKind::Codex166 => {
                let Some(runtime_id) = self
                    .snapshot
                    .as_ref()
                    .map(|snapshot| &snapshot.conversation.runtime_id)
                else {
                    return Ok(Retained::from_parts(Vec::new(), retention));
                };
                self.codex
                    .activity
                    .threads
                    .iter()
                    .map(|(thread, entry)| BackgroundTask {
                        parent_conversation_id: self
                            .codex
                            .activity
                            .parents
                            .get(thread)
                            .map(|id| format!("{runtime_id}:{id}")),
                        conversation_id: Some(format!("{runtime_id}:{thread}")),
                        state: entry.state,
                        kind: BackgroundWorkKind::Subagent,
                    })
                    .chain(self.codex.terminals.active_work())
                    .collect()
            }
            NativeKind::ClaudeCode if self.failed || self.process_ended => Vec::new(),
            NativeKind::ClaudeCode => self
                .claude
                .task_infos
                .values()
                .filter_map(|task| match task.status {
                    BackgroundTaskStatus::Running | BackgroundTaskStatus::Stopping => {
                        Some(BackgroundTask {
                            parent_conversation_id: task
                                .conversation_id
                                .as_deref()
                                .and_then(|id| self.claude_agent_parent(id)),
                            conversation_id: task.conversation_id.clone(),
                            kind: match task.kind.as_str() {
                                "local_agent" => BackgroundWorkKind::Subagent,
                                _ if task.conversation_id.is_some() => BackgroundWorkKind::Subagent,
                                "local_bash" | "local_workflow" => BackgroundWorkKind::Task,
                                _ => BackgroundWorkKind::Unknown,
                            },
                            state: if task.status == BackgroundTaskStatus::Stopping {
                                BackgroundState::Stopping
                            } else {
                                BackgroundState::Running
                            },
                        })
                    }
                    _ => None,
                })
                .collect(),
            NativeKind::DeepSeek => Vec::new(),
        };
        Ok(Retained::from_parts(work, retention))
    }
    pub(crate) fn work_status(&self) -> crate::work::WorkStatus {
        use crate::work::WorkStatus;
        match self.config.kind {
            NativeKind::DeepSeek => WorkStatus::Untracked,
            _ if self.has_background_work() => WorkStatus::Active,
            NativeKind::ClaudeCode
                if !self.failed
                    && !self.process_ended
                    && (self.claude_later_pending()
                        || self.claude.bound_session_id.is_some()
                            && matches!(
                                self.claude.session_state,
                                claude::SessionState::Running
                                    | claude::SessionState::RequiresAction
                            )) =>
            {
                WorkStatus::Settling
            }
            NativeKind::Codex166 if self.codex_background_checking() => WorkStatus::Settling,
            _ => WorkStatus::Settled,
        }
    }

    pub(super) fn has_background_work(&self) -> bool {
        match self.config.kind {
            NativeKind::Codex166 => {
                !self.failed
                    && !self.process_ended
                    && (!self.codex.activity.threads.is_empty()
                        || self.codex.terminals.active_work().next().is_some())
            }
            NativeKind::ClaudeCode => {
                !self.failed
                    && !self.process_ended
                    && (self.claude.scheduled_work
                        || self.claude.unreported_work
                        || self.claude.task_infos.values().any(|task| {
                            matches!(
                                task.status,
                                BackgroundTaskStatus::Running | BackgroundTaskStatus::Stopping
                            )
                        }))
            }
            NativeKind::DeepSeek => false,
        }
    }

    pub fn active_terminal_count(&self) -> usize {
        self.codex.terminals.active_work().count()
    }

    pub fn claude_launched_effort(&self) -> Option<&str> {
        (self.config.kind == NativeKind::ClaudeCode)
            .then_some(self.claude.launched_effort.as_deref())
            .flatten()
    }

    pub fn can_stop_background(&self) -> bool {
        match self.config.kind {
            NativeKind::ClaudeCode => {
                !self.failed
                    && !self.process_ended
                    && self.claude.task_infos.values().any(|task| task.can_stop)
            }
            NativeKind::Codex166 => self.codex_can_stop_background(),
            NativeKind::DeepSeek => false,
        }
    }

    pub fn stop_background(&mut self) -> Result<()> {
        match self.config.kind {
            NativeKind::Codex166 => self.codex_stop_background(),
            NativeKind::ClaudeCode => self.claude_stop_background(),
            NativeKind::DeepSeek => Err(Error::new(crate::live::BACKGROUND_STOP_UNAVAILABLE)),
        }
    }
}
