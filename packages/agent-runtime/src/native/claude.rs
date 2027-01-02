use super::*;

mod blocks;
mod branching;
pub use branching::ClaudeEditPoints;
mod foreground;
mod input;
mod interactions;
mod launch;
mod membership;
mod messages;
mod ownership;
mod recovery;
mod retry;
mod side;
mod sub_agents;
pub(super) mod wakeups;

pub(crate) use blocks::claude_failure_evidence;
use blocks::{claude_blocks, claude_error_blocks};
pub(super) use input::claude_uuid;
use messages::{claude_refusal_blocks, claude_usage};
pub use recovery::{ClaudeLaterFact, ClaudeLaterState, ClaudeReturnedInput};

pub use velune_conversation::CLAUDE_EFFORT_LEVELS;

#[derive(Default)]
pub(super) struct State {
    pub(super) result_is_terminal: bool,
    pub(super) launched_effort: Option<String>,
    pub(super) applied_effort: Option<String>,
    pub(super) effort_confirmed: bool,
    pub(super) applied_model: Option<String>,
    pub(super) model_unconfirmed: bool,
    pub(super) permission_mode: Option<String>,
    pub(super) permission_unconfirmed: bool,
    pub(super) result: Option<(TurnOutcome, std::time::Instant)>,
    pub(super) foreground: Option<ForegroundCommand>,
    pub(super) detached_input_id: Option<String>,
    pub(super) composed_prompt: Option<super::claude_composed::PendingPrompt>,
    pub(super) composed_acceptance: Option<ClaudeComposedAcceptance>,
    pub(super) ownership: ownership::Ownership,
    pub(super) idle_since: Option<std::time::Instant>,
    pub(super) work_probe_capable: bool,
    pub(super) scheduled_work: bool,
    pub(super) unreported_work: bool,
    pub(super) task_notifications: super::claude_background::TaskNotifications,
    pub(super) background_followup_capable: bool,
    safety_stopped: bool,
    pub(super) cancel: recovery::CancelState,
    /// Steers awaiting evidence of consumption, including delivered inputs.
    steers: std::collections::BTreeSet<String>,
    api_failed: bool,
    failure_message_id: Option<String>,
    /// The one failure card that tracks Claude Code's own request retries.
    retry_message_id: Option<String>,
    stream_can_prove_progress: bool,
    pub(super) task_infos: BTreeMap<String, BackgroundTaskInfo>,
    pub(super) task_order: std::collections::VecDeque<String>,
    pub(super) task_runs: BTreeMap<String, String>,
    pub(super) task_stops: BTreeMap<String, (String, std::time::Instant)>,
    pub(super) task_outputs: BTreeMap<String, (String, bool)>,
    pub(super) task_output_files: BTreeMap<String, String>,
    pub(super) task_reads: crate::background::Reads,
    pub(super) task_read_retention: std::collections::VecDeque<(String, DataRetention)>,
    pub(super) task_issue: Option<String>,
    pub(super) task_inventory_settled: bool,
    pub(super) task_refresh: Option<super::claude_background::TaskRefresh>,
    pub(super) task_refresh_issue: Option<&'static str>,
    pub(super) task_sequence: u64,
    agent_feed: sub_agents::AgentFeed,
    pub(super) task_stop_capable: bool,
    pub(super) session_state: SessionState,
    pub(super) idle_since_input: bool,
    pub(super) stream_id: Option<String>,
    pub(super) stream_timestamp: Option<i64>,
    response_phases: BTreeMap<String, messages::ResponsePhase>,
    pub(super) bound_session_id: Option<String>,
    pub(super) confirmed_session_id: Option<String>,
    pub(super) context: Option<(String, u64, u64)>,
    cache_write: Option<(String, u32)>,
    result_usage: Option<TurnUsage>,
    pub(super) start: ClaudeStart,
    pub(super) steer_sequence: u64,
    pub(super) side_history: Vec<Value>,
    pub(super) side_question: Option<SideQuestion>,
}

pub(super) struct ForegroundCommand {
    id: String,
    result_confirmed: bool,
    command_completed: bool,
}

