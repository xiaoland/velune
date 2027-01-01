use super::*;

const MAX_HISTORY_CURSOR_BYTES: usize = 4096;
const MAX_WINDOW_TURNS: usize = 128;
const WINDOW_ITEM_PAGE_SIZE: usize = 50;

pub(crate) fn read_codex_history_page_at(
    config: &crate::history::HistoryConfig,
    runtime_id: &str,
    id: &str,
    request: &HistoryPageRequest,
    known_revision: Option<&str>,
) -> Result<HistoryPageRead<Retained<CodexHistoryPage>>> {
    let before = request.before();
    if before.is_some_and(|cursor| !valid_history_cursor(cursor)) {
        return Err(Error::new("Codex 历史分页游标无效"));
    }
    let mut rpc = codex::history_client_at(config)?;
    let metadata = read_metadata(&mut rpc, id)?;
    let thread = &metadata["thread"];
    let mode = thread["historyMode"].as_str();
    if !matches!(mode, Some("paginated" | "legacy")) {
        return Err(Error::new("Codex 返回未知的历史契约"));
    }
    // A child has no independent page cursor. Its first read already owns the
    // exact thread metadata and the RPC process needed for the complete history.
    if thread_parent_id(thread).is_some() {
        if !matches!(request, HistoryPageRequest::Transcript { before: None }) {
            return Ok(HistoryPageRead::Unavailable);
        }
        let Some(read) = complete_history(
            &mut rpc,
            &config.execution,
            runtime_id,
            id,
            metadata,
            known_revision,
        )?
        else {
            return Ok(HistoryPageRead::Unchanged);
        };
        return Ok(HistoryPageRead::Loaded(read.map(|read| {
            let (summary, history) = read.value;
            CodexHistoryPage {
                summary,
                history,
                older_cursor: None,
                turn_settings_head: None,
                thread_usage: None,
                file_revision: read.revision,
            }
        })));
    }
    if mode == Some("legacy") || (before.is_none() && thread["status"]["type"] == "active") {
        return Ok(HistoryPageRead::Unavailable);
    }
    let file_revision = if before.is_none() {
        remote_history_revision(&config.execution, thread)?
    } else {
        None
    };
    if known_revision.is_some() && file_revision.as_deref() == known_revision {
        return Ok(HistoryPageRead::Unchanged);
    }

    let mut cursor = PageCursor::starting_at(before);
    let Some(window) = load_window(
        &mut rpc,
        id,
        &mut cursor,
        &config.execution,
        thread,
        before.is_none(),
    )?
    else {
        return Ok(HistoryPageRead::Unavailable);
    };
    // Reading older model settings is a lookback, not a page delivered to the caller.
    let older_cursor = cursor.next.clone();
    let (
        TurnWindow {
            native_turns,
            items,
            turns,
        },
        retention,
    ) = window.into_parts();
    let mut history = history_projection(runtime_id, id, &metadata, &items, &native_turns, &turns)?;
    history.can_resume &= before.is_none();
    if before.is_some() {
        // The newest turn of an older page is not the conversation's newest turn.
        history.pending_interactions.clear();
    }
    let turn_settings_head = if before.is_none() {
        Some(head_settings(
            &mut rpc,
            &mut cursor,
            runtime_id,
            id,
            &history,
            &turns,
            &turn_ids(&native_turns),
        )?)
    } else {
        None
    };
    let mut summary = summary(thread, runtime_id, &config.execution)?;
    if older_cursor.is_none() && summary.initiator.is_none() {
        summary.initiator = ConversationInitiator::from_history_start(&history.messages);
    }
    summary.native_read_state = history.native_read_state.clone();
    tracing::info!(
        target: "velune_agent_runtime",
        event = "history_native_resolution",
        phase = "read_page",
        runtime_family = "codex",
        native_turns = native_turns.len(),
        native_items = items.len(),
        projected_messages = history.messages.len(),
        older = older_cursor.is_some()
    );
    let thread_usage = if before.is_none() {
        thread["path"]
            .as_str()
            .and_then(|path| read_thread_usage(&config.execution, path))
    } else {
        None
    };
    let (_, metadata_retention) = metadata.into_parts();
    Ok(HistoryPageRead::Loaded(Retained::from_parts(
        CodexHistoryPage {
            summary,
            history,
            older_cursor,
            turn_settings_head,
            thread_usage,
            file_revision,
        },
        metadata_retention.merge(retention),
    )))
}

