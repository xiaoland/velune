use super::*;
use crate::send_plan::PreviousSelection;

mod takeover;
pub(crate) use takeover::observe_takeover;
pub use takeover::{recover_external_archive, release_external_control};
mod external_queue;
pub use external_queue::{
    ExternalQueueReceipt, previous_external_submission, submit_external_queue,
};
mod interactions;
mod projection;
mod settings;
mod threads;
pub use projection::update_read_state;
use projection::{project_error, turn_completed_at};
pub(super) use projection::{project_item, project_turn_error, turn_outcome};
pub use settings::{observed_resume_provider_matches, resume_provider_matches};

mod commands;
mod live_records;
use commands::Commands;
pub use commands::{
    CodexAdmissionError, CodexCommand, CodexDelivery, CodexInterruptDelivery,
    CodexInterruptReceipt, CodexOperationReceipt, CodexOperationTicket,
};

pub(super) const NATIVE_RETRY_DETAIL: &str = "\nCodex 正在自动重试。";
pub(super) const RESUME_TRIGGER: &str = "velune-resume";

#[derive(Clone, Default)]
pub(super) enum CodexModelRequest {
    #[default]
    Session,
    NativeDefault,
    Selected(String),
}

impl CodexModelRequest {
    pub(super) fn from_choice(choice: Option<String>) -> Self {
        choice.map_or(Self::NativeDefault, Self::Selected)
    }
}

#[derive(Default, PartialEq, Eq)]
pub(super) enum ModelOrigin {
    #[default]
    Profile,
    Selected,
    Restored,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) disable_local_mcp: bool,
    pub(super) read_state_written: bool,
    pub(super) title: super::codex_title::Title,
    pub(super) terminals: super::codex_background::Terminals,
    pub(super) activity: super::codex_activity::Activity,
    pub(super) commands: Commands,
    pub(super) handoff_summary: Option<super::codex_handoff_summary::Job>,
    pub(super) handoff_summary_hidden: std::collections::BTreeSet<String>,
    pub(super) retry: super::codex_retry::Retry,
    pub(super) cancel_pending: bool,
    pub(super) compaction_start: Option<Retained<CodexOperationTicket>>,
    pub(super) compaction_cancel: Option<Retained<CodexOperationTicket>>,
    pub(super) rollout_path: Option<String>,
    pub(super) live_usage: Option<TurnUsage>,
    pub(super) usage_snapshot: Option<TurnUsage>,
    pub(super) thread_usage: Option<TurnUsage>,
    pub(super) resolved_async_questions: std::collections::BTreeSet<String>,
    pub(super) turn_error: Option<Value>,
    pub(super) developer_instructions: Option<String>,
    profile_model: Option<String>,
    pub(super) model_origin: ModelOrigin,
    pub(super) side_context: Option<String>,
    pub(super) service_tier: Option<String>,
    pub(super) default_model_auto_compactions: Vec<ModelAutoCompaction>,
}

use velune_conversation::model_variant::codex_speed_model as speed_id;

#[derive(Clone, serde::Deserialize)]
struct CatalogTier {
    id: String,
    name: String,
}

impl NativeSession {
    pub fn codex_thread_usage(&self) -> Option<&TurnUsage> {
        self.codex.thread_usage.as_ref()
    }

    pub(super) fn codex_initialize(&mut self) -> Result<()> {
        if self
            .config
            .gateway
            .as_ref()
            .is_some_and(|g| g.protocol != "openai-responses")
        {
            return Err(Error::new("此 Codex 适配器仅支持原生 Responses 模型"));
        }
        self.rpc.request(
            "initialize",
            &json!({
                "clientInfo": {"name":"velune", "title":"Velune", "version":"0.1.0-beta.1"},
                "capabilities": {"experimentalApi":true}
            }),
        )?;
        self.rpc.notify("initialized", &json!({}))?;
        Ok(())
    }

