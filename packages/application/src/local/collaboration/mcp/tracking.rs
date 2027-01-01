use super::*;
use rmcp::model::{CreateTaskResult, InputRequiredResult, ProtocolVersion};
use velune_mcp::{Error, Reference};

pub(super) const EVENTS: &str = "io.modelcontextprotocol/events";
const CHANGED: &str = "velune.turn.changed";

pub(super) fn protocol_error(e: Error) -> ErrorData {
    let data = Some(json!({"error": &e}));
    match e.code {
        Code::InvalidArgument | Code::NotFound | Code::AlreadyAnswered | Code::Closed => {
            ErrorData::invalid_params(e.message, data)
        }
        _ => ErrorData::internal_error(e.message, data),
    }
}

fn modern(context: &RequestContext<RoleServer>) -> bool {
    context
        .protocol_version()
        .is_some_and(|version| version.as_str() >= ProtocolVersion::V_2026_07_28.as_str())
}

pub(super) fn forms(context: &RequestContext<RoleServer>) -> bool {
    modern(context)
        && context
            .client_capabilities()
            .and_then(|caps| caps.elicitation)
            .is_some_and(|e| e.form.is_some() || e.url.is_none())
}

impl Handler {
    pub(super) async fn negotiated_track(
        &self,
        track: server::local::Track,
        request: &server::ToolCallContext<'_, Handler>,
        context: &RequestContext<RoleServer>,
    ) -> server::Dispatch {
        match self.track_response(track, request, context).await {
            Ok(dispatch) => dispatch,
            Err(e) => server::Dispatch::Standard(Err(e)),
        }
    }

    async fn track_response(
        &self,
        track: server::local::Track,
        request: &server::ToolCallContext<'_, Handler>,
        context: &RequestContext<RoleServer>,
    ) -> McpResult<server::Dispatch> {
        let one = match &track.by {
            server::local::TrackBy::Turns(turns) if turns.len() == 1 => Some(turns[0].clone()),
            _ => None,
        };
        if let (Some(turn), Some(device)) = (&one, &track.device)
            && turn.parse::<Reference>()?.device() != Some(device.as_str())
        {
            return Err(Error::new(
                Code::InvalidArgument,
                "device 与 turn_refs 指向不同设备",
            ));
        }
        let forms = forms(context);
        let invalid = || {
            Error::new(
                Code::InvalidArgument,
                "表单续答需要原轮次、requestState 和 inputResponses",
            )
        };
        let answering = request.request_state.is_some() || request.input_responses.is_some();
        if track.background && answering {
            return Err(Error::new(
                Code::InvalidArgument,
                "后台跟踪只接受单个轮次引用，不能同时指定等待时间或表单答复",
            ));
        }
        if answering {
            if !forms || one.is_none() {
                return Err(invalid());
            }
            let op = Tracking::Answer {
                id: request.request_state.clone().ok_or_else(invalid)?,
                reference: one.clone(),
                responses: request.input_responses.clone().ok_or_else(invalid)?,
            };
            self.post(Operation::Tracking(op), context).await?;
        } else if track.max_wait_secs == Some(0) {
            // An explicit poll asks for the current snapshot even on clients
            // that negotiate background tasks and interactive forms.
            return Ok(server::Dispatch::Standard(self.track(track, context).await));
        } else if let Some(reference) = &one
            && track.background
        {
            if !modern(context)
                || !context
                    .client_capabilities()
                    .is_some_and(|caps| caps.supports_tasks())
            {
                return Err(Error::new(
                    Code::Unsupported,
                    "客户端未协商 MCP Tasks，请省略 background",
                ));
            }
            let result = self
                .post(
                    Operation::Tracking(Tracking::Create(reference.clone())),
                    context,
                )
                .await?;
            let task: CreateTaskResult = serde_json::from_value(result)
                .map_err(|_| Error::new(Code::Unavailable, "跟踪记录不可用"))?;
            return Ok(server::Dispatch::Protocol(Box::new(
                CallToolResponse::Task(task),
            )));
        }
        let snapshot = self.track(track, context).await?;
        if let Some(reference) = one
            && forms
            && request
                .input_responses
                .as_ref()
                .is_none_or(|r| r.values().all(|v| v["action"] == "accept"))
            && snapshot["turns"][0]["interactions"]
                .as_array()
                .is_some_and(|a| a.iter().any(|i| !i["questions"].is_null()))
        {
            let form = self
                .post(Operation::Tracking(Tracking::Form(reference)), context)
                .await?;
            if !form.is_null() {
                let result: InputRequiredResult = serde_json::from_value(form)
                    .map_err(|_| Error::new(Code::Unavailable, "表单不可用"))?;
                return Ok(server::Dispatch::Protocol(Box::new(
                    CallToolResponse::InputRequired(result),
                )));
            }
        }
        Ok(server::Dispatch::Standard(Ok(snapshot)))
    }

