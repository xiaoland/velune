use super::{Envelope, Inbox, Operation, Origin, TrackTarget, ledger};
mod environments;
mod tracking;
use super::operations::Tracking;
use crate::Error;
use axum::{
    Router,
    extract::{Request, State},
    http::StatusCode,
    middleware::{self, Next},
    response::Response,
};
use rmcp::model::{
    CancelTaskParams, CustomRequest, CustomResult, GetTaskParams, GetTaskResult,
    TASKS_EXTENSION_ID, UpdateTaskParams,
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, ListResourceTemplatesResult, ListResourcesResult,
        ListToolsResult, PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse,
        ServerConfig, Tool,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
    },
};
use serde_json::{Value, json};
use std::{net::TcpListener, sync::Arc, thread::JoinHandle, time::Duration};
use tokio::sync::watch;
use tracking::{EVENTS, protocol_error};
use velune_mcp::recording::Recorder;
use velune_mcp::{Code, Request as McpRequest, Result as McpResult, server};

pub(super) struct Server {
    endpoint: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub(super) fn start(
        inbox: Arc<Inbox>,
        events: watch::Receiver<()>,
        recorder: Recorder,
    ) -> Result<Self, Error> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let endpoint = format!("http://{}/mcp", listener.local_addr()?);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let listener = {
            let _entered = runtime.enter();
            tokio::net::TcpListener::from_std(listener)?
        };
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let thread = std::thread::Builder::new()
            .name("velune-collaboration-mcp".into())
            .spawn(move || {
                let outcome = {
                    let _dispatch = tracing::dispatcher::set_default(&tracing::Dispatch::none());
                    runtime.block_on(async move {
                        let config = StreamableHttpServerConfig::default()
                            .with_legacy_session_mode(false)
                            .with_json_response(true)
                            .with_max_request_body_bytes(
                                velune_mcp::MAX_ATTACHMENT_BASE64 + 256 * 1024,
                            )
                            .enforce_origin_validation();
                        let cancel = config.cancellation_token.clone();
                        let service = StreamableHttpService::new(
                            {
                                let inbox = inbox.clone();
                                move || {
                                    Ok(Handler {
                                        ingress: Ingress::Session,
                                        events: events.clone(),
                                        recorder: recorder.clone(),
                                        inbox: inbox.clone(),
                                    })
                                }
                            },
                            Arc::new(NeverSessionManager::default()),
                            config,
                        );
                        let router = Router::new()
                            .nest_service("/mcp", service)
                            .layer(middleware::from_fn_with_state(inbox, authenticate));
                        let server = axum::serve(listener, router);
                        let outcome = tokio::select! {
                            result = server => result,
                            _ = stopped => Ok(()),
                        };
                        cancel.cancel();
                        outcome
                    })
                };
                if outcome.is_err() {
                    tracing::warn!("collaboration MCP listener stopped");
                }
                runtime.shutdown_timeout(Duration::from_secs(1));
            })?;
        Ok(Self {
            endpoint,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    pub(super) fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone)]
struct Caller(String);

async fn authenticate(
    State(inbox): State<Arc<Inbox>>,
    mut request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let ticket = request
        .headers()
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|ticket| inbox.admits(ticket))
        .ok_or(StatusCode::UNAUTHORIZED)?
        .to_owned();
    request.extensions_mut().insert(Caller(ticket));
    Ok(next.run(request).await)
}

#[derive(Clone, Copy)]
enum Ingress {
    Session,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Stdio,
}

#[derive(Clone)]
pub(crate) struct Handler {
    ingress: Ingress,
    events: watch::Receiver<()>,
    recorder: Recorder,
    inbox: Arc<Inbox>,
}

impl Handler {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn stdio(
        inbox: Arc<Inbox>,
        events: watch::Receiver<()>,
        recorder: Recorder,
    ) -> Self {
        Self {
            ingress: Ingress::Stdio,
            inbox,
            events,
            recorder,
        }
    }

