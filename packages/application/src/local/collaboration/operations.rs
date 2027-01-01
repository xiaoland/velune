use super::*;
use crate::ListedConversation;
use crate::conversation::{
    ConversationSnapshot, ConversationSummary, ExecutionKind, InteractionAnswer, InteractionKind,
    InteractionQuestion, Message, MessageBlock, RuntimeInteraction, RuntimeInteractionReply,
};
use crate::local::session::Session;
use serde::Serialize;
use sha2::{Digest, Sha256};
use velune_mcp::{self as api, Code, Error, Object, Reference, Request, Result, Scope, View};

use ledger::{Admission, Fact, Ledger, Turn};
use velune_mcp::SessionAction as Action;

mod library;
mod resumes;
pub(super) mod tracking;
pub(super) use resumes::ResumeRead;
pub(super) use tracking::Tracking;
mod management;
pub(crate) use management::{McpMutation, McpMutationPlan, McpMutationReceipt};

pub struct McpCaller {
    pub principal: String,
    pub scope: Scope,
    context: CallerContext,
}

enum CallerContext {
    Remote,
    Peer,
    Session(Caller),
    External { namespace: String },
}

impl McpCaller {
    pub fn remote(principal: String, scope: Scope) -> Self {
        Self {
            principal,
            scope,
            context: CallerContext::Remote,
        }
    }

    pub(crate) fn peer(peer: &str, caller: &str) -> Self {
        Self {
            principal: format!("peer:{peer}:{caller}"),
            scope: Scope::Device,
            context: CallerContext::Peer,
        }
    }

    pub(crate) fn can_route(&self) -> bool {
        matches!(
            self.context,
            CallerContext::Session(_) | CallerContext::External { .. }
        )
    }

    pub(super) fn agent(id: &str, namespace: String) -> Self {
        Self {
            principal: format!("agent:{id}"),
            scope: Scope::Device,
            context: CallerContext::External { namespace },
        }
    }

    pub(crate) fn external() -> Self {
        Self {
            principal: "local:stdio".into(),
            scope: Scope::Device,
            context: CallerContext::External {
                namespace: velune_agent_runtime::execution::ExecutionTarget::Local
                    .target_identity_key(),
            },
        }
    }

    pub(crate) fn authorize_request(&self, request: &Request) -> Result<()> {
        let access = if self.is_remote() {
            request.remote_access()?
        } else {
            request.access()
        };
        self.scope
            .permits_request(access)
            .then_some(())
            .ok_or_else(unauthorized)
    }

    pub(super) fn local(caller: Caller) -> Self {
        Self {
            principal: format!("local:{}", caller.conversation_id),
            scope: Scope::Device,
            context: CallerContext::Session(caller),
        }
    }

    fn is_remote(&self) -> bool {
        matches!(self.context, CallerContext::Remote)
    }

    fn local_session(&self) -> Option<&Caller> {
        match &self.context {
            CallerContext::Session(session) => Some(session),
            _ => None,
        }
    }

    pub(super) fn namespace(&self) -> Option<&str> {
        match &self.context {
            CallerContext::Remote | CallerContext::Peer => None,
            CallerContext::Session(session) => session.namespace.as_deref(),
            CallerContext::External { namespace } => Some(namespace),
        }
    }

    fn permits(&self, id: &str, action: Action) -> bool {
        self.scope.permits_session(id, action)
    }

    fn authorize(&self, id: &str, action: Action) -> Result<()> {
        self.permits(id, action)
            .then_some(())
            .ok_or_else(unauthorized)
    }

    fn device_scope(&self) -> Result<()> {
        self.scope
            .permits_device_sessions()
            .then_some(())
            .ok_or_else(unauthorized)
    }
}

pub(in crate::local) struct BoundTurn {
    id: String,
    previous_activity: Option<String>,
    activity: Option<String>,
    interactions: std::collections::BTreeSet<String>,
    awaiting_acceptance: bool,
    resume_target: Option<Vec<u8>>,
}