    pub(super) async fn task_status(
        &self,
        id: String,
        context: &RequestContext<RoleServer>,
    ) -> Result<GetTaskResult, ErrorData> {
        let response = self
            .post(
                Operation::Tracking(Tracking::Get {
                    id,
                    forms: forms(context),
                }),
                context,
            )
            .await
            .map_err(protocol_error)?;
        serde_json::from_value(response)
            .map_err(|_| ErrorData::internal_error("跟踪结果不可用", None))
    }

    pub(super) async fn poll_events(
        &self,
        request: CustomRequest,
        context: &RequestContext<RoleServer>,
    ) -> Result<CustomResult, ErrorData> {
        self.origin(context).map_err(protocol_error)?;
        if !modern(context)
            || !context
                .client_capabilities()
                .and_then(|c| c.extensions)
                .is_some_and(|e| e.contains_key(EVENTS))
        {
            return Err(ErrorData::new(
                rmcp::model::ErrorCode::METHOD_NOT_FOUND,
                request.method,
                None,
            ));
        }
        let params = request.params.unwrap_or_default();
        match request.method.as_str() {
            "events/list" => Ok(CustomResult::new(
                json!({"resultType":"complete","events":[{
                    "name":CHANGED,"delivery":["poll"],"description":"轮次状态、排队位置、待答问题或续跑计划发生变化。两次轮询之间的变化可合并。",
                    "inputSchema":{"type":"object","required":["turn_ref"],"properties":{"turn_ref":{"type":"string"}},"additionalProperties":false},
                    "payloadSchema":{"type":"object","required":["turn_ref","state"],"properties":{
                        "turn_ref":{"type":"string"},"state":{"type":"string"},"revision":{"type":"integer"},"interactions":{"type":"array"}}}
                }]}),
            )),
            "events/poll" => {
                let invalid =
                    || ErrorData::invalid_params("请选择 velune.turn.changed 和确切轮次", None);
                if params["name"] != CHANGED
                    || params["arguments"].as_object().is_none_or(|o| o.len() != 1)
                {
                    return Err(invalid());
                }
                let turn = params["arguments"]["turn_ref"]
                    .as_str()
                    .ok_or_else(invalid)?;
                let reference = turn.parse::<Reference>().map_err(protocol_error)?;
                let snapshot = self
                    .post(
                        Operation::Track(Arc::new(TrackTarget::Turns(vec![reference]))),
                        context,
                    )
                    .await
                    .map_err(protocol_error)?;
                let fact = &snapshot["turns"][0];
                let mut data = json!({"turn_ref":fact["ref"],"state":fact["state"],"revision":fact["revision"],
                    "interactions":fact["interactions"].as_array().into_iter().flatten().map(|i|json!({"ref":i["ref"],"recipient":i["recipient"]})).collect::<Vec<_>>()});
                for field in [
                    "position",
                    "queue_paused",
                    "auto_resume",
                    "rate_limit_reset_unix_ms",
                ] {
                    if !fact[field].is_null() {
                        data[field] = fact[field].clone()
                    }
                }
                use sha2::{Digest, Sha256};
                let cursor = format!("{:x}", Sha256::digest(data.to_string().as_bytes()));
                let mut events = Vec::new();
                if let Some(previous) = params.get("cursor") {
                    let previous = previous
                        .as_str()
                        .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                        .ok_or_else(invalid)?;
                    if previous != cursor {
                        events.push(json!({"name":CHANGED,"eventId":format!("{previous}-{cursor}"),
                            "timestamp":super::super::operations::tracking::timestamp(crate::local::unix_ms_now()),"data":data}));
                    }
                }
                Ok(CustomResult::new(
                    json!({"resultType":"complete","cursor":cursor,"events":events,"hasMore":false,"truncated":false}),
                ))
            }
            _ => Err(ErrorData::new(
                rmcp::model::ErrorCode::METHOD_NOT_FOUND,
                request.method,
                None,
            )),
        }
    }
}
