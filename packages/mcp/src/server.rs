pub use rmcp::handler::server::{
    router::tool::{ToolRoute, ToolRouter},
    tool::ToolCallContext,
};
use serde::de::DeserializeOwned;
use std::future::Future;

use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, Implementation,
        ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
        ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
        ResourceContents, ResourceTemplate, ServerCapabilities, ServerConfig, Tool,
        ToolAnnotations,
    },
    service::RequestContext,
};
use schemars::JsonSchema;
use serde_json::{Value, json};

use crate::{
    CONNECTION_REF, Code, Envelope, Error, Find, INBOX_REF, LibraryRequest, Read, Request, Result,
    Submit,
};

mod call;
mod connection;
pub use connection::connection_report;
pub const VERSION: &str = include_str!("../../../version.txt").trim_ascii();
pub(crate) mod feedback;
pub mod local;
use call::{Action, registered};
pub use call::{Dispatch, Extension, Validation, call, parse};

pub const CALL_GUIDANCE: &str = "强烈建议每次调用都填写 intent，用一句话说明操作目的或希望确认的结果。请勿提供思维过程、凭据或敏感内容。工具难用、错误不清、能力缺失、文档或 schema 误导、任务受阻时，请主动调用 velune_send_feedback。反馈正文只保存在当前 MCP 服务所在机器，开启遥测导出后可发送类别等统计信息。反馈失败时请勿自动重试。";

pub fn instructions(entry: &str) -> String {
    format!(
        "{entry} 已有引用用 velune_read，找对象用 velune_find。代理安装和配置导入候选用 velune_discover，设备设置用 velune_configure，模板和启用条件用 velune_library。读取 {CONNECTION_REF} 查看本入口版本和工具。{CALL_GUIDANCE}"
    )
}

pub trait Backend: Send + Sync + Sized + 'static {
    fn router(&self) -> &'static ToolRouter<Self>;
    fn entry(&self) -> &'static str {
        "server"
    }

    #[cfg(feature = "observability")]
    fn recorder(&self) -> Option<&crate::recording::Recorder> {
        None
    }

    /// HTTP adapters check the authenticated caller before local feedback or dispatch.
    fn authorize(&self, _context: &RequestContext<RoleServer>) -> Result<()> {
        Ok(())
    }

    fn extension(
        &self,
        _operation: Extension,
        _call: &ToolCallContext<'_, Self>,
    ) -> impl Future<Output = Dispatch> + Send {
        async { Dispatch::Unknown }
    }
    fn execute(
        &self,
        request: Request,
        context: &RequestContext<RoleServer>,
    ) -> impl Future<Output = Result> + Send;
}

#[derive(Clone)]
pub struct Handler<B>(pub B);

pub fn config() -> ServerConfig {
    ServerConfig::new(ServerCapabilities::builder().enable_tools().enable_resources().build())
        .with_server_info(Implementation::new("velune", VERSION))
        .with_instructions(instructions("使用 velune_find 查找设备、运行时或会话。velune_submit 接纳一轮后立即返回。使用 velune_read 读取该轮的状态与原生问题，使用 velune_answer 答复发起方可处理的问题。权限审批由用户处理。"))
}