struct TurnWindow {
    native_turns: Vec<Value>,
    items: Vec<Value>,
    turns: HashMap<String, RolloutTurn>,
}

fn turn_ids(native: &[Value]) -> HashSet<&str> {
    native
        .iter()
        .filter_map(|turn| turn["id"].as_str())
        .collect()
}

/// Keep a resumed run with the input that started the work, even when
/// someone steered it and the server reports a second user item.
fn load_window(
    rpc: &mut RpcClient,
    id: &str,
    cursor: &mut PageCursor,
    execution: &crate::execution::ExecutionTarget,
    thread: &Value,
    include_settings: bool,
) -> Result<Option<Retained<TurnWindow>>> {
    let mut seen_turns = HashSet::new();
    let mut native_turns = Vec::new();
    let mut groups = Vec::new();
    let mut rollout = None;
    let mut expanded = false;
    let mut retention = DataRetention::default();
    loop {
        let turns = cursor.turns(rpc, id, 1)?;
        let (mut turns, turn_retention) = turns.into_parts();
        let Some(turn) = turns.pop() else {
            break;
        };
        let turn_id = turn["id"]
            .as_str()
            .filter(|id| !id.is_empty() && seen_turns.insert((*id).to_owned()))
            .ok_or_else(|| Error::new("Codex 历史分页的轮次身份无效"))?;
        if turn["status"] == "inProgress" {
            return Ok(None);
        }
        let (items, item_retention) = window_turn_items(rpc, id, turn_id)?.into_parts();
        retention = retention.merge(turn_retention).merge(item_retention);
        native_turns.push(turn);
        let mut users = items
            .iter()
            .filter_map(|entry| {
                let item = &entry["item"];
                let id = item["id"].as_str()?;
                (item["type"] == "userMessage" && !id.is_empty()).then_some(id)
            })
            .peekable();
        if users.peek().is_some() || cursor.next.is_none() {
            let turns = rollout.get_or_insert_with(|| {
                let selected = (!expanded).then(|| turn_ids(&native_turns));
                read_rollout_at(
                    rpc,
                    execution,
                    thread,
                    &native_turns,
                    selected.as_ref(),
                    include_settings,
                )
            });
            let turn = native_turns.last().expect("just added a native turn");
            let raw = turn["id"].as_str().and_then(|id| turns.get(id));
            let starts_work = TurnOrigin::resolve(turn, raw) != TurnOrigin::Resume
                && users
                    .any(|id| raw.is_none_or(|t| !t.inputs.iter().any(|v| v["item"]["id"] == id)));
            if cursor.next.is_none() || starts_work {
                groups.push(items);
                break;
            }
            // Only the unusual cross-window case needs a second scan. Reuse
            // that scan across any number of consecutive resumed turns.
            if !expanded {
                expanded = true;
                rollout = None;
            }
        }
        groups.push(items);
        if native_turns.len() == MAX_WINDOW_TURNS {
            return Ok(None);
        }
    }

    native_turns.reverse();
    let items = groups.into_iter().rev().flatten().collect();
    Ok(Some(Retained::from_parts(
        TurnWindow {
            native_turns,
            items,
            turns: rollout.unwrap_or_default(),
        },
        retention,
    )))
}

