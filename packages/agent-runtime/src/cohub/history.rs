use super::config::CohubConfig;
use crate::{
    conversation::{ConversationSummary, HeadTurnSettings, QueuedMessage, RunState},
    creation::{DataRetention, Retained},
    history::{History, HistoryPageRead},
    native::{Error, ModelOption, Result},
    projects::{CohubProjectAccount, NativeProject, ProjectListing},
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub(super) const HISTORY_TIMEOUT: Duration = Duration::from_secs(60);
const FORK_TIMEOUT: Duration = Duration::from_secs(75);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawListResponse {
    cohub_account: Option<CohubProjectAccount>,
    default_project_id: Option<String>,
    projects: Vec<NativeProject>,
    assignments: BTreeMap<String, String>,
    conversations: Vec<ConversationSummary>,
    #[serde(default)]
    active_conversation_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawActiveResponse {
    #[serde(default)]
    active_conversation_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawReadResponse {
    history: RawHistory,
    summary: ConversationSummary,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawReadPage {
    #[serde(flatten)]
    read: RawReadResponse,
    older_cursor: Option<String>,
    #[serde(default)]
    turn_settings_head: Option<HeadTurnSettings>,
    #[serde(default)]
    cost_complete: bool,
    source_revision: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawPageResponse {
    Unchanged { unchanged: bool },
    Loaded(Box<RawReadPage>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawForkResponse {
    space_id: String,
    #[serde(flatten)]
    read: RawReadResponse,
}

#[derive(Deserialize)]
struct RawSummaryResponse {
    summary: Option<ConversationSummary>,
    archived: bool,
}

#[derive(Default, Debug, Clone, serde::Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CohubResumeBasis {
    pub settled_turn_ids: Vec<String>,
    pub head_sequence: Option<u64>,
    pub accounted_costs: std::collections::BTreeMap<String, u64>,
    pub active_turn_id: Option<String>,
    pub active_turn_status: Option<String>,
    pub space_runtime_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawHistory {
    native_read_state: Option<crate::conversation::NativeReadState>,
    native_id: String,
    title: crate::conversation::ConversationTitle,
    cwd: Option<String>,
    messages: Vec<crate::conversation::Message>,
    #[serde(default)]
    pending_interactions: Vec<crate::conversation::RuntimeInteraction>,
    #[serde(default)]
    executions: crate::conversation::Executions,
    #[serde(default)]
    can_resume: bool,
    #[serde(default)]
    active_turn_status: Option<String>,
    #[serde(default)]
    queued_messages: Vec<QueuedMessage>,
    #[serde(default)]
    archives_pending: bool,
    #[serde(default)]
    resume_basis: CohubResumeBasis,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawModelOption {
    #[serde(default)]
    provider_id: Option<String>,
    id: String,
    name: String,
    #[serde(default)]
    reasoning_efforts: Option<Vec<String>>,
    #[serde(default)]
    is_default: bool,
}

#[derive(Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum RawModelsResponse {
    Available {
        models: Vec<RawModelOption>,
    },
    Unavailable {
        space_runtime_failure: crate::projects::CohubSpaceRuntimeReadFailure,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawEnsureSpaceResponse {
    space_id: String,
}

pub struct CohubHistoryRead {
    pub summary: ConversationSummary,
    pub history: History,
    pub run_state: RunState,
    pub queued_messages: Vec<QueuedMessage>,
    pub resume_basis: CohubResumeBasis,
    pub details_pending: bool,
}

pub(super) fn helper_command(config: &CohubConfig) -> std::process::Command {
    let helper = config
        .execution
        .join_path(&config.resources_directory, "cohub_history.mjs".as_ref());
    let mut command = velune_process::command(&config.node_binary);
    command.arg(&helper);
    command
}

fn run_history_helper<T: serde::de::DeserializeOwned>(
    config: &CohubConfig,
    payload: serde_json::Value,
) -> Result<T> {
    config.validate()?;
    let operation = payload["operation"].as_str().expect("history operation");
    let timeout = match operation {
        "fork" => FORK_TIMEOUT,
        "list" | "read" | "read_page" | "models" => HISTORY_TIMEOUT,
        _ => crate::native::rpc::CONTROL_TIMEOUT,
    };
    let started = Instant::now();
    let budget = crate::probe::ProbeBudget::new(timeout);
    let scope = payload["spaceId"]
        .as_str()
        .map(|space| format!("Space「{}」", space.escape_debug()))
        .or_else(|| {
            payload["nativeId"]
                .as_str()
                .map(|id| match id.split_once('/') {
                    Some((space, session)) => format!(
                        "Space「{}」的会话「{}」",
                        space.escape_debug(),
                        session.escape_debug()
                    ),
                    None => format!("会话「{}」（待查 Space）", id.escape_debug()),
                })
        })
        .unwrap_or_else(|| "账号下的 Space".into());
    let result = (|| {
        let response = if let Some(value) = super::pool::request(config, &payload, &budget)? {
            serde_json::from_value(value)
        } else {
            let input = serde_json::to_vec(&payload)
                .map_err(|error| Error::new(format!("Cohub 历史请求编码失败：{error}")))?;
            let bytes = config.execution.probe_output_with_settings(
                helper_command(config),
                Some(input),
                config.os_home.as_deref(),
                &config.environment_settings,
                &budget,
            )?;
            serde_json::from_slice(&bytes)
        };
        response.map_err(|error| Error::new(format!("Cohub 历史响应格式无效：{error}")))
    })();
    result.map_err(|error| {
        Error::with_code(
            format!(
                "Cohub {scope} {operation}（耗时 {} ms）：{error}",
                started.elapsed().as_millis(),
            ),
            error.code(),
        )
    })
}

pub fn list_projects(
    config: &CohubConfig,
    runtime_id: &str,
    archived: bool,
) -> Result<Retained<ProjectListing>> {
    let mut payload = config.helper_request("list");
    payload["runtimeId"] = serde_json::Value::String(runtime_id.to_owned());
    payload["archived"] = serde_json::Value::Bool(archived);
    let raw: RawListResponse = run_history_helper(config, payload)?;
    Ok(Retained::from_parts(
        ProjectListing {
            cohub_account: raw.cohub_account,
            projects: raw.projects,
            assignments: raw.assignments,
            conversations: raw.conversations,
            default_project_id: raw.default_project_id,
            active_conversation_ids: raw.active_conversation_ids,
        },
        DataRetention::default(),
    ))
}

pub fn list_active_conversations(config: &CohubConfig, runtime_id: &str) -> Result<Vec<String>> {
    let mut payload = config.helper_request("list_active");
    payload["runtimeId"] = serde_json::Value::String(runtime_id.to_owned());
    let raw: RawActiveResponse = run_history_helper(config, payload)?;
    Ok(raw.active_conversation_ids)
}

pub fn read_session(
    config: &CohubConfig,
    runtime_id: &str,
    native_id: &str,
) -> Result<Retained<CohubHistoryRead>> {
    let mut payload = config.helper_request("read");
    payload["runtimeId"] = serde_json::Value::String(runtime_id.to_owned());
    payload["nativeId"] = serde_json::Value::String(native_id.to_owned());
    let raw: RawReadResponse = run_history_helper(config, payload)?;
    Ok(project_read(raw))
}

pub struct CohubHistoryPage {
    pub read: CohubHistoryRead,
    pub older_cursor: Option<String>,
    pub turn_settings_head: Option<HeadTurnSettings>,
    pub cost_complete: bool,
    pub source_revision: Option<String>,
}

pub fn read_session_history_page(
    config: &CohubConfig,
    runtime_id: &str,
    native_id: &str,
    before: Option<&str>,
) -> Result<Option<Retained<CohubHistoryPage>>> {
    match read_session_window(config, runtime_id, native_id, before, false, None)? {
        HistoryPageRead::Loaded(page) => Ok(Some(page)),
        HistoryPageRead::Unavailable | HistoryPageRead::Unchanged => Ok(None),
    }
}

pub fn read_session_window(
    config: &CohubConfig,
    runtime_id: &str,
    native_id: &str,
    before: Option<&str>,
    for_submission: bool,
    known_revision: Option<&str>,
) -> Result<HistoryPageRead<Retained<CohubHistoryPage>>> {
    let mut payload = config.helper_request("read_page");
    payload["runtimeId"] = serde_json::to_value(runtime_id).expect("runtime identity");
    payload["nativeId"] = serde_json::to_value(native_id).expect("session identity");
    payload["before"] = serde_json::to_value(before).expect("page cursor");
    payload["forSubmission"] = serde_json::Value::Bool(for_submission);
    payload["knownRevision"] = serde_json::to_value(known_revision).expect("source revision");
    let raw: Option<RawPageResponse> = run_history_helper(config, payload)?;
    match raw {
        None => Ok(HistoryPageRead::Unavailable),
        Some(RawPageResponse::Unchanged { unchanged: true }) if known_revision.is_some() => {
            Ok(HistoryPageRead::Unchanged)
        }
        Some(RawPageResponse::Unchanged { .. }) => Err(Error::new("Cohub 未返回所请求的历史")),
        Some(RawPageResponse::Loaded(page)) => {
            let RawReadPage {
                read,
                older_cursor,
                turn_settings_head,
                cost_complete,
                source_revision,
            } = *page;
            Ok(HistoryPageRead::Loaded(project_read(read).map(|read| {
                CohubHistoryPage {
                    read,
                    older_cursor,
                    turn_settings_head,
                    cost_complete,
                    source_revision,
                }
            })))
        }
    }
}

pub fn fork_conversation(
    config: &CohubConfig,
    runtime_id: &str,
    native_id: &str,
    turn_id: &str,
    title: &str,
) -> Result<(String, Retained<CohubHistoryRead>)> {
    let mut payload = config.helper_request("fork");
    payload["runtimeId"] = serde_json::Value::String(runtime_id.to_owned());
    payload["nativeId"] = serde_json::Value::String(native_id.to_owned());
    payload["turnId"] = serde_json::Value::String(turn_id.to_owned());
    payload["title"] = serde_json::Value::String(title.to_owned());
    let raw: RawForkResponse = run_history_helper(config, payload)?;
    Ok((raw.space_id, project_read(raw.read)))
}

fn project_read(mut raw: RawReadResponse) -> Retained<CohubHistoryRead> {
    super::failures::normalize_messages(&mut raw.history.messages);
    let history = History {
        native_read_state: raw.history.native_read_state,
        native_id: raw.history.native_id,
        title: raw.history.title,
        cwd: raw.history.cwd,
        messages: raw.history.messages,
        pending_interactions: raw.history.pending_interactions,
        executions: raw.history.executions,
        can_resume: raw.history.can_resume,
        native_turns: Vec::new(),
        legacy_codex: false,
    };
    Retained::from_parts(
        CohubHistoryRead {
            summary: raw.summary,
            history,
            run_state: match raw.history.active_turn_status.as_deref() {
                Some("abort_requested") => RunState::Stopping,
                Some("running" | "queued") => RunState::Running,
                _ => RunState::Idle,
            },
            queued_messages: raw.history.queued_messages,
            resume_basis: raw.history.resume_basis,
            details_pending: raw.history.archives_pending,
        },
        DataRetention::default(),
    )
}

pub fn read_summary(
    config: &CohubConfig,
    runtime_id: &str,
    native_id: &str,
) -> Result<Option<Retained<(ConversationSummary, bool)>>> {
    let mut payload = config.helper_request("summary");
    payload["runtimeId"] = serde_json::Value::String(runtime_id.to_owned());
    payload["nativeId"] = serde_json::Value::String(native_id.to_owned());
    let raw: RawSummaryResponse = run_history_helper(config, payload)?;
    Ok(raw
        .summary
        .map(|summary| Retained::from_parts((summary, raw.archived), DataRetention::default())))
}

pub fn list_models(
    config: &CohubConfig,
    space_id: Option<&str>,
    harness_registration: Option<(&str, &str)>,
) -> Result<Vec<ModelOption>> {
    let mut payload = config.helper_request("models");
    if let Some(space_id) = space_id {
        payload["spaceId"] = serde_json::Value::String(space_id.to_owned());
    }
    if let Some((harness, registration)) = harness_registration {
        payload["harness"] = serde_json::Value::String(harness.to_owned());
        payload["runtimeId"] = serde_json::Value::String(registration.to_owned());
    }
    let models = match run_history_helper(config, payload)? {
        RawModelsResponse::Available { models } => models,
        RawModelsResponse::Unavailable {
            space_runtime_failure,
        } => {
            return Err(Error::with_code(
                space_runtime_failure.message(),
                space_runtime_failure.code(),
            ));
        }
    };
    Ok(models
        .into_iter()
        .map(|entry| ModelOption {
            model: crate::native::RuntimeModel {
                provider_id: entry.provider_id,
                id: entry.id,
                name: entry.name,
            },
            reasoning_efforts: entry.reasoning_efforts,
            is_default: entry.is_default,
        })
        .collect())
}

pub fn rename_session(config: &CohubConfig, native_id: &str, title: &str) -> Result<()> {
    let mut payload = config.helper_request("rename");
    payload["nativeId"] = serde_json::Value::String(native_id.to_owned());
    payload["title"] = serde_json::Value::String(title.to_owned());
    let _: serde_json::Value = run_history_helper(config, payload)?;
    Ok(())
}

pub fn set_archived(config: &CohubConfig, native_id: &str, archived: bool) -> Result<()> {
    let mut payload = config.helper_request(if archived { "archive" } else { "unarchive" });
    payload["nativeId"] = serde_json::Value::String(native_id.to_owned());
    let _: serde_json::Value = run_history_helper(config, payload)?;
    Ok(())
}

pub fn ensure_home_space(config: &CohubConfig) -> Result<String> {
    let payload = config.helper_request("ensure_home_space");
    let raw: RawEnsureSpaceResponse = run_history_helper(config, payload)?;
    Ok(raw.space_id)
}