fn unauthorized() -> Error {
    Error::new(Code::Unauthorized, "调用方没有此会话或动作的权限")
}
fn missing() -> Error {
    Error::new(Code::NotFound, "没有这个会话")
}
fn invalid(message: &str) -> Error {
    Error::new(Code::InvalidArgument, message)
}
fn unsupported() -> Error {
    Error::new(Code::Unsupported, "此版本不支持该对象或视图")
}
fn busy() -> Error {
    Error::new(Code::Busy, "会话正在执行或有待处理交互")
}
fn closed(reason: &str) -> Error {
    Error::new(Code::Closed, "原轮次或交互已关闭").with_details(json!({"reason": reason}))
}

pub(crate) fn failure(error: RuntimeError) -> Error {
    let mut result = diagnostic(crate::Failure::from(&error));
    if let RuntimeError::RateLimited { reset_unix_ms, .. } = error {
        result.details.get_or_insert_with(|| json!({}))["rate_limit_reset_unix_ms"] =
            json!(reset_unix_ms);
    }
    result
}

/// Use the public failure contract. In-process diagnostics and backtraces stay local.
pub(crate) fn diagnostic(failure: crate::Failure) -> Error {
    use crate::FailureClass as Class;
    let code = match (
        failure.class(),
        failure.phase.as_str(),
        failure.code.as_str(),
    ) {
        (Class::OutcomeUnknown, _, _) => Code::OutcomeUnknown,
        (_, _, "edit_history_changed") => Code::RevisionConflict,
        (Class::NotFound, _, _) => Code::NotFound,
        (Class::Busy, _, _) => Code::Busy,
        (Class::Closed, _, _) | (_, _, "stale_interaction") => Code::Closed,
        (Class::Stale, _, _) if failure.current_revision.is_some() => Code::RevisionConflict,
        (Class::Stale, _, _) => Code::Busy,
        (Class::RejectedInput, _, _) | (_, "application", "invalid") => Code::InvalidArgument,
        (Class::Unsupported, _, _) => Code::Unsupported,
        _ => Code::Unavailable,
    };
    let message = if code == Code::OutcomeUnknown {
        format!("请求可能已受理，结果未确认。{}", failure.message)
    } else {
        failure.message.clone()
    };
    Error::new(code, message).with_details(json!({"cause":failure}))
}

fn digest(value: &impl Serialize) -> Result<[u8; 32]> {
    let bytes = serde_json::to_vec(value).map_err(|_| invalid("无法编码请求"))?;
    Ok(Sha256::digest(bytes).into())
}

fn receipt_keys(key: Option<&str>, token: Option<&str>) -> Result<Vec<String>> {
    Ok(key
        .map(|key| ledger::key("key", key))
        .transpose()?
        .into_iter()
        .chain(token.map(|token| ledger::key("token", token)).transpose()?)
        .collect::<Vec<_>>())
}

fn reference(device: &str, object: Object) -> String {
    Reference::new(device, object).to_string()
}

fn conversation_ref(device: &str, id: &str) -> String {
    reference(device, Object::Conversation(id.into()))
}

fn turn_ref(device: &str, id: &str, turn: &str) -> String {
    reference(
        device,
        Object::Turn {
            conversation: id.into(),
            turn: turn.into(),
        },
    )
}

pub(crate) fn target_on(device: &str, raw: &str) -> Result<Object> {
    match raw.parse::<Reference>()? {
        Reference::Device {
            device: target,
            object,
        } if target == device => Ok(object),
        Reference::Device { .. } => Err(Error::new(Code::NotFound, "该引用属于其他设备")),
        Reference::Inbox | Reference::Connection => Err(invalid("此请求需要设备对象引用")),
    }
}

