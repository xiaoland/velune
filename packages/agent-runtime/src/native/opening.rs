use super::*;

impl NativeSession {
    pub fn create(
        &mut self,
        cwd: Option<&Path>,
        runtime_id: &str,
    ) -> Result<Retained<ConversationSnapshot>> {
        self.create_with_project(cwd, runtime_id, None)
    }
    pub fn create_in_project(
        &mut self,
        cwd: Option<&Path>,
        runtime_id: &str,
        project: &Retained<codex_projects::NativeProject>,
    ) -> Result<Retained<ConversationSnapshot>> {
        if self.config.kind != NativeKind::Codex166 {
            return Err(Error::new("此运行时不支持选择整个 Codex 项目"));
        }
        self.create_with_project(cwd, runtime_id, Some(project))
    }
    fn create_with_project(
        &mut self,
        cwd: Option<&Path>,
        runtime_id: &str,
        project: Option<&Retained<codex_projects::NativeProject>>,
    ) -> Result<Retained<ConversationSnapshot>> {
        self.ensure_idle()?;
        self.validate_creation_cwd(cwd)?;
        let project_retention = project
            .map(|project| {
                project
                    .try_clone()
                    .map(|copy| copy.into_parts().1)
                    .map_err(retention_error)
            })
            .transpose()?;
        let gateway = if self.gateway_turn {
            None
        } else {
            self.config.gateway.take()
        };
        let outcome: Result<()> = (|| {
            match self.config.kind {
                NativeKind::Codex166 => {
                    self.codex_create(cwd, runtime_id, project.map(Retained::as_ref))?
                }
                NativeKind::DeepSeek => self.dsh_create(cwd, runtime_id)?,
                NativeKind::ClaudeCode => self.claude_create(cwd, runtime_id)?,
            };
            Ok(())
        })();
        if let Some(gateway) = gateway {
            self.config.gateway = Some(gateway);
        }
        if let Some(retention) = project_retention {
            self.data.merge_owner(DataOwner::Metadata, retention);
        }
        outcome?;
        self.restart_required = false;
        self.retained_snapshot()?
            .ok_or_else(|| Error::new("运行时未创建会话"))
    }
    pub fn create_side_context(
        &mut self,
        cwd: Option<&Path>,
        runtime_id: &str,
        context: &str,
    ) -> Result<Retained<ConversationSnapshot>> {
        if self.config.kind == NativeKind::ClaudeCode {
            self.ensure_idle()?;
        }
        use crate::version::SideChatStrategy;
        let strategy = crate::version::variant(self.config.kind.runtime_kind()).side_chat;
        match strategy {
            SideChatStrategy::CodexEphemeralThread => {
                self.side = true;
                self.codex.side_context = Some(context.into());
                self.create(cwd, runtime_id)?;
            }
            SideChatStrategy::ClaudeSideQuestion => {
                self.side = true;
                self.create(cwd, runtime_id)?;
                let directory = self.config.execution.join_path(
                    &self.config.projection_directory,
                    Path::new(&format!("side-context-{}", self.epoch)),
                );
                self.config.execution.create_dir_all(&directory)?;
                let path = self
                    .config
                    .execution
                    .join_path(&directory, Path::new("context.txt"));
                self.config
                    .execution
                    .write_file_atomic(&path, context.as_bytes())?;
                self.claude.start = claude::ClaudeStart::SideContext { path };
            }
            SideChatStrategy::Unsupported | SideChatStrategy::PiInMemory => {
                return Err(Error::new("此运行时不提供原生侧聊上下文"));
            }
        }
        self.retained_snapshot()?
            .ok_or_else(|| Error::new("侧聊上下文不可用"))
    }
    pub fn reference_context(&mut self, context: String) -> Result<()> {
        if !matches!(self.config.kind, NativeKind::Codex166) || self.native_id.is_some() {
            return Err(Error::new("此运行时不支持新会话引用上下文"));
        }
        self.codex.side_context = Some(context);
        Ok(())
    }
    pub fn open(
        &mut self,
        native_id: &str,
        cwd: Option<&Path>,
        runtime_id: &str,
        continuity: NativeResumeContext,
    ) -> Result<()> {
        self.ensure_idle()?;
        self.validate_cwd_path(cwd)?;
        if native_id.is_empty() {
            return Err(Error::new("会话身份为空"));
        }
        if self.config.kind == NativeKind::Codex166 {
            self.codex_resume_thread(native_id, cwd)?;
            let path = self.codex.rollout_path.take();
            self.replace_snapshot(native_id, cwd, runtime_id, Vec::new());
            self.codex.rollout_path = path;
            self.codex_start_terminal_list();
        } else {
            let gateway = if self.gateway_turn {
                None
            } else {
                self.config.gateway.take()
            };
            let outcome = match self.config.kind {
                NativeKind::DeepSeek => self.dsh_open(native_id, cwd, runtime_id),
                NativeKind::ClaudeCode => {
                    self.claude_open(native_id, cwd, runtime_id, continuity.empty_import)
                }
                NativeKind::Codex166 => unreachable!("Codex resumed above"),
            };
            if let Some(gateway) = gateway {
                self.config.gateway = Some(gateway);
            }
            outcome?;
        }
        let snapshot = self.snapshot.as_mut().expect("native resume projection");
        if let Some(conversation) = continuity.conversation {
            snapshot.conversation = conversation;
        }
        snapshot.follow_up.can_resume = continuity.can_resume;
        snapshot.pending_interactions = continuity.pending_interactions;
        self.resumed_execution_members = continuity
            .previous_execution
            .as_ref()
            .map(|record| record.message_ids.clone())
            .unwrap_or_default();
        snapshot
            .executions
            .records
            .extend(continuity.previous_execution);
        snapshot.sub_agents = continuity.sub_agents;
        self.resumed_user = continuity.previous_user;
        self.sub_agents.extend(continuity.linked_children);
        self.restart_required = false;
        Ok(())
    }

