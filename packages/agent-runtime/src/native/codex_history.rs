use super::{Error, ModelOption, Result, RuntimeModel, codex, rpc::RpcClient};
use crate::{
    conversation::*,
    creation::{DataRetention, Retained},
    history::{
        CodexHistoryPage, FileHistory, History, HistoryPageRead, HistoryPageRequest,
        ObservedHistory,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufRead, BufReader, Cursor, Read},
    path::Path,
    time::UNIX_EPOCH,
};

mod catalog;
mod context;
mod handoff;
mod projection;
mod rollout;
mod window;
use projection::{TurnOrigin, project_history};
use rollout::{read_rollout_at, read_rollout_turns};

pub(crate) use window::read_codex_history_page_at;

#[cfg(test)]
use catalog::archive_index_covers_rollouts;
pub(super) use catalog::thread_parent_id;
pub(super) use catalog::{
    SOURCE_KINDS, fork_parent_id, is_handoff_summary_thread, list_threads, rollout_metadata,
    summary, thread_list_params, thread_title, unlisted_child_updated_at,
};
pub(crate) use catalog::{
    list_codex_history_at, read_codex_draft_summary_at, read_codex_summary_at,
};
pub(crate) use context::{
    cleanup_owned_codex_import, codex_requires_portable_summary, export_codex_context,
};
pub use context::{
    codex_context_provider, materialize_codex_import, materialize_owned_codex_import,
};
pub use handoff::{
    HandoffSummaryRecovery, recover_codex_handoff_summary, verify_codex_handoff_summary_source,
};
pub(crate) use handoff::{codex_models_for_provider, codex_thread_model};

pub(super) const HISTORY_SCAN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

pub(super) fn pages(
    rpc: &mut RpcClient,
    method: &str,
    params: Value,
) -> Result<Retained<Vec<Value>>> {
    let first = page(rpc, method, &params)?;
    remaining_pages(rpc, method, params, first)
}

fn page(rpc: &mut RpcClient, method: &str, params: &Value) -> Result<Retained<Value>> {
    if method == "thread/list" && params["useStateDbOnly"] != json!(true) {
        rpc.read_within(method, params, HISTORY_SCAN_TIMEOUT)
    } else {
        rpc.request(method, params)
    }
}

fn remaining_pages(
    rpc: &mut RpcClient,
    method: &str,
    mut params: Value,
    mut page: Retained<Value>,
) -> Result<Retained<Vec<Value>>> {
    let mut entries: Option<Retained<Vec<Value>>> = None;
    let mut cursors = HashSet::new();
    let entries = loop {
        if matches!(method, "thread/items/list" | "thread/turns/list") {
            page.settle_history_page();
        }
        let (data, next) = page
            .try_map(|mut page| {
                let Some(Value::Array(mut data)) = page.get_mut("data").map(Value::take) else {
                    return Err(Error::new("Codex 历史分页缺少内容"));
                };
                for entry in &mut data {
                    if method == "thread/list"
                        && let Some(id) = entry["id"].as_str()
                    {
                        let id = id.to_owned();
                        if let Some(receipt) = page["readStates"].get_mut(&id) {
                            entry["readState"] = receipt.take();
                        }
                    }
                }
                Ok((data, page["nextCursor"].take()))
            })?
            .split_map(|parts| parts);
        entries = Some(match entries {
            None => data,
            Some(previous) => previous.zip(data).map(|(mut previous, data)| {
                previous.extend(data);
                previous
            }),
        });
        match next.as_ref() {
            Value::Null => break entries.expect("each page contributes data"),
            Value::String(cursor) if !cursor.is_empty() && cursors.insert(cursor.clone()) => {
                params["cursor"] = json!(cursor)
            }
            _ => return Err(Error::new("Codex 历史分页游标无效")),
        }
        page = self::page(rpc, method, &params)?;
    };
    Ok(entries)
}