pub(super) fn page(values: Vec<Value>, cursor: Option<&str>, limit: Option<usize>) -> Result {
    let limit = api::page_limit(limit)?;
    let revision = digest(&values)?
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let offset = match cursor {
        None => 0,
        Some(cursor) => {
            let (expected, offset) = cursor.split_once(':').ok_or_else(|| invalid("无效游标"))?;
            if expected != revision {
                return Err(Error::new(
                    Code::RevisionConflict,
                    "查询结果已变化，请重新读取第一页",
                ));
            }
            offset.parse::<usize>().map_err(|_| invalid("无效游标"))?
        }
    };
    if offset > values.len() {
        return Err(invalid("游标超出范围"));
    }
    let next = (offset + limit < values.len()).then(|| format!("{revision}:{}", offset + limit));
    let items: Vec<_> = values.into_iter().skip(offset).take(limit).collect();
    Ok(json!({"items": items, "next_cursor": next, "revision": revision}))
}

mod controls;
mod discovery;
mod environments;
mod follow_up;
mod history;
mod read;
mod send;
mod submission;
mod watches;

impl CoreRuntime {
    fn collaboration_model(
        &mut self,
        runtime_id: &str,
        named: &str,
    ) -> Result<crate::ModelSelection> {
        let (models, _catalog_retention) = self
            .runtime_models(runtime_id.to_owned())
            .map_err(failure)?
            .into_parts();
        self.match_mcp_model(runtime_id, named, &models)
    }

    fn match_mcp_model(
        &self,
        runtime_id: &str,
        named: &str,
        models: &[crate::RuntimeModel],
    ) -> Result<crate::ModelSelection> {
        let gateway = self
            .resolve_runtime_address(runtime_id)
            .configured_instance()
            .ok()
            .and_then(|runtime| self.gateways.iter().find(|g| g.id == runtime.gateway_id));
        // Labels are presentation only. Stable managed IDs take precedence over short names.
        if let Some(model) = models.iter().find(|m| {
            matches!(&m.selection,
            crate::ModelSelection::Managed { model_record_key } if model_record_key == named)
        }) {
            return Ok(model.selection.clone());
        }
        let matches = models
            .iter()
            .filter(|model| match &model.selection {
                crate::ModelSelection::Native { model_id, .. } => model_id == named,
                crate::ModelSelection::Managed { model_record_key } => gateway
                    .and_then(|g| g.route(model_record_key))
                    .is_some_and(|route| {
                        route.name == named && velune_gateway::ModelRoute::valid_id(named)
                    }),
            })
            .map(|model| &model.selection)
            .collect::<Vec<_>>();
        let Some(selected) = matches.first() else {
            let candidates = models
                .iter()
                .take(20)
                .map(|model| model.selection.catalog_id())
                .collect::<Vec<_>>();
            return Err(invalid(
                "此代理没有该模型或路由。用 velune_read 读取代理的 effective 视图查看 models。",
            )
            .with_details(json!({"candidates":candidates, "total":models.len()})));
        };
        if matches.iter().any(|other| other != selected) {
            let candidates = matches
                .iter()
                .map(|model| model.catalog_id())
                .collect::<BTreeSet<_>>();
            return Err(
                Error::new(Code::Ambiguous, "名称对应多个模型或路由，请使用记录 ID。")
                    .with_details(json!({"candidates":candidates})),
            );
        }
        Ok((*selected).clone())
    }

    fn ledger(&self) -> &Ledger {
        self.collaboration
            .ledger
            .as_ref()
            .expect("MCP ledger opened")
    }

    fn open_mcp_ledger(&mut self) -> Result<()> {
        if self.collaboration.ledger.is_none() {
            let ledger = Ledger::open(&self.options.home_directory)?;
            if let Some(device) = &self.collaboration.device_id {
                ledger.set_device_id(device)?;
            }
            self.collaboration.ledger = Some(ledger);
        }
        Ok(())
    }

    pub(crate) fn bind_mcp_device(&mut self, device: String) {
        if let Err(error) = self.bind_projects(&device) {
            tracing::warn!(target: "velune_application", event = "project_library_identity_save_failed", detail = %error);
        }
        self.collaboration.device_id = Some(device);
    }

    pub(crate) fn mcp_device(&mut self) -> Result<String> {
        self.open_mcp_ledger()?;
        let device = match &self.collaboration.device_id {
            Some(id) => id.clone(),
            None => {
                let id = self.ledger().device_id()?;
                self.collaboration.device_id = Some(id.clone());
                id
            }
        };
        Ok(device)
    }

