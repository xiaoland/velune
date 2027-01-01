use super::*;
use crate::execution::ExecutionTarget;
use std::path::PathBuf;

#[derive(Deserialize)]
struct HistoryBase {
    thread_id: String,
    end_byte_offset: u64,
    end_ordinal_exclusive: u64,
}

#[derive(Default)]
struct Segment {
    id: Option<String>,
    base: Option<HistoryBase>,
    turns: HashMap<String, RolloutTurn>,
}

pub(super) fn read_rollout_at(
    rpc: &mut RpcClient,
    execution: &ExecutionTarget,
    thread: &Value,
    native_turns: &[Value],
    selected: Option<&HashSet<&str>>,
    include_settings: bool,
) -> HashMap<String, RolloutTurn> {
    read_lineage(
        execution,
        thread,
        native_turns,
        selected,
        include_settings,
        |id| {
            let metadata = read_metadata(rpc, id).ok()?;
            Some(PathBuf::from(metadata["thread"]["path"].as_str()?))
        },
    )
}

// A paginated fork may contain only session_meta and settings. The server
// owns path resolution. The child's history_base owns the exact prefix.
pub(super) fn read_lineage(
    execution: &ExecutionTarget,
    thread: &Value,
    native_turns: &[Value],
    selected: Option<&HashSet<&str>>,
    include_settings: bool,
    mut parent_path: impl FnMut(&str) -> Option<PathBuf>,
) -> HashMap<String, RolloutTurn> {
    // The server can still return native items when a rollout is unavailable.
    // Without the inherited inputs, an untagged answer cannot prove a retry.
    let incomplete = |mut turns: HashMap<String, RolloutTurn>| {
        for turn in native_turns {
            if turn["turnTrigger"].is_null()
                && let Some(id) = turn["id"].as_str()
            {
                turns.entry(id.to_owned()).or_insert_with(|| RolloutTurn {
                    origin: TurnOrigin::Independent,
                    ..Default::default()
                });
            }
        }
        turns
    };
    let load = |path: &Path, base: Option<&HistoryBase>| {
        let compressed = path.extension().is_some_and(|ext| ext == "zst");
        let limit = base.map(|b| b.end_byte_offset);
        let file: Box<dyn Read> = if execution.is_local() {
            Box::new(fs::File::open(path).ok()?)
        } else {
            let bytes = execution
                .read_file_up_to(path, limit.filter(|_| !compressed))
                .ok()?;
            Box::new(Cursor::new(bytes))
        };
        let decoded: Box<dyn Read> = if compressed {
            Box::new(
                ruzstd::decoding::StreamingDecoder::new_with_max_window_size(file, 8 * 1024 * 1024)
                    .ok()?,
            )
        } else {
            file
        };
        let reader = BufReader::new(decoded.take(limit.unwrap_or(u64::MAX)));
        read_segment(reader, selected, include_settings, base)
    };
    let Some(mut current) = thread["path"]
        .as_str()
        .and_then(|path| load(Path::new(path), None))
    else {
        return if thread["historyMode"] == "paginated"
            && catalog::thread_fork_parent(thread).is_some()
        {
            incomplete(HashMap::new())
        } else {
            HashMap::new()
        };
    };
    if current.base.is_none() {
        return current.turns;
    }
    let Some(id) = current.id.filter(|id| thread["id"] == id.as_str()) else {
        return incomplete(HashMap::new());
    };
    let mut seen = HashSet::from([id]);
    while let Some(base) = current.base.take() {
        let parent = seen
            .insert(base.thread_id.clone())
            .then(|| parent_path(&base.thread_id))
            .flatten()
            .and_then(|path| load(&path, Some(&base)))
            .filter(|segment| segment.id.as_ref() == Some(&base.thread_id));
        let Some(parent) = parent else {
            return incomplete(current.turns);
        };
        for (id, turn) in parent.turns {
            current.turns.entry(id).or_insert(turn);
        }
        current.base = parent.base;
    }
    current.turns
}

pub(super) fn read_rollout_turns(
    lines: impl BufRead,
    selected: Option<&HashSet<&str>>,
    include_settings: bool,
) -> HashMap<String, RolloutTurn> {
    read_segment(lines, selected, include_settings, None)
        .map(|segment| segment.turns)
        .unwrap_or_default()
}