pub fn read_codex_history_at(
    config: &crate::history::HistoryConfig,
    runtime_id: &str,
    id: &str,
) -> Result<Retained<History>> {
    let mut rpc = codex::history_client_at(config)?;
    let metadata = read_metadata(&mut rpc, id)?;
    let history = read_history(&mut rpc, runtime_id, id, &config.execution, &metadata)?;
    Ok(metadata.zip(history).map(|(_, history)| history))
}

pub(crate) fn read_codex_with_summary_at(
    config: &crate::history::HistoryConfig,
    runtime_id: &str,
    id: &str,
    known_revision: Option<&str>,
) -> Result<Option<ObservedHistory>> {
    let mut rpc = codex::history_client_at(config)?;
    let metadata = read_metadata(&mut rpc, id)?;
    complete_history(
        &mut rpc,
        &config.execution,
        runtime_id,
        id,
        metadata,
        known_revision,
    )
}

fn complete_history(
    rpc: &mut RpcClient,
    execution: &crate::execution::ExecutionTarget,
    runtime_id: &str,
    id: &str,
    metadata: Retained<Value>,
    known_revision: Option<&str>,
) -> Result<Option<ObservedHistory>> {
    let revision = remote_history_revision(execution, &metadata["thread"])?;
    if known_revision.is_some() && revision.as_deref() == known_revision {
        return Ok(None);
    }
    let mut summary = summary(&metadata["thread"], runtime_id, execution)?;
    let history = read_history(rpc, runtime_id, id, execution, &metadata)?;
    Ok(Some(metadata.zip(history).map(|(_, history)| {
        summary.native_read_state = history.native_read_state.clone();
        summary.initiator = summary
            .initiator
            .or_else(|| ConversationInitiator::from_history_start(&history.messages));
        FileHistory {
            value: (summary, history),
            revision,
        }
    })))
}

fn remote_history_revision(
    execution: &crate::execution::ExecutionTarget,
    thread: &Value,
) -> Result<Option<String>> {
    if execution.is_local() || thread["status"]["type"] == "active" {
        return Ok(None);
    }
    let Some(path) = thread["path"].as_str() else {
        return Ok(None);
    };
    let Some(revision) = execution.remote_file_revision(Path::new(path))? else {
        return Ok(None);
    };
    let mut digest = Sha256::new();
    digest.update(revision.as_bytes());
    digest.update(thread.to_string().as_bytes());
    Ok(Some(format!("{:x}", digest.finalize())))
}

pub(super) fn read_metadata(rpc: &mut RpcClient, id: &str) -> Result<Retained<Value>> {
    let metadata = rpc.request("thread/read", &json!({"threadId":id,"includeTurns":false}))?;
    if metadata["thread"]["id"].as_str() != Some(id) {
        return Err(Error::new("Codex 返回不同的原生会话"));
    }
    Ok(metadata)
}

pub(super) fn read_history(
    rpc: &mut RpcClient,
    runtime_id: &str,
    id: &str,
    execution: &crate::execution::ExecutionTarget,
    metadata: &Value,
) -> Result<Retained<History>> {
    let thread = &metadata["thread"];
    let history_mode = thread["historyMode"]
        .as_str()
        .filter(|mode| matches!(*mode, "legacy" | "paginated"))
        .ok_or_else(|| Error::new("Codex 返回未知的历史契约"))?
        .to_owned();
    let body = if history_mode == "legacy" {
        let read = rpc.request("thread/read", &json!({"threadId":id,"includeTurns":true}))?;
        read.try_map(|mut read| legacy_history(&mut read["thread"], id))?
    } else {
        let items = "thread/items/list";
        let turns = "thread/turns/list";
        let item_params = json!({"threadId":id,"limit":50,"sortDirection":"asc"});
        let turn_params =
            json!({"threadId":id,"limit":50,"sortDirection":"asc","itemsView":"notLoaded"});
        let (first_items, first_turns) =
            rpc.request_pair((items, &item_params), (turns, &turn_params))?;
        remaining_pages(rpc, items, item_params, first_items)?.zip(remaining_pages(
            rpc,
            turns,
            turn_params,
            first_turns,
        )?)
    };
    body.try_map(|(items, native_turns)| {
        let turns = read_rollout_at(rpc, execution, thread, &native_turns, None, false);
        let history = history_projection(runtime_id, id, metadata, &items, &native_turns, &turns)?;
        tracing::info!(
            target: "velune_agent_runtime",
            event = "history_native_resolution",
            phase = "read",
            runtime_family = "codex",
            native_items = items.len(),
            projected_messages = history.messages.len(),
            history_mode
        );
        Ok(history)
    })
}