    pub(super) fn codex_turn_params(
        &self,
        input: &crate::TurnInput,
        model_request: &CodexModelRequest,
        resuming: bool,
    ) -> Result<Value> {
        let id = self
            .native_id
            .as_deref()
            .ok_or_else(|| Error::new("Codex 没有活动会话"))?;
        let items = codex_input(input);
        let policy = match input.permission_mode.as_deref() {
            None => None,
            Some("read-only") => Some(("on-request", json!({"type":"readOnly"}), "user")),
            Some("workspace") => Some(("on-request", json!({"type":"workspaceWrite"}), "user")),
            Some("auto-review") => Some((
                "on-request",
                json!({"type":"workspaceWrite"}),
                "auto_review",
            )),
            Some("full-access") => Some(("never", json!({"type":"dangerFullAccess"}), "user")),
            Some(_) => return Err(Error::new("Codex 不接受此权限模式")),
        };
        let model_override = match model_request {
            CodexModelRequest::Selected(model) => Some(model.as_str()),
            _ => None,
        };
        let variant =
            model_override.and_then(velune_conversation::model_variant::split_codex_speed);
        let (model, tier) = if let Some(gateway) = &self.config.gateway {
            (Some(gateway.model_alias.as_str()), None)
        } else if let Some((base, tier)) = &variant {
            (Some(base.as_str()), Some(tier.as_str()))
        } else if let Some(model) = model_override {
            (Some(model), None)
        } else if matches!(model_request, CodexModelRequest::Session)
            || self.codex.model_origin == ModelOrigin::Restored
        {
            (
                self.native_selection
                    .as_ref()
                    .filter(|_| self.codex.model_origin != ModelOrigin::Profile)
                    .map(|model| model.id.as_str()),
                self.codex.service_tier.as_deref(),
            )
        } else {
            (None, None)
        };
        let mut params = json!({
            "threadId": id,
            "model": model,
            "effort": input.effort,
            "input": items,
        });
        if resuming {
            params["turnTrigger"] = json!(RESUME_TRIGGER);
        }
        if let Some(tier) = tier {
            params["serviceTierForTurn"] = json!(tier);
        }
        if let Some((approval, sandbox, reviewer)) = policy {
            params["approvalPolicy"] = json!(approval);
            params["sandboxPolicy"] = sandbox;
            params["approvalsReviewer"] = json!(reviewer);
        }
        Ok(params)
    }
    pub(super) fn codex_send(
        &mut self,
        input: &crate::TurnInput,
        collaboration_mode: Option<CodexCollaborationMode>,
        resuming: bool,
    ) -> Result<()> {
        let command = if resuming {
            CodexCommand::Resume {
                effort: input.effort.clone(),
                permission_mode: input.permission_mode.clone(),
            }
        } else {
            CodexCommand::Send(input.clone())
        };
        self.codex_compat_submission(command, self.codex.retry.model.clone(), collaboration_mode)
    }

    pub(super) fn codex_steer(&mut self, input: &crate::TurnInput) -> Result<()> {
        self.codex_compat_submission(
            CodexCommand::Steer(input.clone()),
            CodexModelRequest::Session,
            None,
        )
    }

    fn require_codex_steer_permission(&self, input: &crate::TurnInput) -> Result<()> {
        if let Some(mode) = &input.permission_mode
            && !self.accepts_steer_permission(mode)
        {
            return Err(Error::new(
                "当前 Codex 轮次不能更改权限模式，请排队发送此消息",
            ));
        }
        Ok(())
    }