fn head_settings(
    rpc: &mut RpcClient,
    cursor: &mut PageCursor,
    runtime_id: &str,
    id: &str,
    history: &History,
    turns: &HashMap<String, RolloutTurn>,
    selected: &HashSet<&str>,
) -> Result<crate::conversation::HeadTurnSettings> {
    let mut settings = crate::conversation::HeadTurnSettings::default();
    let need_older_model = !history
        .messages
        .iter()
        .filter_map(|message| message.turn_settings.as_ref())
        .any(|turn| turn.model.is_some() || turn.model_selection.is_some());
    if need_older_model
        && turns
            .iter()
            .any(|(id, turn)| !selected.contains(id.as_str()) && turn.settings.model.is_some())
    {
        while cursor.next.is_some() {
            let native = cursor.turns(rpc, id, 50)?;
            if let Some(model) = native.iter().find_map(|turn| {
                turns
                    .get(turn["id"].as_str()?)
                    .map(|turn| &turn.settings)
                    .filter(|turn| turn.model.is_some())
            }) {
                settings.record(model.clone(), runtime_id);
                break;
            }
        }
    }
    for message in &history.messages {
        if message.role == MessageRole::User {
            settings.record(
                message.turn_settings.clone().unwrap_or_default(),
                runtime_id,
            );
        }
    }
    Ok(settings)
}

fn valid_history_cursor(cursor: &str) -> bool {
    !cursor.is_empty() && cursor.len() <= MAX_HISTORY_CURSOR_BYTES
}

#[derive(Default)]
struct PageCursor {
    next: Option<String>,
    seen: HashSet<String>,
}

impl PageCursor {
    fn starting_at(before: Option<&str>) -> Self {
        Self {
            next: before.map(str::to_owned),
            seen: before.into_iter().map(str::to_owned).collect(),
        }
    }

    fn turns(
        &mut self,
        rpc: &mut RpcClient,
        thread_id: &str,
        limit: usize,
    ) -> Result<Retained<Vec<Value>>> {
        self.read(
            rpc,
            "thread/turns/list",
            json!({"threadId":thread_id,"sortDirection":"desc","itemsView":"notLoaded"}),
            limit,
        )
    }

    fn read(
        &mut self,
        rpc: &mut RpcClient,
        method: &str,
        mut params: Value,
        limit: usize,
    ) -> Result<Retained<Vec<Value>>> {
        params["limit"] = json!(limit);
        params["cursor"] = json!(self.next);
        let mut page = rpc.request(method, &params)?;
        page.settle_history_page();
        let (page, retention) = page.into_parts();
        let Value::Object(mut page) = page else {
            return Err(Error::new("Codex 历史分页缺少内容"));
        };
        let Some(Value::Array(data)) = page.remove("data") else {
            return Err(Error::new("Codex 历史分页缺少内容"));
        };
        if data.len() > limit {
            return Err(Error::new("Codex 历史分页超出请求范围"));
        }
        self.next = match page.remove("nextCursor") {
            None | Some(Value::Null) => None,
            Some(Value::String(cursor))
                if valid_history_cursor(&cursor)
                    && !data.is_empty()
                    && self.seen.insert(cursor.clone()) =>
            {
                Some(cursor)
            }
            _ => return Err(Error::new("Codex 历史分页游标无效")),
        };
        Ok(Retained::from_parts(data, retention))
    }
}
fn window_turn_items(rpc: &mut RpcClient, id: &str, turn_id: &str) -> Result<Retained<Vec<Value>>> {
    let mut cursor = PageCursor::default();
    let mut items = Vec::new();
    let mut retention = DataRetention::default();
    loop {
        let entries = cursor.read(
            rpc,
            "thread/items/list",
            json!({"threadId":id,"turnId":turn_id,"sortDirection":"asc"}),
            WINDOW_ITEM_PAGE_SIZE,
        )?;
        if entries.iter().any(|entry| entry["turnId"] != turn_id) {
            return Err(Error::new("Codex 历史分页返回不同轮次的条目"));
        }
        let (entries, page_retention) = entries.into_parts();
        items.extend(entries);
        retention = retention.merge(page_retention);
        if cursor.next.is_none() {
            return Ok(Retained::from_parts(items, retention));
        }
    }
}