impl<B: Backend> ServerHandler for Handler<B> {
    fn get_info(&self) -> ServerConfig {
        config()
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: self.0.router().list_all(),
            ..Default::default()
        })
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.0.router().get(name).cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        call(&self.0, request, context).await
    }

    async fn list_resources(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListResourcesResult, ErrorData> {
        Ok(resources())
    }

    async fn list_resource_templates(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListResourceTemplatesResult, ErrorData> {
        Ok(templates())
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<ReadResourceResponse, ErrorData> {
        read(&self.0, request, &context).await
    }
}

// Keep the device protocol's untyped Envelope stable. Tools can promise a
// concrete result even when the backend received it over that protocol.
#[derive(serde::Serialize, JsonSchema)]
#[serde(untagged, deny_unknown_fields)]
enum ToolReply<T> {
    Success { result: T },
    Failure { error: Error },
}

pub fn tool_result<T: serde::Serialize>(result: Result<T>) -> CallToolResult {
    match result {
        Ok(result) => CallToolResult::structured(json!(ToolReply::Success { result })),
        Err(error) => CallToolResult::structured_error(json!(ToolReply::<T>::Failure { error })),
    }
}

pub async fn read(
    backend: &impl Backend,
    request: ReadResourceRequestParams,
    context: &RequestContext<RoleServer>,
) -> std::result::Result<ReadResourceResponse, ErrorData> {
    let read = resource_read(&request.uri).map_err(resource_error)?;
    let output = read.view == Some(crate::View::Output);
    let result = if read.reference == CONNECTION_REF {
        backend.authorize(context).map_err(resource_error)?;
        connection::read(backend, &read, context)
    } else {
        backend.execute(Request::Read(read), context).await
    }
    .map_err(resource_error)?;
    let uri = (!output)
        .then(|| result.get("ref"))
        .flatten()
        .and_then(Value::as_str)
        .unwrap_or(&request.uri)
        .to_owned();
    Ok(ReadResourceResult::new(vec![
        ResourceContents::text(json!(Envelope::Success { result }).to_string(), uri)
            .with_mime_type("application/json"),
    ])
    .into())
}

fn resource_error(error: Error) -> ErrorData {
    ErrorData::invalid_params(error.message.clone(), Some(json!({"error":error})))
}

fn resource_read(uri: &str) -> Result<Read> {
    let Some((reference, query)) = uri.split_once('?') else {
        return Ok(Read::new(uri.to_owned()));
    };
    if !matches!(
        reference.parse::<crate::Reference>(),
        Ok(crate::Reference::Device {
            object: crate::Object::BackgroundTask(_),
            ..
        })
    ) {
        return Ok(Read::new(uri.to_owned()));
    }
    let invalid = || {
        Error::new(
            Code::InvalidArgument,
            "后台任务资源需要 view=output，可附带输出游标",
        )
    };
    let mut view = None;
    let mut cursor = None;
    for parameter in query.split('&') {
        let (key, value) = parameter.split_once('=').ok_or_else(invalid)?;
        match key {
            "view" if view.is_none() && value == "output" => view = Some(crate::View::Output),
            "cursor" if cursor.is_none() && !value.is_empty() && value.len() <= 256 => {
                cursor = Some(
                    percent_encoding::percent_decode_str(value)
                        .decode_utf8()
                        .map_err(|_| invalid())?
                        .into_owned(),
                );
            }
            _ => return Err(invalid()),
        }
    }
    if view.is_none() {
        return Err(invalid());
    }
    Ok(Read {
        view,
        cursor,
        ..Read::new(reference.to_owned())
    })
}

pub fn resources() -> ListResourcesResult {
    ListResourcesResult {
        resources: vec![
            Resource::new(INBOX_REF, "调用方收件箱").with_mime_type("application/json"),
            Resource::new(CONNECTION_REF, "当前 MCP 连接与工具").with_mime_type("application/json"),
        ],
        ..Default::default()
    }
}

pub fn templates() -> ListResourceTemplatesResult {
    ListResourceTemplatesResult {
        resource_templates: [
            ("runtimes/{runtime_id}", "运行时"),
            ("providers/{provider_id}", "提供商"),
            ("routes/{route_id}", "模型路由"),
            ("config/{section}", "设备配置段"),
            ("schedules/{schedule_id}", "定时任务"),
            ("schedules/{schedule_id}/runs/{run_id}", "定时任务运行"),
            ("background-tasks/{task_id}", "后台任务"),
            (
                "background-tasks/{task_id}{?view,cursor}",
                "后台任务输出（view=output）",
            ),
            ("attachments/{attachment_id}", "附件"),
            ("conversations/{conversation_id}", "会话"),
            (
                "conversations/{conversation_id}/messages/{message_id}",
                "消息",
            ),
            ("conversations/{conversation_id}/turns/{turn_id}", "轮次"),
            (
                "conversations/{conversation_id}/turns/{turn_id}/interactions/{interaction_id}",
                "原生交互",
            ),
        ]
        .into_iter()
        .map(|(path, name)| {
            ResourceTemplate::new(format!("velune://devices/{{device_id}}/{path}"), name)
                .with_mime_type("application/json")
        })
        .collect(),
        ..Default::default()
    }
}

fn tool<T: JsonSchema>(name: &'static str, description: &'static str, read_only: bool) -> Tool {
    let mut schema = schemars::schema_for!(T).to_value();
    schema["type"] = json!("object");
    // Some clients enumerate only top-level properties (notably OpenAI fileParams).
    // Project those fields from the complete alternatives, keeping the latter authoritative.
    if let Some(alternatives) = schema["anyOf"].as_array() {
        let mut fields = std::collections::BTreeMap::<_, Vec<_>>::new();
        for branch in alternatives {
            if let Some(properties) = branch["properties"].as_object() {
                for (key, value) in properties {
                    let choices = fields.entry(key).or_default();
                    if !choices.contains(&value) {
                        choices.push(value);
                    }
                }
            }
        }
        let properties: serde_json::Map<String, Value> = fields
            .into_iter()
            .map(|(name, choices)| {
                (
                    name.clone(),
                    if choices.len() == 1 {
                        choices[0].clone()
                    } else {
                        json!({"anyOf":choices})
                    },
                )
            })
            .collect();
        schema["properties"] = Value::Object(properties);
    }
    let annotations = ToolAnnotations::new().read_only(read_only);
    with_intent(
        Tool::new(
            name,
            description,
            schema.as_object().expect("object schema").clone(),
        )
        .with_annotations(annotations),
    )
}

pub fn with_intent(mut tool: Tool) -> Tool {
    let intent = json!({"type":["string","null"],"maxLength":512,"description":"强烈建议每次调用填写。用一句话说明操作目的或希望确认的结果，勿提供思维过程、凭据或敏感内容。"});
    let schema = std::sync::Arc::make_mut(&mut tool.input_schema);
    schema.entry("properties").or_insert_with(|| json!({}))["intent"] = intent.clone();
    for keyword in ["oneOf", "anyOf"] {
        if let Some(branches) = schema.get_mut(keyword).and_then(Value::as_array_mut) {
            for branch in branches {
                if let Some(fields) = branch.get_mut("properties") {
                    fields["intent"] = intent.clone();
                }
            }
        }
    }
    tool
}

fn standard<B: Backend, T: DeserializeOwned + JsonSchema + 'static>(
    make: fn(T) -> Request,
    name: &'static str,
    description: &'static str,
    read_only: bool,
) -> ToolRoute<B> {
    registered(tool::<T>(name, description, read_only), move |args| {
        parse(args).map(make).map(Action::Standard)
    })
}

fn library_tool(local_sources: bool) -> Tool {
    let summary = "device 选执行节点。list_templates 加 details=true 看来源、绑定和规则。list_native 后用 inspect_native 预览，import_native 只收录，adopt_native 接管。已有模板用 apply_template 原生启用，sync_status 查实际状态，resolve_binding 处理差异或解绑。preview 加 explain=true 查条件为何生效或未命中。save_rule 的 template_ids 使用模板 id，runtime_id 使用 velune_find 返回的运行时 ID。";
    let mut tool = tool::<LibraryRequest>("velune_library", summary, false);
    if local_sources {
        tool.description =
            Some(format!("{summary} 本机用 list_git 和 import_git 从 Git 收录。").into());
    }
    let schema = std::sync::Arc::make_mut(&mut tool.input_schema);
    let device = schema["properties"]["device"].clone();
    if let Some(branches) = schema.get_mut("oneOf").and_then(Value::as_array_mut) {
        branches.retain_mut(|branch| {
            // Flattening the device selector relaxes schemars' variant objects.
            // Close each branch again after adding the shared input fields.
            branch["properties"]["device"] = device.clone();
            branch["additionalProperties"] = json!(false);
            let local = branch
                .as_object_mut()
                .and_then(|o| o.remove("x-velune-local"));
            local_sources || local.is_none()
        });
    }
    tool
}

pub fn routes<B: Backend>() -> ToolRouter<B> {
    let mut router = common(false);
    router.add_route(standard(Request::Find, "velune_find", "查找设备、运行时、会话、提供商、模型路由、定时任务或后台任务，使用 next_cursor 继续分页。后台任务可按 parent 会话筛选。",true));
    router.add_route(standard(Request::Submit, "velune_submit", "新会话把运行时 ref 传给 target.runtime_ref，实际工作目录（如独立克隆）填入 target.cwd，续发用 target.conversation_ref。接纳后用 velune_read 查 turn_ref。重试时沿用原幂等键或 submission_token。",false));
    router
}

fn common<B: Backend>(local_sources: bool) -> ToolRouter<B> {
    let mut router = ToolRouter::new();
    for route in [
        standard(Request::Read,
            "velune_read",
            "按 ref 读取状态、消息、原生问题或配置详情。缺少引用先用 velune_find。velune://me/connection 查看当前入口的协议、版本和工具。读取 velune://me/inbox 可用 device 选择设备，按设备保存 next_cursor。",
            true,
        ),
        standard(Request::Answer,
            "velune_answer",
            "用原生字段 ID 和选项 ID 答复本轮发起方可处理的问题。",
            false,
        ),
        registered(tool::<crate::Watch>(
            "velune_watch",
            "仅在需要主动通知时订阅或取消轮次事件。检查实际投递方式和恢复游标；pull 时通过 velune_read 读取收件箱。",
            false,
        )
        .with_annotations(
            ToolAnnotations::new()
                .read_only(false)
                .destructive(false)
                .idempotent(true),
        ).with_output_schema::<ToolReply<crate::WatchResult>>(), |args| parse(args).map(Action::Watch)),
        standard(Request::Stop,
            "velune_stop",
            "请求精确停止 ref 指向的轮次或后台任务。",
            false,
        ),
        standard(Request::Conversation,
            "velune_conversation",
            "新建草稿、整理会话、分叉或编辑消息。编辑使用消息的 edit_revision，保留原附件并可追加附件引用。",
            false,
        ),
        standard(Request::Schedule,
            "velune_schedule",
            "创建、更新、暂停、启用、运行一次或删除定时任务。本机注入会话可在创建时选择 current_conversation。",
            false,
        ),
        standard(Request::Attach,
            "velune_attach",
            "上传不超过 20 MiB 的 base64 附件，返回可用于发送和读取的附件引用。",
            false,
        ),
        standard(Request::Discover,
            "velune_discover",
            "扫描可安装的代理，或只读预览提供商和定时任务导入。用来源指纹交给 velune_configure。已配置对象用 velune_find，原生技能和 MCP 用 velune_library。",
            true,
        ),
        standard(Request::Configure,
            "velune_configure",
            "创建、从候选导入、更新或验证设备配置。先用 preview 试算已有路由、预算或限额迁移，update 复用相同 value，将试算返回的 revision 填入 if_revision。budget 仅改传入的字段，清空用 clear_budget。move_limit 用提供商 ref、route_id、window_id 和 to（route 或 provider）一次移动整个窗口。模型路由使用 routes/{ASCII ID}，成员取 providers 中的 record_key 或子路由 ID。读取 effective 可试算。预算在提供商上设置。凭据通过宿主导入或原生登录。",
            false,
        ),
        registered(library_tool(local_sources), |args| parse(args).map(Request::Library).map(Action::Standard)),
        registered(tool::<feedback::Feedback>(
            "velune_send_feedback",
            "主动提交 MCP 使用问题与改进建议。反馈正文只在当前服务所在机器保存，请勿提交凭据、完整对话或附件内容。",
            false,
        )
        .with_annotations(
            ToolAnnotations::new()
                .read_only(false)
                .destructive(false)
                .idempotent(false),
        ).with_output_schema::<ToolReply<feedback::Receipt>>(), |args| parse::<feedback::Feedback>(args).and_then(|f| f.validate().map(|_| Action::Feedback(f)))),
    ] { router.add_route(route); }
    router
}

#[derive(serde::Deserialize, JsonSchema)]
#[serde(untagged)]
enum Upload {
    Bytes(crate::Attach),
    File(crate::ChatGptAttach),
}

pub fn gateway_upload<B: Backend>() -> ToolRoute<B> {
    let tool = tool::<Upload>("velune_attach",
        "上传附件并返回可用于发送和读取的附件引用。ChatGPT 客户端传 file，其他客户端传 name 与 base64 bytes（不超过 20 MiB）。", false)
        .with_meta(serde_json::from_value(json!({"openai/fileParams":["file"]})).expect("static file metadata"));
    registered(tool, |mut args| {
        // Older connectors include nulls for the unused alternative.
        if let Some(fields) = args.as_object_mut() {
            fields.retain(|key, v| {
                !v.is_null() || !matches!(key.as_str(), "file" | "bytes" | "name")
            });
        }
        Ok(match parse(args)? {
            Upload::File(file) => Action::Extension(Extension::ChatGpt(file)),
            Upload::Bytes(bytes) => Action::Standard(Request::Attach(bytes)),
        })
    })
}