#[derive(Default, PartialEq, Eq)]
pub(super) enum SessionState {
    #[default]
    Unknown,
    Idle,
    Running,
    RequiresAction,
}
impl SessionState {
    pub(super) fn from_record(value: &Value) -> Self {
        match value.as_str() {
            Some("idle") => Self::Idle,
            Some("running") => Self::Running,
            Some("requires_action") => Self::RequiresAction,
            _ => Self::Unknown,
        }
    }
}

pub(super) struct SideQuestion {
    request_id: String,
    question: String,
}

#[derive(Clone, Default)]
pub(super) enum ClaudeStart {
    #[default]
    Resume,
    Fresh {
        name: Option<String>,
    },
    ResumeAt {
        at: String,
    },
    Fork {
        from: String,
        at: Option<String>,
        name: Option<String>,
    },
    Side,
    SideContext {
        path: PathBuf,
    },
}

pub(super) fn claude_permission_mode(mode: &str) -> Option<&str> {
    let mode = if mode == "default" { "manual" } else { mode };
    crate::version::CLAUDE_PERMISSION_MODES
        .iter()
        .any(|known| known.id == mode)
        .then_some(mode)
}

impl NativeSession {
    pub(super) fn claude_create(&mut self, cwd: Option<&Path>, runtime_id: &str) -> Result<()> {
        let id = claude_uuid()?;
        let cwd = cwd
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.default_cwd.clone());
        self.replace_snapshot(&id, Some(&cwd), runtime_id, Vec::new());
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.conversation.created_at_unix_ms = Some(crate::creation::unix_ms_now());
        }
        self.claude.start = ClaudeStart::Fresh { name: None };
        Ok(())
    }
    pub(super) fn claude_open(
        &mut self,
        id: &str,
        cwd: Option<&Path>,
        runtime_id: &str,
        empty_import: bool,
    ) -> Result<()> {
        if empty_import
            && !id.contains('/')
            && let Some(cwd) = cwd
        {
            claude_prepare_empty_import(&self.config, id, cwd)?;
        }
        self.replace_snapshot(id, cwd, runtime_id, Vec::new());
        self.claude.start = ClaudeStart::Resume;
        Ok(())
    }
    pub(super) fn claude_confirm_model(&mut self, model: &str) {
        let previous = self.snapshot.as_ref().and_then(|snapshot| {
            snapshot
                .messages
                .iter()
                .rev()
                .filter_map(|message| message.turn_usage.as_ref())
                .find_map(|usage| usage.context_model.as_deref())
        });
        if previous.is_some_and(|previous| {
            !velune_conversation::model_variant::claude_context_matches(previous, model)
        }) {
            self.claude.cache_write = None;
            self.claude.context = None;
            self.update_context_usage(|usage| {
                usage.context_model = Some(model.to_owned());
                usage.context_tokens = None;
                usage.context_window = None;
                usage.prompt_cache = None;
            });
        }
        self.claude.applied_model = Some(model.to_owned());
    }

    pub(super) fn claude_compact(&mut self) -> Result<()> {
        self.rpc.write(
            &json!({"type":"user","session_id":self.native_id,"parent_tool_use_id":null,"priority":"later",
            "message":{"role":"user","content":[{"type":"text","text":"/compact"}]}}),
        )?;
        self.claude.result = None;
        self.claude.result_is_terminal = false;
        self.claude.safety_stopped = false;
        self.claude.api_failed = false;
        self.compaction_message_id = None;
        self.claude.context = None;
        self.claude.idle_since_input = false;
        self.turn_id = Some(format!(
            "{}:compact:{}",
            self.epoch,
            self.snapshot.as_ref().map_or(0, |s| s.revision)
        ));
        self.claude.start = ClaudeStart::Resume;
        self.running();
        Ok(())
    }

    fn claude_compaction_status(&mut self, text: String, completed: bool, native_id: Option<&str>) {
        let previous = self.compaction_message_id.clone().filter(|previous| {
            native_id.is_none_or(|id| id == previous)
                || previous.starts_with("claude-compaction:")
                || self.snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot
                        .messages
                        .iter()
                        .any(|message| &message.id == previous && !message.completed)
                })
        });
        let id = native_id
            .map(str::to_owned)
            .or_else(|| previous.clone())
            .unwrap_or_else(|| {
                format!(
                    "claude-compaction:{}:{}",
                    self.epoch,
                    self.snapshot.as_ref().map_or(0, |s| s.revision)
                )
            });
        if let Some(previous) = previous.filter(|previous| previous != &id)
            && let Some(snapshot) = &mut self.snapshot
        {
            if let Some(message) = snapshot
                .messages
                .iter_mut()
                .find(|message| message.id == previous)
            {
                message.id = id.clone();
            }
            snapshot.message_identity_confirmations.push(
                crate::conversation::MessageIdentityConfirmation {
                    previous_id: previous,
                    current_id: id.clone(),
                },
            );
        }
        if let Some(snapshot) = &mut self.snapshot {
            snapshot
                .executions
                .confirm(&snapshot.message_identity_confirmations);
        }
        let text = if !text.contains('\n') {
            self.snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.messages.iter().find(|message| message.id == id))
                .and_then(|message| {
                    message.blocks.iter().find_map(|block| match block {
                        MessageBlock::ContextCompaction { text } => {
                            text.split_once("\n\n").map(|(_, detail)| detail)
                        }
                        _ => None,
                    })
                })
                .map(|detail| format!("{text}\n\n{detail}"))
                .unwrap_or(text)
        } else {
            text
        };
        self.compaction_message_id = Some(id.clone());
        self.message(Message {
            id,
            completed,
            role: MessageRole::System,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![MessageBlock::ContextCompaction { text }],
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
        });
    }

    pub(super) fn claude_receive_record(&mut self, record: Retained<Value>) -> Result<()> {
        self.receive_native_record(record, Self::claude_handle_record)
    }
    pub(super) fn claude_handle_record(&mut self, mut record: Value) -> Result<()> {
        if self.claude.confirmed_session_id.as_ref() != self.native_id.as_ref()
            && matches!(
                record["type"].as_str(),
                Some("system" | "user" | "assistant" | "stream_event" | "result")
            )
            && let Some(id) = record["session_id"].as_str()
            && self.native_id.as_deref() == Some(id)
        {
            self.claude.confirmed_session_id = Some(id.to_owned());
        }
        if self.claude_route_detached_record(&mut record)? {
            return Ok(());
        }
        if self.side {
            return self.claude_side_record(&record);
        }
        if record["type"] == "system"
            && matches!(record["subtype"].as_str(), Some("init" | "status"))
            && let Some(mode) = record["permissionMode"]
                .as_str()
                .and_then(claude_permission_mode)
        {
            self.claude.permission_mode = Some(mode.into());
        }
        // Route the whole child stream before it can replace the foreground
        // stream ID, report progress, confirm an input or extend a result.
        if matches!(
            record["type"].as_str(),
            Some("user" | "assistant" | "stream_event")
        ) && let Some(tool) = record["parent_tool_use_id"].as_str()
        {
            if record["type"] == "assistant" {
                self.claude_observe_child_message(tool, &record);
            }
            return Ok(());
        }
        if record["type"] == "user"
            && record["uuid"]
                .as_str()
                .is_some_and(|id| self.claude_later_holds(Some(id)))
        {
            return Ok(());
        }
        self.claude_observe_transcript(&record);
        self.claude_observe_record(&record);
        self.claude_observe_input_record(&record)?;
        match record["type"].as_str() {
            Some("command_lifecycle") if record["state"] == "completed" => {
                self.claude_command_completed(record["command_uuid"].as_str())?;
            }
            Some("control_cancel_request") => {
                self.claude_expire_request(&record["request_id"]);
            }
            Some("control_request") => self.claude_control_request(&record)?,
            Some("system") => self.claude_system_record(&record)?,
            Some("control_response") => self.claude_control_response(&record)?,
            Some("user") if record["isReplay"] == true => self.claude_user_echo(&record)?,
            Some("assistant" | "user") => self.claude_message_record(&record)?,
            Some("stream_event") => self.claude_stream_record(&record)?,
            Some("result") => self.claude_result_record(&record)?,
            _ => {}
        }
        Ok(())
    }

    fn claude_system_record(&mut self, record: &Value) -> Result<()> {
        match record["subtype"].as_str() {
            Some("status") if record["status"] == "compacting" => {
                let active = self.snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.messages.iter().any(|message| {
                        Some(&message.id) == self.compaction_message_id.as_ref()
                            && !message.completed
                    })
                });
                if !active {
                    self.compaction_message_id = None;
                }
                self.claude_compaction_status("正在压缩上下文".into(), false, None);
            }
            Some("status") if record["compact_result"].is_string() => {
                let text = if self
                    .snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.run_state == RunState::Stopping)
                {
                    "上下文压缩已取消".into()
                } else if record["compact_result"] == "success" {
                    "上下文已压缩".into()
                } else {
                    format!(
                        "上下文压缩失败：{}",
                        record["compact_error"]
                            .as_str()
                            .unwrap_or("运行时未提供原因")
                    )
                };
                self.claude_compaction_status(text, true, None);
            }
            Some("api_retry") => self.claude_api_retry(record),
            Some("compact_boundary") => {
                let tokens = record["compact_metadata"]["post_tokens"]
                    .as_u64()
                    .or_else(|| record["compactMetadata"]["postTokens"].as_u64());
                self.claude.context = None;
                self.claude.cache_write = None;
                self.update_context_usage(|usage| {
                    usage.context_tokens = tokens.or(usage.context_tokens);
                    usage.prompt_cache = None;
                });
                self.claude_compaction_status("上下文已压缩".into(), true, record["uuid"].as_str());
            }
            Some("session_state_changed") => {
                self.claude_observe_native_state(&record["state"]);
                self.claude_session_state_changed(&record["state"])?;
                if record["state"] == "idle"
                    && self.claude.work_probe_capable
                    && !self.detached.replaying
                {
                    self.claude_refresh_background_tasks();
                }
            }
            Some("task_notification") => {
                if let Some(id) = record["task_id"].as_str() {
                    if !self.claude_task_run_matches(record, id) {
                        return Ok(());
                    }
                    let conversation = self.claude_agent_conversation(id);
                    if let Some(conversation) = conversation.filter(|c| self.sub_agents.contains(c))
                    {
                        self.message(Message {
                            turn_settings: None,
                            turn_usage: None,
                            branch_point: None,
                            agent_source: None,
                            phase: None,
                            delivery: Default::default(),
                            completed: true,
                            id: record["uuid"].as_str().unwrap_or(id).into(),
                            role: MessageRole::Tool,
                            timestamp_unix_ms: None,
                            timestamp_is_observed: false,
                            blocks: vec![MessageBlock::Tool {
                                interrupted: false,
                                activity: None,
                                tool_id: record["tool_use_id"].as_str().map(str::to_owned),
                                title: "任务通知".into(),
                                state: if record["status"] == "completed" {
                                    ToolState::Completed
                                } else {
                                    ToolState::Failed
                                },
                                output: record["summary"].as_str().map(str::to_owned),
                                conversation_id: Some(conversation),
                            }],
                        });
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn claude_refresh_context(&mut self) {
        if let Err(error) = self.claude_read_context() {
            tracing::warn!(event = "claude_compaction_context_refresh_failed", %error);
        }
    }
    pub(super) fn claude_read_context(&mut self) -> Result<()> {
        let id = self
            .native_id
            .as_deref()
            .ok_or_else(|| Error::new("No Claude session for history refresh"))?;
        let runtime_id = self
            .snapshot
            .as_ref()
            .map(|s| s.context_runtime_id.as_str())
            .unwrap_or_default();
        let history = crate::history::read(&self.history_configuration(), runtime_id, id)
            .map_err(|error| Error::new(error.to_string()))?;
        if let Some(message) = history
            .messages
            .iter()
            .find(|message| Some(&message.id) == self.compaction_message_id.as_ref())
        {
            self.historical_message(message.clone());
        }
        if let Some(usage) = history
            .messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::User)
            .and_then(|m| m.turn_usage.as_ref())
        {
            self.update_context_usage(|current| {
                current.context_tokens = usage.context_tokens.or(current.context_tokens);
                current.context_window = usage.context_window.or(current.context_window);
                current.context_model = usage
                    .context_model
                    .clone()
                    .or(current.context_model.clone());
                current.prompt_cache = usage.prompt_cache;
            });
        }
        Ok(())
    }
}
fn claude_prepare_empty_import(config: &NativeConfig, id: &str, cwd: &Path) -> Result<()> {
    let project =
        crate::import::claude_project_directory(&config.execution, &config.agent_dir, cwd);
    let path = config
        .execution
        .join_path(&project, Path::new(&format!("{id}.jsonl")));
    let bytes = config.execution.read_file(&path)?;
    if claude_empty_import(&bytes, id, cwd) {
        claude_upgrade_empty_import(config, &path, &bytes, id, cwd)?;
    }
    Ok(())
}

fn claude_upgrade_empty_import(
    config: &NativeConfig,
    path: &Path,
    expected: &[u8],
    id: &str,
    cwd: &Path,
) -> Result<()> {
    let record = crate::import::empty_claude_record(id, cwd)?;
    let input = serde_json::to_vec(&json!({"expected":expected,"record":record}))
        .map_err(|error| Error::new(error.to_string()))?;
    let mut command = config.execution.python_helper(
        "claude_empty_import.py",
        include_str!("../../resources/claude_empty_import.py"),
    );
    command.command.arg(path);
    config.execution.output_with_settings(
        command,
        Some(input),
        config.os_home.as_deref(),
        &config.environment_settings,
    )?;
    Ok(())
}

fn claude_empty_import(bytes: &[u8], id: &str, cwd: &Path) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let Some(line) = lines.next() else {
        return false;
    };
    if lines.next().is_some() {
        return false;
    }
    let Ok(record) = serde_json::from_str::<Value>(line) else {
        return false;
    };
    record.as_object().is_some_and(|record| {
        record.len() == 6
            && record.keys().all(|key| {
                matches!(
                    key.as_str(),
                    "type" | "operation" | "veluneEmptyImport" | "sessionId" | "cwd" | "timestamp"
                )
            })
    }) && bytes.ends_with(b"\n")
        && record["timestamp"]
            .as_str()
            .is_some_and(|value| !value.is_empty())
        && record["type"] == "queue-operation"
        && record["operation"] == "dequeue"
        && record["veluneEmptyImport"] == true
        && record["sessionId"] == id
        && record["cwd"].as_str() == cwd.to_str()
}