    pub fn fork_codex_from(
        &mut self,
        source_id: &str,
        cwd: Option<&Path>,
        runtime_id: &str,
        through_turn: &str,
    ) -> Result<Retained<ConversationSnapshot>> {
        self.ensure_idle()?;
        self.validate_cwd_path(cwd)?;
        if self.config.kind != NativeKind::Codex166 {
            return Err(Error::new("此分叉入口仅用于 Codex"));
        }
        self.codex_capture_provider(cwd)?;
        self.codex_copy(source_id, through_turn, cwd, runtime_id)?;
        self.retained_snapshot()?
            .ok_or_else(|| Error::with_code("Codex 分叉已创建但未返回快照", "fork_created"))
    }

    pub fn open_side(
        &mut self,
        parent_id: &str,
        cwd: Option<&Path>,
        runtime_id: &str,
    ) -> Result<Retained<ConversationSnapshot>> {
        use crate::version::SideChatStrategy;
        let strategy = crate::version::variant(self.config.kind.runtime_kind()).side_chat;
        if !strategy.is_supported() {
            return Err(Error::new("此运行时不提供侧聊"));
        }
        self.ensure_idle()?;
        self.validate_cwd_path(cwd)?;
        if parent_id.is_empty() {
            return Err(Error::new("会话身份为空"));
        }
        let gateway = if self.gateway_turn {
            None
        } else {
            self.config.gateway.take()
        };
        let outcome = match strategy {
            SideChatStrategy::CodexEphemeralThread => {
                self.codex_open_side(parent_id, cwd, runtime_id)
            }
            SideChatStrategy::ClaudeSideQuestion => {
                self.claude_open_side(parent_id, cwd, runtime_id)
            }
            SideChatStrategy::Unsupported | SideChatStrategy::PiInMemory => {
                Err(Error::new("侧聊策略不属于原生会话适配器"))
            }
        };
        if let Some(gateway) = gateway {
            self.config.gateway = Some(gateway);
        }
        outcome?;
        self.side = true;
        self.restart_required = false;
        self.retained_snapshot()?
            .ok_or_else(|| Error::new("运行时未打开侧聊"))
    }
}
