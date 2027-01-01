use super::*;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum TurnOrigin {
    #[default]
    Unspecified,
    Resume,
    Independent,
}

impl TurnOrigin {
    pub(super) fn from_tag(trigger: &Value) -> Self {
        if trigger.is_null() {
            Self::Unspecified
        } else if trigger == codex::RESUME_TRIGGER {
            Self::Resume
        } else {
            Self::Independent
        }
    }

    pub(super) fn resolve(turn: &Value, rollout: Option<&RolloutTurn>) -> Self {
        let raw = rollout.map(|t| t.origin).unwrap_or_default();
        match (Self::from_tag(&turn["turnTrigger"]), raw) {
            (Self::Independent, _) | (_, Self::Independent) => Self::Independent,
            (Self::Resume, _) | (_, Self::Resume) => Self::Resume,
            _ => Self::Unspecified,
        }
    }
}

pub(super) fn project_history(
    items: &[Value],
    native_turns: &[Value],
    turns: &HashMap<String, RolloutTurn>,
    runtime_id: &str,
) -> Result<(Vec<Message>, Executions)> {
    #[derive(Default)]
    struct ProjectedTurn {
        end: usize,
        maintenance: bool,
        agent_input: bool,
        last_user: Option<usize>,
        items: Vec<String>,
        error: Option<String>,
    }
    let mut projected = HashMap::new();
    for (index, entry) in items.iter().enumerate() {
        if let Some(id) = entry["turnId"].as_str() {
            let turn = projected.entry(id).or_insert_with(|| ProjectedTurn {
                maintenance: true,
                ..Default::default()
            });
            turn.end = index + 1;
            turn.agent_input |= entry["item"]["type"] == "agentInput";
            turn.maintenance &= entry["item"]["type"] == "contextCompaction";
        }
    }
    let mut errors: HashMap<usize, Vec<Message>> = HashMap::new();
    let mut end = 0;
    for turn in native_turns {
        let id = turn["id"].as_str();
        if let Some(position) = id.and_then(|id| projected.get(id)) {
            end = position.end;
        }
        if let Some(message) = codex::project_turn_error(turn)? {
            if let Some(id) = id {
                projected.entry(id).or_default().error = Some(message.id.clone());
            }
            errors.entry(end).or_default().push(message);
        }
    }
    let mut messages = Vec::new();
    for (index, entry) in items.iter().enumerate() {
        messages.extend(errors.remove(&index).unwrap_or_default());
        if let Some(mut message) = codex::project_item(&entry["item"], runtime_id) {
            message.timestamp_unix_ms = entry["startedAtMs"]
                .as_i64()
                .or_else(|| entry["completedAtMs"].as_i64());
            let id = entry["turnId"].as_str();
            if let Some(turn) = id.and_then(|id| projected.get_mut(id)) {
                turn.items.push(message.id.clone());
                if message.role == MessageRole::User {
                    turn.last_user = Some(messages.len());
                }
            }
            if message.role == MessageRole::User {
                message.branch_point = id.map(str::to_owned);
                let turn = id.and_then(|id| turns.get(id));
                message.turn_settings = Some(turn.map(|t| t.settings.clone()).unwrap_or_default());
            }
            messages.push(message);
        }
    }
    messages.extend(errors.remove(&items.len()).unwrap_or_default());
    let mut last_user = None;
    let mut executions = Executions::default();
    for turn in native_turns {
        let id = turn["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| Error::new("Codex 轮次缺少身份"))?;
        let projection = projected.remove(id).unwrap_or_default();
        let has_output = !projection.items.is_empty();
        let mut ids = projection.items;
        ids.extend(projection.error);
        let rollout = turns.get(id);
        let usage = rollout.and_then(|turn| turn.usage.as_ref());
        let outcome = codex::turn_outcome(turn["status"].as_str());
        let run = ExecutionRun {
            native_id: id.into(),
            outcome,
        };
        // A steer during a resumed run adds a user item but does not start
        // new work. Only old, untagged runs need the input-free heuristic.
        let continuation = match TurnOrigin::resolve(turn, rollout) {
            TurnOrigin::Resume => true,
            TurnOrigin::Independent => false,
            TurnOrigin::Unspecified => projection.last_user.is_none() && has_output,
        };
        if continuation
            && !projection.maintenance
            && !projection.agent_input
            && let Some(previous) = executions.records.last_mut()
            && previous.kind != ExecutionKind::ContextMaintenance
            && matches!(
                previous.outcome,
                Some(TurnOutcome::Cancelled | TurnOutcome::Failed)
            )
        {
            last_user = projection.last_user.or(last_user);
            if let (Some(index), Some(usage)) = (last_user, usage) {
                match &mut messages[index].turn_usage {
                    Some(total) => total.add(usage),
                    total => *total = Some(usage.clone()),
                }
            }
            previous.message_ids.extend(ids);
            previous.outcome = outcome;
            previous.runs.push(run);
            continue;
        }
        let kind = if let Some(index) = projection.last_user {
            messages[index].turn_usage = usage.cloned();
            last_user = Some(index);
            ExecutionKind::UserTurn
        } else if projection.maintenance {
            if let (Some(index), Some(usage)) = (last_user, usage) {
                let total = messages[index]
                    .turn_usage
                    .get_or_insert_with(TurnUsage::default);
                total.context_tokens = usage.context_tokens.or(total.context_tokens);
                total.context_window = usage.context_window.or(total.context_window);
            }
            ExecutionKind::ContextMaintenance
        } else {
            last_user = None;
            ExecutionKind::Independent
        };
        executions.records.push(ExecutionRecord {
            id: id.into(),
            kind,
            message_ids: ids,
            outcome,
            membership: crate::conversation::ExecutionMembership::Native,
            replay_through: None,
            runs: vec![run],
        });
    }
    Ok((messages, executions))
}