pub fn claude_user_config_directory() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".claude"))
}

pub fn claude_login_directory(agent_dir: &Path) -> Option<PathBuf> {
    (!claude_default_directory(agent_dir, &crate::execution::ExecutionTarget::Local, None))
        .then(|| agent_dir.to_path_buf())
}

pub const CLAUDE_USAGE_ARGS: &[&str] = &[
    "-p",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--tools",
    "",
    "--strict-mcp-config",
    "--setting-sources",
    "",
    "--no-session-persistence",
    "--settings",
    r#"{"disableAllHooks":true}"#,
];
pub const CLAUDE_USAGE_REQUEST: &[u8] = concat!(
    r#"{"type":"control_request","request_id":"quota","request":{"subtype":"get_usage","skip_behaviors":true}}"#,
    "\n",
).as_bytes();

pub fn claude_subscription_usage_at(
    execution: &crate::execution::ExecutionTarget,
    binary: &Path,
    agent_dir: &Path,
    os_home: Option<&Path>,
    settings: &crate::execution::RuntimeEnvironmentSettings,
    budget: &crate::probe::ProbeBudget,
) -> Result<Vec<u8>> {
    const INHERITED: &[&str] = &[
        "HOME",
        "USER",
        "LOGNAME",
        "PATH",
        "SystemRoot",
        "windir",
        "TZ",
        "LANG",
        "LANGUAGE",
        "LC_ALL",
        "LC_CTYPE",
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ];
    execution.validate_path(binary)?;
    execution.validate_path(agent_dir)?;
    let mut command = velune_process::command(binary);
    if execution.is_local() {
        command.env_clear().envs(
            INHERITED
                .iter()
                .filter_map(|&key| std::env::var_os(key).map(|value| (key, value))),
        );
    }
    let default_login =
        configure_claude_config_directory(&mut command, execution, agent_dir, os_home);
    let cwd = if default_login {
        std::env::temp_dir()
    } else {
        agent_dir.to_owned()
    };
    command
        .current_dir(cwd)
        .env("DISABLE_AUTOUPDATER", "1")
        .args(CLAUDE_USAGE_ARGS);
    execution.probe_claude_login_output(
        command,
        os_home,
        settings,
        INHERITED,
        CLAUDE_USAGE_REQUEST,
        budget,
    )
}

