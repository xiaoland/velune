use super::*;

pub(in crate::native) const SOURCE_KINDS: [&str; 10] = [
    "cli",
    "vscode",
    "exec",
    "appServer",
    "subAgent",
    "subAgentReview",
    "subAgentCompact",
    "subAgentThreadSpawn",
    "subAgentOther",
    "unknown",
];
pub(in crate::native) fn is_handoff_summary_thread(thread: &Value) -> bool {
    thread["threadSource"]
        .as_str()
        .is_some_and(|source| source.starts_with("velune_handoff_summary:"))
}

pub(in crate::native) fn summary(
    thread: &Value,
    runtime_id: &str,
    execution: &crate::execution::ExecutionTarget,
) -> Result<ConversationSummary> {
    let id = thread["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| Error::new("Codex 历史缺少原生会话身份"))?;
    let head = local_rollout_head(thread, id, execution);
    let origin = codex_origin(thread, head.as_ref());
    tracing::debug!(target: "velune_agent_runtime", event = "conversation_origin",
        runtime_id, origin = ?origin.origin(), reason = origin.reason);
    Ok(ConversationSummary {
        // Native evidence outranks the legacy collaboration footer in the preview.
        initiator: origin.initiator.or_else(|| {
            thread["preview"]
                .as_str()
                .and_then(velune_conversation::ConversationInitiator::from_first_user_text)
        }),
        native_read_state: read_state(thread.get("readState"), runtime_id, id)?,
        id: format!("{runtime_id}:{id}"),
        runtime_id: runtime_id.into(),
        title: thread_title(thread),
        cwd: thread["cwd"].as_str().map(str::to_owned),
        created_at_unix_ms: thread["createdAt"]
            .as_i64()
            .and_then(|v| v.checked_mul(1000)),
        updated_at_unix_ms: thread["updatedAt"]
            .as_i64()
            .and_then(|v| v.checked_mul(1000)),
        native_activity: None,
        content_version: None,
        can_rename: false,
        can_delete: false,
        parent_conversation_id: thread_parent_id(thread)
            .map(|parent| format!("{runtime_id}:{parent}")),
        fork_parent_id: fork_parent_id(thread, id, runtime_id, execution),
    })
}

/// The creation record of a local thread, accepted only when it names this thread.
fn local_rollout_head(
    thread: &Value,
    id: &str,
    execution: &crate::execution::ExecutionTarget,
) -> Option<Value> {
    if !execution.is_local() {
        return None;
    }
    let path = Path::new(thread["path"].as_str()?);
    let compressed = path.extension().is_some_and(|ext| ext == "zst");
    let metadata = rollout_metadata(path, compressed)?;
    (metadata["id"].as_str()? == id).then_some(metadata)
}

/// Creation evidence from the app-server listing, completed by the rollout head
/// (snake_case there). A `source` object is reduced to its variant name.
fn codex_origin(thread: &Value, head: Option<&Value>) -> velune_conversation::OriginDecision {
    fn text<'a>(values: &[&'a Value]) -> Option<&'a str> {
        values
            .iter()
            .find_map(|value| value.as_str().filter(|text| !text.trim().is_empty()))
    }
    let source_key = |value: &Value| {
        value
            .as_object()
            .and_then(|object| object.keys().next().cloned())
    };
    let none = Value::Null;
    let head = head.unwrap_or(&none);
    let source_object = [&thread["source"], &head["source"]]
        .into_iter()
        .find_map(source_key);
    velune_conversation::CodexOrigin {
        originator: text(&[&thread["originator"], &head["originator"]]),
        source: text(&[&thread["source"], &head["source"]]).or(source_object.as_deref()),
        thread_source: text(&[&thread["threadSource"], &head["thread_source"]]),
    }
    .classify()
}

pub(super) fn thread_fork_parent(thread: &Value) -> Option<&str> {
    [
        "forked_from_id",
        "forkedFromThreadId",
        "forkedFromId",
        "forkedFrom",
    ]
    .into_iter()
    .filter_map(|key| thread[key].as_str())
    .find(|id| !id.trim().is_empty())
}

pub(in crate::native) fn fork_parent_id(
    thread: &Value,
    id: &str,
    runtime_id: &str,
    execution: &crate::execution::ExecutionTarget,
) -> Option<String> {
    if let Some(parent) = thread_fork_parent(thread).filter(|parent| *parent != id) {
        return Some(format!("{runtime_id}:{parent}"));
    }
    let metadata = local_rollout_head(thread, id, execution)?;
    thread_fork_parent(&metadata)
        .filter(|parent| *parent != id)
        .map(|parent| format!("{runtime_id}:{parent}"))
}