fn history_projection(
    runtime_id: &str,
    id: &str,
    metadata: &Value,
    items: &[Value],
    native_turns: &[Value],
    turns: &HashMap<String, RolloutTurn>,
) -> Result<History> {
    let thread = &metadata["thread"];
    let supplemented = super::codex_messages::supplement(items, native_turns, turns);
    let items = supplemented.as_ref();
    let (messages, executions) = project_history(items, native_turns, turns, runtime_id)?;
    Ok(History {
        native_id: id.into(),
        legacy_codex: thread["historyMode"] == "legacy",
        title: thread_title(thread),
        cwd: thread["cwd"].as_str().map(str::to_owned),
        messages,
        pending_interactions: super::codex_questions::pending(
            items,
            native_turns.last(),
            &format!("{runtime_id}:{id}"),
            thread_parent_id(thread).is_some(),
        ),
        executions,
        native_read_state: read_state(metadata.get("readState"), runtime_id, id)?,
        native_turns: native_turns
            .iter()
            .filter_map(|turn| {
                Some((
                    turn["id"].as_str()?.to_owned(),
                    codex::turn_outcome(turn["status"].as_str()),
                ))
            })
            .collect(),
        can_resume: native_turns
            .last()
            .is_some_and(|turn| matches!(turn["status"].as_str(), Some("interrupted" | "failed"))),
    })
}

fn legacy_history(thread: &mut Value, id: &str) -> Result<(Vec<Value>, Vec<Value>)> {
    if thread["id"].as_str() != Some(id) || thread["historyMode"] != "legacy" {
        return Err(Error::new("Codex 历史契约在读取期间改变，请重新打开"));
    }
    let Value::Array(mut turns) = thread["turns"].take() else {
        return Err(Error::new("Codex 未返回 legacy 轮次"));
    };
    let mut items = Vec::new();
    for turn in &mut turns {
        let turn_id = turn["id"]
            .as_str()
            .ok_or_else(|| Error::new("Codex legacy 轮次缺少身份"))?
            .to_owned();
        let started = turn["startedAt"]
            .as_i64()
            .and_then(|at| at.checked_mul(1000));
        let completed = turn["completedAt"]
            .as_i64()
            .and_then(|at| at.checked_mul(1000));
        let Value::Array(loaded) = turn["items"].take() else {
            return Err(Error::new("Codex 未载入 legacy 轮次条目"));
        };
        for item in loaded {
            items.push(json!({"turnId":turn_id,"item":item,"startedAtMs":started,"completedAtMs":completed}));
        }
    }
    Ok((items, turns))
}

#[derive(Default)]
pub(super) struct RolloutTurn {
    origin: TurnOrigin,
    pub(super) inputs: Vec<Value>,
    pub(super) settings: TurnSettings,
    pub(super) usage: Option<TurnUsage>,
}

pub(super) fn read_settled_turn_usage(
    execution: &crate::execution::ExecutionTarget,
    path: &Path,
    turn_id: &str,
) -> Option<TurnUsage> {
    let bytes = execution
        .read_jsonl_tail(path, crate::history::TURN_USAGE_TAIL_BYTES)
        .ok()?;
    read_rollout_turns(Cursor::new(bytes), Some(&HashSet::from([turn_id])), false)
        .remove(turn_id)?
        .usage
}