fn claude_default_directory(
    agent_dir: &Path,
    execution: &crate::execution::ExecutionTarget,
    os_home: Option<&Path>,
) -> bool {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return false;
    };
    let same = |left: &Path, right: &Path| {
        left == right
            || matches!(
                (std::fs::canonicalize(left), std::fs::canonicalize(right)),
                (Ok(left), Ok(right)) if left == right
            )
    };
    execution.is_local()
        && os_home.is_none_or(|os_home| same(os_home, &home))
        && same(agent_dir, &home.join(".claude"))
}

pub(super) fn prepare_session(
    config: &NativeConfig,
    mut command: Command,
    session: Option<&SessionLaunch<'_>>,
) -> crate::execution::PreparedCommand {
    configure_claude_config_directory(
        &mut command,
        &config.execution,
        &config.agent_dir,
        config.os_home.as_deref(),
    );
    if session.is_some_and(SessionLaunch::uses_resources) {
        config.session_resources.launch(&config.execution, command)
    } else {
        command.into()
    }
}

pub(crate) fn spawn_claude_rpc(
    mut command: Command,
    execution: &crate::execution::ExecutionTarget,
    agent_dir: &Path,
    os_home: Option<&Path>,
    settings: &crate::execution::RuntimeEnvironmentSettings,
) -> Result<rpc::RpcClient> {
    configure_claude_config_directory(&mut command, execution, agent_dir, os_home);
    let prepared = execution.prepare_claude(command, os_home, settings)?;
    rpc::RpcClient::spawn_prepared(prepared)
}