pub(in crate::native) fn thread_parent_id(thread: &Value) -> Option<&str> {
    thread["parentThreadId"]
        .as_str()
        .or_else(|| thread["source"]["subAgent"]["thread_spawn"]["parent_thread_id"].as_str())
}

pub(in crate::native) fn thread_title(thread: &Value) -> ConversationTitle {
    let name = thread["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            thread["agentNickname"]
                .as_str()
                .filter(|name| !name.trim().is_empty())
        });
    match conversation_title(name, thread["preview"].as_str()) {
        ConversationTitle::Untitled => conversation_title(thread["agentRole"].as_str(), None),
        title => title,
    }
}

pub fn list_codex_history_at(
    config: &crate::history::HistoryConfig,
    runtime_id: &str,
    archived: bool,
) -> Result<Retained<Vec<ConversationSummary>>> {
    let mut rpc = codex::history_client_at(config)?;
    let threads = list_threads(&mut rpc, &config.home, &config.execution, archived)?;
    let mut seen = HashSet::new();
    threads.try_map(|threads| {
        threads
            .iter()
            .filter(|thread| !is_handoff_summary_thread(thread))
            .map(|thread| {
                let summary = summary(thread, runtime_id, &config.execution)?;
                if !seen.insert(summary.id.clone()) {
                    return Err(Error::new("Codex 返回重复逻辑会话"));
                }
                Ok(summary)
            })
            .collect()
    })
}

pub(in crate::native) fn list_threads(
    rpc: &mut RpcClient,
    home: &Path,
    execution: &crate::execution::ExecutionTarget,
    archived: bool,
) -> Result<Retained<Vec<Value>>> {
    let params = thread_list_params(archived);
    if archived && execution.is_local() {
        let mut indexed_params = params.clone();
        indexed_params["useStateDbOnly"] = json!(true);
        if let Ok(indexed) = pages(rpc, "thread/list", indexed_params)
            && archive_index_covers_rollouts(home, &indexed, |id, parent| {
                unlisted_child_updated_at(rpc, id, parent)
            })
        {
            return Ok(indexed);
        }
    }
    pages(rpc, "thread/list", params)
}

pub(in crate::native) fn thread_list_params(archived: bool) -> Value {
    json!({
        "limit":100,"archived":archived,"modelProviders":[],
        "sourceKinds":SOURCE_KINDS,"sortKey":"updated_at","sortDirection":"desc"
    })
}

pub(super) fn archive_index_covers_rollouts(
    home: &Path,
    threads: &[Value],
    mut unlisted_child_updated_at: impl FnMut(&str, &str) -> Option<u64>,
) -> bool {
    if threads
        .iter()
        .any(|thread| thread["historyMode"] != "paginated")
    {
        return false;
    }
    let by_id: HashMap<_, _> = threads
        .iter()
        .filter_map(|thread| Some((thread["id"].as_str()?, thread["updatedAt"].as_u64()?)))
        .collect();
    let by_path: HashMap<_, _> = threads
        .iter()
        .filter_map(|thread| {
            Some((
                Path::new(thread["path"].as_str()?),
                thread["updatedAt"].as_u64()?,
            ))
        })
        .collect();
    let entries = match fs::read_dir(home.join("archived_sessions")) {
        Ok(entries) => entries,
        Err(error) => return error.kind() == std::io::ErrorKind::NotFound,
    };
    for entry in entries {
        let Ok(entry) = entry else { return false };
        let Ok(kind) = entry.file_type() else {
            return false;
        };
        if kind.is_dir() {
            return false;
        }
        let path = entry.path();
        let compressed = path.extension().is_some_and(|extension| extension == "zst");
        let jsonl_path = compressed.then(|| path.with_extension(""));
        if !jsonl_path
            .as_deref()
            .unwrap_or(&path)
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            continue;
        }
        if !kind.is_file() {
            return false;
        }
        let Some(modified) = entry
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        else {
            return false;
        };
        let updated = by_path
            .get(path.as_path())
            .or_else(|| by_path.get(jsonl_path.as_deref()?))
            .copied()
            .or_else(|| {
                let metadata = rollout_metadata(&path, compressed)?;
                let id = metadata["id"].as_str()?;
                by_id.get(id).copied().or_else(|| {
                    let parent = metadata["source"]["subagent"]["thread_spawn"]["parent_thread_id"]
                        .as_str()?;
                    unlisted_child_updated_at(id, parent)
                })
            });
        if !updated.is_some_and(|updated| updated >= modified.as_secs()) {
            return false;
        }
    }
    true
}