fn read_thread_usage(
    execution: &crate::execution::ExecutionTarget,
    path: &str,
) -> Option<TurnUsage> {
    let bytes = execution
        .read_jsonl_tail(Path::new(path), crate::history::TURN_USAGE_TAIL_BYTES)
        .ok()?;
    bytes.rsplit(|byte| *byte == b'\n').find_map(|line| {
        if !line
            .windows(b"token_count".len())
            .any(|part| part == b"token_count")
        {
            return None;
        }
        let record: Value = serde_json::from_slice(line).ok()?;
        let payload = &record["payload"];
        if record["type"] != "event_msg" || payload["type"] != "token_count" {
            return None;
        }
        let info = &payload["info"];
        let mut total = codex_usage(&info["total_token_usage"], ROLLOUT_KEYS);
        total.input_tokens?;
        total.output_tokens?;
        total.context_tokens = context_tokens(&info["last_token_usage"], ROLLOUT_KEYS);
        total.context_window = info["model_context_window"].as_u64();
        Some(total)
    })
}

pub(super) type UsageKeys = [&'static str; 5];
pub(super) const ROLLOUT_KEYS: UsageKeys = [
    "input_tokens",
    "cached_input_tokens",
    "cache_write_input_tokens",
    "output_tokens",
    "reasoning_output_tokens",
];
pub(super) const APP_SERVER_KEYS: UsageKeys = [
    "inputTokens",
    "cachedInputTokens",
    "cacheWriteInputTokens",
    "outputTokens",
    "reasoningOutputTokens",
];

pub(super) fn codex_usage(
    usage: &Value,
    [input, cached, cache_write, output, reasoning]: UsageKeys,
) -> TurnUsage {
    TurnUsage {
        input_tokens: usage[input].as_u64(),
        cache_read_tokens: usage[cached].as_u64(),
        cache_write_tokens: usage[cache_write].as_u64(),
        output_tokens: usage[output].as_u64(),
        reasoning_tokens: usage[reasoning].as_u64(),
        ..TurnUsage::default()
    }
}

pub(super) fn context_tokens(request: &Value, [input, _, _, output, _]: UsageKeys) -> Option<u64> {
    request[input]
        .as_u64()?
        .checked_add(request[output].as_u64()?)
}

pub(super) fn rate_limits(
    limits: &Value,
    used: &str,
    window: &str,
    resets: &str,
) -> Vec<RateLimit> {
    ["primary", "secondary"]
        .iter()
        .filter_map(|name| {
            let limit = &limits[name];
            Some(RateLimit {
                used_percent: limit[used].as_f64()?.round().clamp(0.0, 100.0) as u32,
                window_minutes: limit[window].as_u64(),
                resets_at_unix_ms: limit[resets]
                    .as_i64()
                    .and_then(|unix_seconds| unix_seconds.checked_mul(1000)),
            })
        })
        .collect()
}

fn permission_mode(context: &Value) -> Option<String> {
    let approval = context["approval_policy"].as_str()?;
    let sandbox = context["sandbox_policy"]["type"].as_str()?;
    let reviewer = context["approvals_reviewer"].as_str().unwrap_or("user");
    Some(
        match (approval, sandbox, reviewer) {
            ("on-request", "read-only", "user") => "read-only",
            ("on-request", "workspace-write", "user") => "workspace",
            ("on-request", "workspace-write", "auto_review") => "auto-review",
            ("never", "danger-full-access", _) => "full-access",
            _ => return Some(format!("{approval}（{sandbox}）")),
        }
        .to_owned(),
    )
}

pub(super) fn read_state(
    value: Option<&Value>,
    runtime: &str,
    id: &str,
) -> Result<Option<NativeReadState>> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let revision = value["revision"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::new("Codex 已读状态缺少版本"))?;
    let first = value
        .get("firstUnread")
        .ok_or_else(|| Error::new("Codex 已读状态缺少位置"))?;
    if !first.is_null() && !matches!(first["type"].as_str(), Some("threadStart" | "turn")) {
        return Err(Error::new("Codex 已读状态位置无效"));
    }
    Ok(Some(NativeReadState {
        conversation_id: format!("{runtime}:{id}"),
        revision: revision.into(),
        unread: !first.is_null(),
    }))
}

#[cfg(test)]
mod origin_tests;
#[cfg(test)]
mod tests;