    pub(super) fn codex_models(&mut self) -> Result<Retained<Vec<ModelOption>>> {
        let cwd = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.conversation.cwd.as_deref());
        let source = self
            .rpc
            .request("config/read", &json!({"includeLayers":false,"cwd":cwd}))?;
        let configured = source["config"]["model"].as_str().map(str::to_owned);
        let provider = source["config"]["model_provider"]
            .as_str()
            .unwrap_or("openai")
            .to_owned();
        let config_retention = source.into_parts().1;
        let mut retention = DataRetention::default();
        let mut catalog = Vec::new();
        let mut cursor = Value::Null;
        let mut seen = std::collections::BTreeSet::new();
        loop {
            let page = self.rpc.request(
                "model/list",
                &json!({"cursor":cursor,"limit":100,"includeHidden":false}),
            )?;
            let (page, page_retention) = page.into_parts();
            for model in page["data"]
                .as_array()
                .ok_or_else(|| Error::new("Codex 模型目录格式无效"))?
            {
                let id = model["model"]
                    .as_str()
                    .ok_or_else(|| Error::new("Codex 模型缺少身份"))?;
                let efforts = model["supportedReasoningEfforts"].as_array().map(|levels| {
                    levels
                        .iter()
                        .filter_map(|effort| effort["reasoningEffort"].as_str().map(str::to_owned))
                        .collect::<Vec<_>>()
                });
                let name = model["displayName"].as_str().unwrap_or(id).to_owned();
                let tiers = model
                    .get("serviceTiers")
                    .cloned()
                    .map(serde_json::from_value::<Vec<CatalogTier>>)
                    .transpose()
                    .map_err(|error| Error::new(format!("Codex 速度档位目录格式无效：{error}")))?
                    .unwrap_or_default();
                let mut variants = Vec::new();
                for tier in tiers.into_iter().filter(|tier| !tier.id.is_empty()) {
                    retention =
                        retention.merge(page_retention.try_clone().map_err(retention_error)?);
                    variants.push(ModelOption {
                        model: RuntimeModel {
                            provider_id: Some(provider.clone()),
                            id: speed_id(id, &tier.id),
                            name: format!("{name}（{}）", tier.name),
                        },
                        reasoning_efforts: efforts.clone(),
                        is_default: false,
                    });
                }
                catalog.push((
                    ModelOption {
                        model: RuntimeModel {
                            provider_id: Some(provider.clone()),
                            id: id.into(),
                            name,
                        },
                        reasoning_efforts: efforts,
                        is_default: configured.is_none() && model["isDefault"] == true,
                    },
                    variants,
                ));
            }
            retention = retention.merge(page_retention);
            let Some(next) = page["nextCursor"].as_str() else {
                break;
            };
            if !seen.insert(next.to_owned()) {
                return Err(Error::new("Codex 模型分页游标重复"));
            }
            cursor = json!(next);
        }
        let Some(configured) = configured else {
            return Ok(Retained::from_parts(
                catalog
                    .into_iter()
                    .flat_map(|(base, variants)| std::iter::once(base).chain(variants))
                    .collect(),
                retention.merge(config_retention),
            ));
        };
        let configured_entry = catalog
            .iter()
            .position(|(option, _)| option.model.id == configured)
            .map(|index| {
                let (option, tiers) = catalog.remove(index);
                (option.reasoning_efforts, tiers)
            });
        let has_configured_efforts = configured_entry.is_some();
        let (efforts, tiers) = configured_entry.unwrap_or_default();
        let mut catalog: Vec<ModelOption> = catalog
            .into_iter()
            .flat_map(|(base, variants)| std::iter::once(base).chain(variants))
            .collect();
        let provider = Some(provider);
        catalog.insert(
            0,
            ModelOption {
                model: RuntimeModel {
                    provider_id: provider.clone(),
                    id: configured.clone(),
                    name: configured.clone(),
                },
                reasoning_efforts: efforts,
                is_default: has_configured_efforts,
            },
        );
        for (offset, mut variant) in tiers.into_iter().enumerate() {
            retention = retention.merge(config_retention.try_clone().map_err(retention_error)?);
            variant.model.provider_id = provider.clone();
            catalog.insert(offset + 1, variant);
        }
        Ok(Retained::from_parts(
            catalog,
            retention.merge(config_retention),
        ))
    }
    pub(super) fn codex_compact(&mut self) -> Result<()> {
        let deadline = std::time::Instant::now() + rpc::CONTROL_TIMEOUT;
        let ticket = self
            .enqueue_codex_command(CodexCommand::Compact, deadline)
            .map_err(|error| Error::new(error.to_string()))?;
        self.codex.compaction_start = Some(ticket);
        self.turn_id = None;
        self.codex.cancel_pending = false;
        self.running();
        Ok(())
    }

    pub(super) fn codex_poll_maintenance_receipts(&mut self) -> Result<()> {
        if let Some(ticket) = self.codex.compaction_start.take() {
            match self.codex_take_receipt(&ticket) {
                Some(receipt) => {
                    if let CodexDelivery::Rejected { error } = &receipt.delivery {
                        self.notice(&format!("Codex 拒绝上下文压缩：{error}"));
                        self.finish_turn(RunState::Failed)?;
                    }
                }
                None => self.codex.compaction_start = Some(ticket),
            }
        }
        if let Some(ticket) = self.codex.compaction_cancel.take() {
            match self.codex_take_receipt(&ticket) {
                Some(receipt) => {
                    if let CodexDelivery::Rejected { error } = &receipt.delivery
                        && self.compacting
                    {
                        self.notice(&format!("Codex 拒绝停止上下文压缩：{error}"));
                        self.running();
                    }
                }
                None => self.codex.compaction_cancel = Some(ticket),
            }
        }
        Ok(())
    }

    pub(super) fn codex_cancel(&mut self) -> Result<()> {
        let thread = self
            .native_id
            .as_deref()
            .ok_or_else(|| Error::new("Codex 没有活动会话"))?;
        let turn = self.turn_id.as_deref();
        if turn.is_none() && self.compacting {
            self.codex.cancel_pending = true;
            self.codex_mark_stopping();
            return Ok(());
        }
        if self.compacting {
            if self.codex.compaction_cancel.is_none() {
                let deadline = std::time::Instant::now() + rpc::CONTROL_TIMEOUT;
                let ticket = self
                    .enqueue_codex_command(CodexCommand::Cancel, deadline)
                    .map_err(|error| Error::new(error.to_string()))?;
                self.codex.compaction_cancel = Some(ticket);
            }
            return Ok(());
        }
        let turn = turn.ok_or_else(|| Error::new("Codex 没有可取消轮次"))?;
        self.rpc.request_with_class(
            "turn/interrupt",
            &json!({"threadId":thread,"turnId":turn}),
            crate::transport::WriteClass::ProtocolReplyCancel,
        )?;
        self.codex_mark_stopping();
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ThreadChange<'a> {
    Rename(&'a str),
    Delete,
    Archive,
    Unarchive,
}

pub fn manage_thread(binary: &Path, home: &Path, id: &str, change: ThreadChange) -> Result<()> {
    let mut rpc = start_history_client(
        crate::version::RuntimeKind::Codex166,
        binary,
        home,
        &crate::execution::ExecutionTarget::Local,
        None,
        &Default::default(),
        None,
    )?;
    change_thread(&mut rpc, id, change)
}

pub fn manage_thread_at(
    config: &crate::history::HistoryConfig,
    id: &str,
    change: ThreadChange,
) -> Result<()> {
    let mut rpc = history_client_at(config)?;
    change_thread(&mut rpc, id, change)
}

fn change_thread(rpc: &mut rpc::RpcClient, id: &str, change: ThreadChange) -> Result<()> {
    let result = match change {
        ThreadChange::Rename(name) => {
            rpc.request("thread/name/set", &json!({"threadId":id,"name":name}))
        }
        ThreadChange::Delete => rpc.request("thread/delete", &json!({"threadId":id})),
        ThreadChange::Archive => rpc.request("thread/archive", &json!({"threadId":id})),
        ThreadChange::Unarchive => rpc.request("thread/unarchive", &json!({"threadId":id})),
    };
    rpc.shutdown();
    result.map(|_| ())
}
pub(super) fn history_client_at(config: &crate::history::HistoryConfig) -> Result<rpc::RpcClient> {
    history_client_at_with_provider(config, None)
}

pub(super) fn history_client_at_with_provider(
    config: &crate::history::HistoryConfig,
    provider: Option<&str>,
) -> Result<rpc::RpcClient> {
    start_history_client(
        config.kind,
        &config.binary,
        &config.home,
        &config.execution,
        config.os_home.as_deref(),
        &config.environment_settings,
        provider,
    )
}

fn start_history_client(
    kind: crate::version::RuntimeKind,
    binary: &Path,
    home: &Path,
    execution: &crate::execution::ExecutionTarget,
    os_home: Option<&Path>,
    settings: &crate::execution::RuntimeEnvironmentSettings,
    provider: Option<&str>,
) -> Result<rpc::RpcClient> {
    if execution.validate_path(binary).is_err() || execution.validate_path(home).is_err() {
        return Err(Error::new("Codex 历史配置必须使用绝对路径"));
    }
    crate::version::check_version_at(kind, binary, None, execution, os_home, settings)?;
    let mut command = velune_process::command(binary);
    command.arg("app-server");
    if let Some(provider) = provider {
        command.arg("-c").arg(format!(
            "model_provider={}",
            serde_json::to_string(provider).map_err(|error| Error::new(error.to_string()))?
        ));
        if provider == "velune" {
            command.arg("-c").arg("model_providers.velune={name=\"Velune history materialization\",base_url=\"http://127.0.0.1:9/v1\",wire_api=\"responses\",requires_openai_auth=false}");
        }
    }
    command.env("CODEX_HOME", home);
    let mut rpc = rpc::RpcClient::spawn_with_settings(command, execution, os_home, settings)?;
    rpc.request("initialize", &json!({"clientInfo":{"name":"velune","version":"0.1.0-beta.1"},"capabilities":{"experimentalApi":true}}))?;
    rpc.notify("initialized", &json!({}))?;
    Ok(rpc)
}

fn codex_input(input: &crate::TurnInput) -> Vec<Value> {
    (!input.text.is_empty())
        .then(|| json!({"type":"text", "text":input.text}))
        .into_iter()
        .chain(
            input
                .images
                .iter()
                .map(|image| json!({"type":"localImage", "path":image.path})),
        )
        .collect()
}

#[cfg(test)]
mod tests;

#[cfg(all(test, unix))]
mod question_reconciliation_tests;