fn read_segment(
    mut lines: impl BufRead,
    selected: Option<&HashSet<&str>>,
    include_settings: bool,
    expected: Option<&HistoryBase>,
) -> Option<Segment> {
    let mut line = Vec::new();
    let mut segment = Segment::default();
    let turns = &mut segment.turns;
    let mut remaining = expected.map(|base| base.end_byte_offset);
    let mut counted: Option<String> = None;
    let mut inputs = crate::native::codex_messages::InputScan::default();
    let mut ordinal = 0;
    let mut provider = None;
    loop {
        ordinal += 1;
        line.clear();
        let read = lines.read_until(b'\n', &mut line).ok()?;
        if read == 0 {
            return remaining.is_none_or(|bytes| bytes == 0).then_some(segment);
        }
        if let Some(bytes) = remaining.as_mut() {
            *bytes = bytes.checked_sub(read as u64)?;
            if *bytes == 0 {
                let last: Value = serde_json::from_slice(&line).ok()?;
                if line.last() != Some(&b'\n')
                    || last["ordinal"].as_u64()?.checked_add(1)? != expected?.end_ordinal_exclusive
                {
                    return None;
                }
            }
        }
        if ordinal == 1
            && let Ok(mut header) = serde_json::from_slice::<Value>(&line)
            && header["type"] == "session_meta"
        {
            let payload = &mut header["payload"];
            segment.id = payload["id"]
                .as_str()
                .or_else(|| payload["session_id"].as_str())
                .map(str::to_owned);
            provider = payload["model_provider"]
                .as_str()
                .filter(|id| !id.is_empty())
                .map(str::to_owned);
            if !payload["history_base"].is_null() {
                segment.base = Some(serde_json::from_value(payload["history_base"].take()).ok()?);
            }
            continue;
        }
        let Ok(line) = std::str::from_utf8(&line) else {
            continue;
        };
        let agent_input = inputs.interested(line);
        if !agent_input
            && ![
                "\"task_started\"",
                "\"turn_context\"",
                "\"token_usage_record\"",
                "\"token_count\"",
            ]
            .iter()
            .any(|kind| line.contains(kind))
        {
            continue;
        }
        if !agent_input
            && counted.is_none()
            && let Some(selected) = selected
            && !selected.iter().any(|id| line.contains(id))
            && !line.contains('\\')
            && !(include_settings && line.contains("\"turn_context\""))
        {
            if line.contains("\"turn_context\"") || line.contains("\"task_started\"") {
                inputs = Default::default();
            }
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(input) = inputs.observe(&record, ordinal - 1) {
            let turn = input["turnId"].as_str().expect("agent input turn");
            if selected.is_none_or(|ids| ids.contains(turn)) {
                turns.entry(turn.to_owned()).or_default().inputs.push(input);
            }
            continue;
        }
        if let Some(turn) = inputs.additional_context_turn(&record) {
            if selected.is_none_or(|ids| ids.contains(turn)) {
                turns.entry(turn.to_owned()).or_default().origin = TurnOrigin::Independent;
            }
            continue;
        }
        let payload = &record["payload"];
        if record["type"] == "event_msg" && payload["type"] == "token_count" {
            if let Some(usage) = counted
                .as_ref()
                .and_then(|turn| turns.get_mut(turn))
                .and_then(|turn| turn.usage.as_mut())
            {
                let info = &payload["info"];
                usage.context_window = info["model_context_window"]
                    .as_u64()
                    .or(usage.context_window);
                let limits = rate_limits(
                    &payload["rate_limits"],
                    "used_percent",
                    "window_minutes",
                    "resets_at",
                );
                if !limits.is_empty() {
                    usage.rate_limits = limits;
                }
            }
            continue;
        }
        let Some(turn) = payload["turn_id"].as_str() else {
            continue;
        };
        let usage_total =
            record["type"] == "token_usage_record" && payload["turn_token_usage"].is_object();
        if selected.is_some_and(|ids| !ids.contains(turn))
            && !(include_settings && record["type"] == "turn_context")
        {
            if usage_total {
                counted = None;
            }
            continue;
        }
        let entry = turns.entry(turn.to_owned()).or_default();
        let text = |value: &Value| value.as_str().filter(|v| !v.is_empty()).map(str::to_owned);
        match record["type"].as_str() {
            Some("event_msg") if payload["type"] == "task_started" => {
                let attribution = &payload["turn_attribution"];
                entry.origin = if attribution["initiating_agent_path"].is_null() {
                    TurnOrigin::from_tag(&attribution["turn_trigger"])
                } else {
                    TurnOrigin::Independent
                };
            }
            Some("turn_context") => {
                let model =
                    text(&payload["model"]).map(|model| match text(&payload["service_tier"]) {
                        Some(tier) => {
                            velune_conversation::model_variant::codex_speed_model(&model, &tier)
                        }
                        None => model,
                    });
                let model_provider = text(&payload["model_provider"]).or_else(|| provider.clone());
                let model_selection = model
                    .as_ref()
                    .zip(model_provider.as_ref())
                    .filter(|(_, provider)| provider.as_str() != "velune")
                    .map(
                        |(model, provider)| crate::conversation::ModelSelection::Native {
                            provider_id: Some(provider.clone()),
                            model_id: model.clone(),
                        },
                    );
                entry.settings = TurnSettings {
                    runtime_id: None,
                    model,
                    effort: text(&payload["effort"]).or_else(|| {
                        text(&payload["collaboration_mode"]["settings"]["reasoning_effort"])
                    }),
                    permission_mode: permission_mode(payload),
                    model_selection,
                    model_provider,
                };
            }
            Some("token_usage_record") if usage_total => {
                let mut usage = codex_usage(&payload["turn_token_usage"], ROLLOUT_KEYS);
                usage.context_tokens = context_tokens(&payload["usage"], ROLLOUT_KEYS);
                if let Some(previous) = &entry.usage {
                    usage.context_window = previous.context_window;
                    usage.rate_limits = previous.rate_limits.clone();
                }
                entry.usage = Some(usage);
                counted = Some(turn.to_owned());
            }
            _ => {}
        }
    }
}