    pub(crate) fn run_mcp(
        &mut self,
        caller: McpCaller,
        request: Request,
        revision: Option<u64>,
        remote: Option<&dyn crate::RemoteConfigBridge>,
    ) -> Result {
        self.run_mcp_with_history(caller, request, revision, remote, None)
    }

    fn run_mcp_with_history(
        &mut self,
        caller: McpCaller,
        request: Request,
        revision: Option<u64>,
        remote: Option<&dyn crate::RemoteConfigBridge>,
        history: Option<&ConversationSnapshot>,
    ) -> Result {
        caller.authorize_request(&request)?;
        let device = self.mcp_device()?;
        if request.device()?.is_some_and(|id| id != device) {
            return Err(Error::new(Code::NotFound, "该引用属于其他设备"));
        }
        let home = self.session.key;
        let result = match request {
            Request::Find(find) => self.mcp_find(&caller, &device, find, revision, remote),
            Request::Read(read) => self.mcp_read(&caller, &device, read, revision, remote, history),
            Request::Submit(_) => Err(unsupported()),
            Request::Answer(answer) => self.mcp_answer(&caller, &device, answer),
            Request::Watch(watch) => self.mcp_watch(&caller, &device, watch),
            Request::Stop(stop) => self.mcp_stop(&caller, &device, stop),
            Request::Conversation(operation) => self.mcp_conversation(&caller, &device, operation),
            Request::Schedule(operation) => self.mcp_schedule(&caller, &device, operation),
            Request::Attach(upload) => self.mcp_attach(&caller, &device, upload, None),
            Request::AttachFile { upload, file_id } => {
                self.mcp_attach(&caller, &device, upload, Some(file_id))
            }
            Request::AttachmentReceipt(receipt) => {
                self.mcp_attachment_receipt(&caller, &device, receipt)
            }
            Request::Library(request) => self.mcp_library(&caller, &device, request.operation),
            Request::Discover(_) | Request::Configure(_) => Err(unsupported()),
        };
        self.focus_key(home);
        result
    }
}

enum SubmissionRead {
    History(Box<conversation_history::ConversationHistoryRequest>),
    Models(Box<model_selection::RuntimeCatalogRead>),
}

enum SubmissionData {
    History(Box<conversation_history::LoadedConversationHistory>),
    Models(Box<model_selection::LoadedRuntimeCatalog>),
}

pub(super) struct McpSubmissionRead {
    worker: crate::local::owner_events::Background<SubmissionData>,
    caller: McpCaller,
    reply: Reply,
    device: String,
    submit: api::Submit,
    keys: Vec<String>,
}

enum SubmissionDispatch {
    Settled(Result),
    Reading {
        request: SubmissionRead,
        device: String,
        submit: api::Submit,
        keys: Vec<String>,
    },
    Pending {
        ticket: execution_workers::ExecutionTicket,
        submission: McpSubmission,
        keys: Vec<String>,
    },
}

pub(super) struct McpSubmission {
    conversation: String,
    turn: String,
    created: bool,
    accepted: Value,
}

pub(super) enum Control {
    Resume(McpSubmission),
    Steer {
        turn_ref: String,
        principal: String,
        keys: Vec<String>,
        reply: Reply,
    },
    Submit {
        submission: McpSubmission,
        principal: String,
        keys: Vec<String>,
        reply: Reply,
    },
    Edit {
        receipt: McpMutationReceipt,
        target: Option<String>,
        reply: Reply,
    },
    Answer {
        turn: String,
        interaction: String,
    },
    Stop {
        turn: String,
    },
}

fn activity_messages(view: &ConversationSnapshot) -> Vec<String> {
    view.executions
        .current
        .as_ref()
        .and_then(|activity| {
            view.executions
                .records
                .iter()
                .find(|record| record.id == activity.execution_id)
        })
        .map(|record| record.message_ids.clone())
        .unwrap_or_default()
}