    fn origin(&self, context: &RequestContext<RoleServer>) -> McpResult<Origin> {
        match self.ingress {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Ingress::Stdio => Ok(Origin::Stdio),
            Ingress::Session => context
                .extensions
                .get::<axum::http::request::Parts>()
                .and_then(|parts| parts.extensions.get::<Caller>())
                .map(|caller| caller.0.as_str())
                .filter(|ticket| self.inbox.admits(ticket))
                .map(|ticket| Origin::Session(ticket.into()))
                .ok_or_else(|| velune_mcp::Error::new(Code::Unauthorized, "调用方未授权")),
        }
    }

    async fn track(
        &self,
        request: server::local::Track,
        context: &RequestContext<RoleServer>,
    ) -> McpResult {
        use velune_mcp::{Error, Reference};
        let seconds = request.max_wait_secs.unwrap_or(30);
        use server::local::TrackBy;
        let turns = Arc::new(match request.by {
            TrackBy::Turns(refs) => {
                let mut turns = Vec::new();
                for raw in refs {
                    let reference = raw.parse::<Reference>()?;
                    if request
                        .device
                        .as_deref()
                        .is_some_and(|d| reference.device() != Some(d))
                    {
                        return Err(Error::new(
                            Code::InvalidArgument,
                            "device 与 turn_refs 指向不同设备",
                        ));
                    }
                    if turns.contains(&reference) {
                        return Err(Error::new(
                            Code::InvalidArgument,
                            "turn_refs 中有重复的轮次",
                        ));
                    }
                    turns.push(reference);
                }
                TrackTarget::Turns(turns)
            }
            TrackBy::Key(key) => TrackTarget::Key {
                device: request.device,
                key: ledger::key("key", &key)?,
            },
        });
        // Subscribe before reading so a completion concurrent with the first snapshot is never lost.
        let mut events = self.events.clone();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
        loop {
            events.borrow_and_update();
            let (mut snapshot, remote) = self.track_snapshot(&turns, context).await?;
            if snapshot["ready"]
                .as_array()
                .is_some_and(|items| !items.is_empty())
            {
                snapshot["timed_out"] = json!(false);
                return Ok(snapshot);
            }
            if seconds == 0 || tokio::time::Instant::now() >= deadline {
                snapshot["timed_out"] = json!(true);
                return Ok(snapshot);
            }
            // Refresh even on timeout. Text and queue positions may have changed without an event.
            // Other devices publish changes on their own host.
            let wake = if remote {
                deadline.min(tokio::time::Instant::now() + Duration::from_secs(1))
            } else {
                deadline
            };
            if let Ok(Err(_)) = tokio::time::timeout_at(wake, events.changed()).await {
                return Err(Error::new(Code::Unavailable, "Velune 宿主已关闭"));
            }
        }
    }

    async fn track_snapshot(
        &self,
        target: &Arc<TrackTarget>,
        context: &RequestContext<RoleServer>,
    ) -> McpResult<(Value, bool)> {
        let mut groups = Vec::new();
        match target.as_ref() {
            TrackTarget::Key { .. } => groups.push(target.clone()),
            TrackTarget::Turns(turns) => {
                let mut by_device = std::collections::BTreeMap::new();
                for turn in turns {
                    by_device
                        .entry(turn.device())
                        .or_insert_with(Vec::new)
                        .push(turn.clone());
                }
                groups.extend(
                    by_device
                        .into_values()
                        .map(|v| Arc::new(TrackTarget::Turns(v))),
                );
            }
        }
        let mut remote = false;
        let mut facts = Vec::new();
        let mut ready = Vec::new();
        for group in groups {
            let mut value = self.post(Operation::Track(group), context).await?;
            remote |= value["poll"] == true;
            if let Some(items) = value["turns"].as_array_mut() {
                facts.append(items);
            }
            if let Some(items) = value["ready"].as_array_mut() {
                ready.append(items);
            }
        }
        if let TrackTarget::Turns(requested) = target.as_ref() {
            let order = requested
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>();
            facts.sort_by_key(|fact| order.iter().position(|r| fact["ref"] == *r));
            ready.sort_by_key(|item| order.iter().position(|r| item == r));
        }
        Ok((json!({"ready":ready,"turns":facts}), remote))
    }

    fn enqueue(
        &self,
        operation: Operation,
        context: &RequestContext<RoleServer>,
    ) -> McpResult<tokio::sync::oneshot::Receiver<McpResult>> {
        let origin = self.origin(context)?;
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.inbox.post(Envelope {
            origin,
            operation,
            reply,
        })?;
        Ok(answer)
    }