pub(in crate::native) fn rollout_metadata(path: &Path, compressed: bool) -> Option<Value> {
    let file = fs::File::open(path).ok()?;
    let mut line = Vec::new();
    fn read_header(reader: impl Read, line: &mut Vec<u8>) -> std::io::Result<usize> {
        BufReader::new(reader)
            .take(64 * 1024)
            .read_until(b'\n', line)
    }
    if compressed {
        let decoder =
            ruzstd::decoding::StreamingDecoder::new_with_max_window_size(file, 8 * 1024 * 1024)
                .ok()?;
        read_header(decoder, &mut line).ok()?;
    } else {
        read_header(file, &mut line).ok()?;
    }
    let mut metadata: Value = serde_json::from_slice(&line).ok()?;
    if metadata["type"] != "session_meta" {
        return None;
    }
    Some(metadata["payload"].take())
}

pub(in crate::native) fn unlisted_child_updated_at(
    rpc: &mut RpcClient,
    id: &str,
    parent: &str,
) -> Option<u64> {
    let response = rpc
        .request("thread/read", &json!({"threadId":id,"includeTurns":false}))
        .ok()?;
    let thread = &response["thread"];
    if thread["id"].as_str() != Some(id)
        || thread["historyMode"] != "paginated"
        || thread["preview"] != ""
        || thread_parent_id(thread) != Some(parent)
    {
        return None;
    }
    thread["updatedAt"].as_u64()
}

pub fn read_codex_summary_at(
    config: &crate::history::HistoryConfig,
    runtime_id: &str,
    id: &str,
) -> Result<Option<Retained<(ConversationSummary, bool)>>> {
    read_codex_summary(config, runtime_id, id, false)
}

pub fn read_codex_draft_summary_at(
    config: &crate::history::HistoryConfig,
    runtime_id: &str,
    id: &str,
) -> Result<Option<Retained<(ConversationSummary, bool)>>> {
    read_codex_summary(config, runtime_id, id, true)
}

fn read_codex_summary(
    config: &crate::history::HistoryConfig,
    runtime_id: &str,
    id: &str,
    draft_only: bool,
) -> Result<Option<Retained<(ConversationSummary, bool)>>> {
    let mut rpc = codex::history_client_at(config)?;
    // With includeTurns=false, Codex reports this only after checking stored
    // metadata and live threads for the requested ID.
    let missing = format!("thread not loaded: {id}");
    let response = rpc.request_classified(
        "thread/read",
        &json!({"threadId":id,"includeTurns":false}),
        |error| {
            (error["code"].as_i64() == Some(-32600)
                && error["message"].as_str() == Some(missing.as_str()))
            .then_some("codex_thread_absent")
        },
    );
    let metadata = match response {
        Err(error) if error.code() == "codex_thread_absent" => return Ok(None),
        result => result?,
    };
    if draft_only {
        let thread = &metadata.as_ref()["thread"];
        let head = local_rollout_head(thread, id, &config.execution);
        let is_subagent = [
            &thread["source"],
            head.as_ref()
                .map(|head| &head["source"])
                .unwrap_or(&Value::Null),
        ]
        .iter()
        .any(|source| {
            source
                .as_str()
                .is_some_and(|kind| kind.to_ascii_lowercase().starts_with("subagent"))
                || source.as_object().is_some_and(|object| {
                    object
                        .keys()
                        .any(|kind| kind.to_ascii_lowercase().starts_with("subagent"))
                })
        });
        if is_subagent {
            return Ok(None);
        }
    }
    metadata
        .try_map(|metadata| {
            let thread = &metadata["thread"];
            if thread["id"].as_str() != Some(id) {
                return Err(Error::new("Codex 返回不同的原生会话"));
            }
            let archived = thread["path"].as_str().is_some_and(|path| {
                Path::new(path)
                    .components()
                    .any(|component| component.as_os_str() == "archived_sessions")
            });
            let mut summary = summary(thread, runtime_id, &config.execution)?;
            summary.native_read_state = read_state(metadata.get("readState"), runtime_id, id)?;
            Ok((summary, archived))
        })
        .map(Some)
}