pub(super) fn configure_claude_config_directory(
    command: &mut Command,
    execution: &crate::execution::ExecutionTarget,
    agent_dir: &Path,
    os_home: Option<&Path>,
) -> bool {
    let default_login = claude_default_directory(agent_dir, execution, os_home);
    if default_login {
        command.env_remove("CLAUDE_CONFIG_DIR");
    } else {
        command.env("CLAUDE_CONFIG_DIR", agent_dir);
    }
    default_login
}

pub fn rename_claude_session_at(
    config: &crate::history::HistoryConfig,
    id: &str,
    cwd: &Path,
    title: &str,
) -> Result<()> {
    let binary = config.binary.as_path();
    let home = config.home.as_path();
    let execution = &config.execution;
    let os_home = config.os_home.as_deref();
    let settings = &config.environment_settings;
    if [binary, home, cwd]
        .into_iter()
        .any(|path| execution.validate_path(path).is_err())
    {
        return Err(Error::new("Claude Code 会话配置必须使用绝对路径"));
    }
    crate::version::check_version_at(
        crate::version::RuntimeKind::ClaudeCode,
        binary,
        None,
        execution,
        os_home,
        settings,
    )?;
    let mut command = velune_process::command(binary);
    command
        .args([
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--resume",
            id,
        ])
        .current_dir(cwd)
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .env_remove("CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST")
        .env_remove("VELUNE_GATEWAY_TOKEN");
    launch::configure_print_session(&mut command, execution, Some(home), None)?;
    let mut rpc = spawn_claude_rpc(command, execution, home, os_home, settings)?;
    let result = rpc
        .claude_control(json!({"subtype":"initialize","hooks":{}}))
        .and_then(|_| {
            rpc.claude_control(
                json!({"subtype":"rename_session","title":title,"source":"host","session_id":id}),
            )
        });
    rpc.shutdown();
    result.map(|_| ())
}

#[cfg(test)]
mod error_tests;

#[cfg(all(test, unix))]
mod question_reconciliation_tests;