    async fn post(&self, operation: Operation, context: &RequestContext<RoleServer>) -> McpResult {
        let answer = self.enqueue(operation, context)?;
        tokio::time::timeout(Duration::from_secs(60), answer)
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or_else(|| {
                velune_mcp::Error::new(Code::OutcomeUnknown, "Velune 未在期限内返回请求结果")
            })?
    }
}

impl server::Backend for Handler {
    fn router(&self) -> &'static server::ToolRouter<Self> {
        static ROUTES: std::sync::LazyLock<server::ToolRouter<Handler>> =
            std::sync::LazyLock::new(server::local::routes);
        &ROUTES
    }
    fn entry(&self) -> &'static str {
        match self.ingress {
            Ingress::Session => "session",
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Ingress::Stdio => "stdio",
        }
    }
    fn recorder(&self) -> Option<&Recorder> {
        Some(&self.recorder)
    }
    fn authorize(&self, context: &RequestContext<RoleServer>) -> McpResult<()> {
        self.origin(context).map(|_| ())
    }
    async fn extension(
        &self,
        op: server::Extension,
        call: &server::ToolCallContext<'_, Self>,
    ) -> server::Dispatch {
        use server::{Dispatch, Extension};
        let context = &call.request_context;
        Dispatch::Standard(match op {
            Extension::Environments(query) => self.find_environments(query, context).await,
            Extension::Track(track) => return self.negotiated_track(track, call, context).await,
            Extension::Turns(turns) => self.post(Operation::Turns(turns), context).await,
            Extension::FollowUp(message) => self.post(Operation::FollowUp(message), context).await,
            Extension::Instructions => {
                return Dispatch::Raw(Ok(json!({"instructions":include_str!("xurl.md")})));
            }
            Extension::ChatGpt(_) => return Dispatch::Unknown,
        })
    }
    async fn execute(
        &self,
        request: McpRequest,
        context: &RequestContext<RoleServer>,
    ) -> McpResult {
        self.post(Operation::Core(Box::new(request)), context).await
    }
}

impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        let mut config = server::config();
        let extensions = config.capabilities.extensions.get_or_insert_default();
        for name in [EVENTS, TASKS_EXTENSION_ID] {
            extensions.insert(name.into(), Default::default());
        }
        config.with_instructions(server::instructions(
            "用 velune_submit 派工，velune_track 等待或按原幂等键找回，velune_read 查看结果或 velune://me/inbox。仅需主动通知时用 velune_watch。协商 Tasks 后可用 background=true 跟踪单轮。取消跟踪不停止执行。velune_answer 处理业务问题，权限审批由用户处理。"
        ))
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: server::Backend::router(self).list_all(),
            ..Default::default()
        })
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        server::Backend::router(self).get(name).cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        server::call(self, request, context).await
    }

    async fn get_task(
        &self,
        request: GetTaskParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetTaskResult, ErrorData> {
        self.task_status(request.task_id, &context).await
    }

    async fn update_task(
        &self,
        request: UpdateTaskParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        if !tracking::forms(&context) {
            return Err(ErrorData::invalid_params("客户端未声明表单能力", None));
        }
        self.post(
            Operation::Tracking(Tracking::Answer {
                id: request.task_id,
                reference: None,
                responses: request.input_responses,
            }),
            &context,
        )
        .await
        .map(|_| ())
        .map_err(protocol_error)
    }

    async fn cancel_task(
        &self,
        request: CancelTaskParams,
        context: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        self.post(
            Operation::Tracking(Tracking::Cancel(request.task_id)),
            &context,
        )
        .await
        .map(|_| ())
        .map_err(protocol_error)
    }

    async fn on_custom_request(
        &self,
        request: CustomRequest,
        context: RequestContext<RoleServer>,
    ) -> Result<CustomResult, ErrorData> {
        self.poll_events(request, &context).await
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        server::read(self, request, &context).await
    }

    async fn list_resources(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(server::resources())
    }

    async fn list_resource_templates(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        Ok(server::templates())
    }
}
