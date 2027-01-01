use super::*;
use velune_agent_runtime::import::{ImportOwnership, ImportedConversation, OwnedImport};

pub(in crate::local) struct ImportedHistory {
    pub native_id: String,
    pub native_origins: BTreeMap<String, Vec<String>>,
    pub ownership: Option<ImportOwnership>,
}

impl ImportedHistory {
    fn new(
        conversation: ImportedConversation,
        native_origins: BTreeMap<String, Vec<String>>,
        ownership: Option<ImportOwnership>,
    ) -> Self {
        let native_id = match conversation {
            ImportedConversation::ClaudeCode { session_id } => session_id,
            ImportedConversation::Codex { thread_id } => thread_id,
            ImportedConversation::Pi { path } => path.to_string_lossy().into_owned(),
        };
        Self {
            native_id,
            native_origins,
            ownership,
        }
    }
}

impl From<OwnedImport> for ImportedHistory {
    fn from(copy: OwnedImport) -> Self {
        Self::new(copy.conversation, copy.origins, Some(copy.ownership))
    }
}

pub(in crate::local) enum ContextImporter {
    Claude(Box<velune_agent_runtime::native::NativeConfig>),
    Codex(
        Box<velune_agent_runtime::native::NativeConfig>,
        Box<velune_agent_runtime::history::HistoryConfig>,
    ),
    Pi(Box<PiConfig>),
}

impl ContextImporter {
    pub(in crate::local) fn run(
        &self,
        cwd: &Path,
        context: &velune_agent_runtime::import::Context,
        managed: bool,
    ) -> Result<ImportedHistory, RuntimeError> {
        let imported = match self {
            Self::Claude(config) => {
                let version = velune_agent_runtime::version::probe_version_at(
                    "claude-code",
                    &config.binary,
                    config.node_binary.as_deref(),
                    &config.execution,
                    config.os_home.as_deref(),
                    &config.environment_settings,
                )
                .map_err(|error| RuntimeError::context("Claude 版本探测", error))?;
                let physical = match &config.execution {
                    velune_agent_runtime::execution::ExecutionTarget::Local => {
                        std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf())
                    }
                    _ => cwd.to_path_buf(),
                };
                velune_agent_runtime::import::import_claude_conversation_owned(
                    &config.execution,
                    &config.agent_dir,
                    &physical,
                    context,
                    &version,
                )
                .map(ImportedHistory::from)
            }
            Self::Codex(config, history) => {
                let version = velune_agent_runtime::version::probe_version_at(
                    "codex",
                    &config.binary,
                    config.node_binary.as_deref(),
                    &config.execution,
                    config.os_home.as_deref(),
                    &config.environment_settings,
                )
                .map_err(|error| RuntimeError::context("Codex 版本探测", error))?;
                let provider = if managed {
                    "velune".to_owned()
                } else {
                    velune_agent_runtime::native::codex_context_provider(history, cwd)
                        .map_err(|error| RuntimeError::context("Codex 提供商配置", error))?
                };
                let mut imported = velune_agent_runtime::import::import_codex_conversation_owned(
                    &config.execution,
                    &config.agent_dir,
                    cwd,
                    context,
                    &version,
                    &provider,
                )
                .map_err(|error| RuntimeError::context("翻译 Codex 历史", error))?;
                if let velune_agent_runtime::import::ImportedConversation::Codex { thread_id } =
                    &imported.conversation
                    && let Err(error) = velune_agent_runtime::native::materialize_owned_codex_import(
                        history,
                        thread_id,
                        &provider,
                        &mut imported.ownership,
                    )
                {
                    if let Err(cleanup) = velune_agent_runtime::import::cleanup_owned_import(
                        history,
                        &imported.ownership,
                    ) {
                        return Err(RuntimeError::invalid_message(format!(
                            "建立 Codex 历史索引失败：{error}；新副本无法清理：{cleanup}；恢复路径：{}",
                            imported.ownership.source_path().display()
                        )));
                    }
                    return Err(RuntimeError::context("建立 Codex 历史索引", error));
                }
                Ok(ImportedHistory::from(imported))
            }
            Self::Pi(config) => velune_agent_runtime::import::import_pi_conversation(
                &config.execution,
                config
                    .agent_dir
                    .as_deref()
                    .ok_or_else(|| RuntimeError::invalid("Pi 来源目录无效"))?,
                config.session_dir.as_deref(),
                cwd,
                context,
            )
            .map(|conversation| ImportedHistory::new(conversation, BTreeMap::new(), None)),
        };
        imported.map_err(|error| RuntimeError::context("翻译历史", error))
    }
}

impl CoreRuntime {
    pub(in crate::local) fn context_importer(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<ContextImporter, RuntimeError> {
        Ok(match runtime.type_id {
            RuntimeKind::ClaudeCode => {
                ContextImporter::Claude(Box::new(self.native_config(runtime, None)?))
            }
            RuntimeKind::Codex166 => ContextImporter::Codex(
                Box::new(self.native_config(runtime, None)?),
                Box::new(self.history_configuration(runtime)?),
            ),
            RuntimeKind::Pi => ContextImporter::Pi(Box::new(self.pi_history_config(runtime)?)),
            _ => return Err(RuntimeError::invalid("当前上下文运行时不支持写入翻译历史")),
        })
    }
}