fn wake_idle(session: &Session) -> bool {
    !session.executing()
        && !session.has_pending_execution()
        && session.send_queue.is_empty()
        && session.projected().is_some_and(|view| {
            view.actions.can_send
                && view.pending_interactions.is_empty()
                && !matches!(
                    view.run_state,
                    RunState::Running | RunState::Stopping | RunState::Elsewhere
                )
        })
}

fn pending<'a>(session: &'a Session, id: &str) -> Option<&'a RuntimeInteraction> {
    session
        .projected()?
        .pending_interactions
        .iter()
        .find(|interaction| interaction.id == id)
}

fn delegated_questions<'a>(
    session: &Session,
    item: &'a RuntimeInteraction,
) -> Option<&'a [InteractionQuestion]> {
    let InteractionKind::UserInput { questions } = &item.kind else {
        return None;
    };
    if questions.is_empty()
        || questions.iter().any(|q| {
            q.secret
                || q.id.is_empty()
                || q.options
                    .iter()
                    .any(|option| option.approval_kind.is_some())
        })
    {
        return None;
    }
    match &session.active_state {
        ActiveState::Native(native) if native.is_delegated_question(&item.id) => Some(questions),
        ActiveState::Pi(pi) if pi.is_delegated_question(&item.id) => Some(questions),
        _ => None,
    }
}

fn interaction_fact(
    caller: &McpCaller,
    device: &str,
    record: &Turn,
    session: &Session,
    turn: &str,
    item: &RuntimeInteraction,
) -> Value {
    let questions = delegated_questions(session, item);
    let allowed = record.principal == caller.principal;
    json!({
        "ref": reference(device, Object::Interaction {
            conversation: record.conversation.clone(), turn: turn.into(), interaction: item.id.clone(),
        }),
        "interaction_id": item.id,
        "turn_ref": turn_ref(device, &record.conversation, turn),
        "state": "pending",
        "recipient": if questions.is_some() { "initiator" } else { "human" },
        "questions": if allowed { questions } else { None },
    })
}

fn validate_answers(
    questions: &[InteractionQuestion],
    values: &BTreeMap<String, Vec<String>>,
) -> Result<Vec<InteractionAnswer>> {
    if values.len() != questions.len() || questions.iter().any(|q| !values.contains_key(&q.id)) {
        return Err(invalid("答案须覆盖原生问题字段"));
    }
    questions
        .iter()
        .map(|question| {
            let values = &values[&question.id];
            if values.is_empty()
                || (!question.multiple && values.len() != 1)
                || values.len() > 100
                || values.iter().any(|value| {
                    value.len() > 32 * 1024
                        || (!question.allow_other
                            && !question.options.is_empty()
                            && !question.options.iter().any(|option| &option.id == value))
                })
            {
                return Err(invalid("答案不符合原生字段的选项或数量限制"));
            }
            Ok(InteractionAnswer {
                question_id: question.id.clone(),
                values: values.clone(),
            })
        })
        .collect()
}

fn message_fact(device: &str, id: &str, message: &Message) -> Value {
    let mut text = String::new();
    let mut truncated = false;
    for block in &message.blocks {
        let body = match block {
            MessageBlock::Text { text }
            | MessageBlock::RuntimeFailure { detail: text, .. }
            | MessageBlock::Notice { text }
            | MessageBlock::ContextCompaction { text } => text.as_str(),
            MessageBlock::Tool { title, .. } => title,
            MessageBlock::Image { .. } => "[图片]",
            _ => continue,
        };
        let remaining = (16 * 1024_usize).saturating_sub(text.len());
        let end = body.floor_char_boundary(body.len().min(remaining));
        text.push_str(&body[..end]);
        if end < body.len() || text.len() >= 16 * 1024 {
            truncated = true;
            break;
        }
        text.push('\n');
    }
    json!({
        "ref": reference(device, Object::Message { conversation: id.into(), message: message.id.clone() }),
        "message_id": message.id, "role": message.role, "text": text,
        "truncated": truncated, "completed": message.completed, "timestamp_unix_ms": message.timestamp_unix_ms,
    })
}
