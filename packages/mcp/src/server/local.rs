//! The local socket and injected sessions extend the same find/submit operations.
//! The relay keeps the base schemas and never routes local-only messages.
use super::*;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum TurnKind {
    Turns,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum EnvironmentKind {
    Environments,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "server", schemars(inline))]
struct TurnQuery {
    #[serde(rename = "kind")]
    _kind: TurnKind,
    device: Option<String>,
    filters: Option<TurnFilters>,
    cursor: Option<String>,
    #[schemars(range(min = 1, max = 100))]
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "server", schemars(inline))]
pub struct Environments {
    #[serde(rename = "kind")]
    _kind: EnvironmentKind,
    pub device: Option<String>,
    pub cursor: Option<String>,
    #[schemars(range(min = 1, max = 100))]
    pub limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TurnFilters {
    #[serde(default)]
    pub history: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ActiveTurn {
    pub turn_ref: String,
    pub policy: Policy,
}

#[derive(serde::Serialize, Deserialize)]
pub struct Turns {
    pub device: Option<String>,
    pub history: bool,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "server", schemars(inline))]
struct FollowUpInput {
    target: ActiveTurn,
    input: TextOnly,
    idempotency_key: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TextOnly {
    text: String,
}

#[derive(serde::Serialize, Deserialize)]
pub struct FollowUp {
    pub turn_ref: String,
    pub policy: Policy,
    pub text: String,
    pub idempotency_key: String,
}

#[derive(Clone, Copy, Deserialize, serde::Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    Queued,
    Steer,
}

// Select the full shape before deserialization. Serde's untagged fallback
// would discard the path of an invalid nested option in a standard request.
#[derive(JsonSchema)]
#[schemars(untagged)]
#[allow(dead_code)]
enum FindInput {
    Standard(Find),
    Turns(TurnQuery),
    Environments(Environments),
}

#[derive(JsonSchema)]
#[schemars(untagged)]
#[allow(dead_code)]
enum Submission {
    Standard(Submit),
    FollowUp(FollowUpInput),
}

fn find(mut args: Value) -> std::result::Result<Action, Validation> {
    let kind = args["kind"].as_str();
    if !matches!(kind, Some("turns" | "environments")) {
        return parse(args).map(Request::Find).map(Action::Standard);
    }
    let environments = kind == Some("environments");
    // The original shared envelope allowed clients to serialize unused options as null.
    if let Some(fields) = args.as_object_mut() {
        fields.retain(|k, v| !(v.is_null() && (k == "parent" || (environments && k == "filters"))));
    }
    if environments {
        return parse(args)
            .map(Extension::Environments)
            .map(Action::Extension);
    }
    let query: TurnQuery = parse(args)?;
    Ok(Action::Extension(Extension::Turns(Turns {
        device: query.device,
        history: query.filters.is_some_and(|f| f.history),
        cursor: query.cursor,
        limit: query.limit,
    })))
}

fn submit(mut args: Value) -> std::result::Result<Action, Validation> {
    if args["target"].get("turn_ref").is_none() {
        return parse(args).map(Request::Submit).map(Action::Standard);
    }
    // Keep accepting the neutral defaults serialized by earlier clients.
    if let Some(fields) = args.as_object_mut() {
        fields.retain(|k, v| match k.as_str() {
            "options" | "submission_token" => !v.is_null(),
            "notify" => v != true,
            _ => true,
        });
        if let Some(input) = fields.get_mut("input").and_then(Value::as_object_mut) {
            input.retain(|k, v| {
                k != "attachments" || !(v.is_null() || v.as_array().is_some_and(Vec::is_empty))
            });
        }
    }
    if args.get("idempotency_key").is_none() {
        return Err(Validation {
            path: "idempotency_key",
            reason: "missing_field",
        });
    }
    let message: FollowUpInput = parse(args)?;
    Ok(Action::Extension(Extension::FollowUp(FollowUp {
        turn_ref: message.target.turn_ref,
        policy: message.target.policy,
        text: message.input.text,
        idempotency_key: message.idempotency_key,
    })))
}

mod track;
pub use track::{Track, TrackBy};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

pub fn routes<B: Backend>() -> ToolRouter<B> {
    let mut router = common(true);
    router.add_route(registered(tool::<FindInput>("velune_find","kind=environments 按目标环境汇总可达设备上的接入路径和代理，首次识别在目标保存 ID。可用 device 限定节点，提交时使用所选路径的 runtimes[].ref。用 kind=devices 查已配对的设备，再传 device=device_id 查该设备的运行时、会话、提供商、模型路由（routes）、定时任务或后台任务。默认查询接入设备。kind=turns 列出自己发起的未结束轮次，filters.history=true 包含历史。用 next_cursor 翻页。",true),find));
    router.add_route(registered(tool::<Submission>("velune_submit","新会话把 velune_find 返回的运行时 ref 传给 target.runtime_ref，接纳后用 velune_track 等待、velune_read 读结果。续发用 target.conversation_ref，或用 target.turn_ref 和 target.policy 补充消息。steer 插入当前轮，queued 排队并返回新轮次。补充时仅传 target、input.text 和 idempotency_key。重试沿用原键。",false),submit));
    router.add_route(registered(tool::<track::Input>("velune_track","需要等待用本工具，查一次详情用 velune_read。传 turn_refs 跟进 1 至 32 轮，或传原请求的 idempotency_key 找回轮次。按键找回其他设备上的轮次时，同时传 device。任一轮结束、有待答交互或排队暂停时返回 ready 和各轮状态。默认等 30 秒，0 立即查询，最长 600 秒。停止等待不影响任务。仅在需要创建 MCP Task 时指定 background=true。",true), |args| {
        track::decode(args).map(Extension::Track).map(Action::Extension)
    }));
    router.add_route(registered(tool::<Empty>("xurl_instructions",
       "取得 Xuanwo/xurl 官方 CLI 的查询、读取、发现与独立续接指引；先读指引，再从 velune_find 的运行时结果读取可执行文件和环境。",true),
       |args|parse::<Empty>(args).map(|_|Action::Extension(Extension::Instructions))));
    router
}
