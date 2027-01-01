use super::*;
use crate::history::ContextExport;

pub fn codex_context_provider(
    config: &crate::history::HistoryConfig,
    cwd: &Path,
) -> Result<String> {
    let mut rpc = codex::history_client_at(config)?;
    let value = rpc.request("config/read", &json!({"includeLayers":false,"cwd":cwd}))?;
    Ok(value["config"]["model_provider"]
        .as_str()
        .unwrap_or("openai")
        .to_owned())
}

pub fn materialize_codex_import(
    config: &crate::history::HistoryConfig,
    id: &str,
    provider: &str,
) -> Result<()> {
    let mut rpc = codex::history_client_at_with_provider(config, Some(provider))?;
    let params = json!({"threadId":id,"excludeTurns":true,"modelProvider":provider});
    let resumed = rpc.request("thread/resume", &params)?;
    if resumed["thread"]["id"].as_str() != Some(id) {
        return Err(Error::new("Codex 返回不同的导入会话"));
    }
    rpc.shutdown();
    Ok(())
}

pub fn materialize_owned_codex_import(
    config: &crate::history::HistoryConfig,
    id: &str,
    provider: &str,
    ownership: &mut crate::import::ImportOwnership,
) -> Result<()> {
    if !ownership.owns_codex(id) {
        return Err(Error::new("导入副本所有权不属于此 Codex 会话"));
    }
    ownership.verify(config, false)?;
    let materialized = materialize_codex_import(config, id, provider);
    ownership.refresh_after_materialize(config)?;
    materialized
}

pub(crate) fn cleanup_owned_codex_import(
    config: &crate::history::HistoryConfig,
    id: &str,
    canonical_path: &str,
    ownership: &crate::import::ImportOwnership,
) -> Result<()> {
    let mut rpc = codex::history_client_at(config)?;
    let metadata = read_metadata(&mut rpc, id)?;
    if metadata["thread"]["path"].as_str() != Some(canonical_path) {
        return Err(Error::new(format!(
            "导入副本路径已改变，保留来源：{}",
            ownership.source_path().display()
        )));
    }
    ownership.verify(config, false)?;
    rpc.request("thread/delete", &json!({"threadId":id}))?;
    rpc.shutdown();
    Ok(())
}

pub fn codex_requires_portable_summary(
    config: &crate::history::HistoryConfig,
    id: &str,
) -> Result<bool> {
    let mut rpc = codex::history_client_at(config)?;
    let metadata = read_metadata(&mut rpc, id)?;
    let path = metadata["thread"]["path"]
        .as_str()
        .ok_or_else(|| Error::new("Codex 未提供上下文来源路径"))?;
    let bytes = config.execution.read_file(Path::new(path))?;
    let mut command = config.execution.python_helper(
        "codex_context.py",
        include_str!("../../../resources/codex_context.py"),
    );
    command
        .command
        .arg("--source-path")
        .arg(path)
        .arg("--home")
        .arg(&config.home)
        .arg("--requires-portable-summary");
    let result = config.execution.output_with_settings(
        command,
        Some(bytes),
        config.os_home.as_deref(),
        &config.environment_settings,
    )?;
    #[derive(Deserialize)]
    struct Inspection {
        required: bool,
    }
    let inspected: Inspection = serde_json::from_slice(&result)
        .map_err(|error| Error::new(format!("Codex 摘要能力检查返回无效结果：{error}")))?;
    Ok(inspected.required)
}

/// Older rollouts identify a user input by its ordinal within a turn.
/// Preserve the entire group so the helper can verify repeated messages.
#[derive(Default)]
struct LegacyInputs {
    turns: serde_json::Map<String, Value>,
    boundaries: serde_json::Map<String, Value>,
}

impl LegacyInputs {
    fn collect(items: &[Value], selection: ContextExport<'_>) -> Result<Self> {
        let mut inputs = Self::default();
        let mut selected: HashSet<&str> = match selection {
            ContextExport::Before(id) => HashSet::from([id]),
            ContextExport::Without(ids) => ids.iter().map(String::as_str).collect(),
            ContextExport::Full
            | ContextExport::WithSummary(_)
            | ContextExport::ThroughCodexTurn(_) => HashSet::new(),
        };
        let mut positions = Vec::new();
        for entry in items {
            let item = &entry["item"];
            if item["type"] != "userMessage" {
                continue;
            }
            let requested = item["id"].as_str().filter(|id| selected.remove(id));
            let Some(turn) = entry["turnId"].as_str() else {
                if requested.is_some() {
                    return Err(Error::new("Codex 用户消息缺少所属轮次"));
                }
                continue;
            };
            let users = inputs
                .turns
                .entry(turn.to_owned())
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .expect("legacy users");
            if let Some(id) = requested {
                positions.push((id, turn, users.len()));
            }
            users.push(item.clone());
        }
        if !selected.is_empty() {
            return Err(Error::new("Codex 原生用户消息已改变"));
        }
        for (id, turn, ordinal) in positions {
            inputs.boundaries.insert(
                id.to_owned(),
                json!({"turnId":turn,"ordinal":ordinal,"users":inputs.turns[turn]}),
            );
        }
        Ok(inputs)
    }
}

pub(crate) fn export_codex_context(
    config: &crate::history::HistoryConfig,
    id: &str,
    selection: ContextExport<'_>,
) -> Result<Retained<crate::import::Context>> {
    let mut rpc = codex::history_client_at(config)?;
    let metadata = read_metadata(&mut rpc, id)?;
    let thread = &metadata["thread"];
    let path = thread["path"]
        .as_str()
        .ok_or_else(|| Error::new("Codex 未提供上下文来源路径"))?;
    let bytes = config.execution.read_file(Path::new(path))?;
    let mut legacy_retention = None;
    let mut legacy = LegacyInputs::default();
    if thread["historyMode"] == "legacy" {
        let read = rpc.request("thread/read", &json!({"threadId":id,"includeTurns":true}))?;
        let ((items, _), retention) = read
            .try_map(|mut read| legacy_history(&mut read["thread"], id))?
            .into_parts();
        legacy = LegacyInputs::collect(&items, selection)?;
        legacy_retention = Some(retention);
    }
    let mut command = config.execution.python_helper(
        "codex_context.py",
        include_str!("../../../resources/codex_context.py"),
    );
    command
        .command
        .arg("--source-path")
        .arg(path)
        .arg("--home")
        .arg(&config.home);

    let portable_summary = match selection {
        ContextExport::Full => None,
        ContextExport::WithSummary(text) => Some(text),
        ContextExport::Before(id) => {
            command.command.arg("--before-message-id").arg(id);
            None
        }
        ContextExport::ThroughCodexTurn(id) => {
            command.command.arg("--through-turn-id").arg(id);
            None
        }
        ContextExport::Without(ids) => {
            command
                .command
                .arg("--without-message-ids")
                .arg(serde_json::to_string(ids).map_err(|error| Error::new(error.to_string()))?);
            None
        }
    };
    let bytes = if !legacy.turns.is_empty() || portable_summary.is_some() {
        command.command.arg("--request-envelope");
        serde_json::to_vec(&json!({
            "rollout":String::from_utf8(bytes).map_err(|error| Error::new(error.to_string()))?,
            "legacyBoundaries":legacy.boundaries,
            "legacyTurns":legacy.turns,
            "portableSummary":portable_summary,
        }))
        .map_err(|error| Error::new(error.to_string()))?
    } else {
        bytes
    };
    let output = config.execution.output_with_settings(
        command,
        Some(bytes),
        config.os_home.as_deref(),
        &config.environment_settings,
    )?;
    if output.starts_with(b"{\"errorCode\"")
        && let Ok(response) = serde_json::from_slice::<Value>(&output)
        && response["errorCode"].as_str() == Some("portable_summary_required")
    {
        return Err(Error::with_code(
            "Codex encrypted history requires an explicit portable summary before handoff",
            "portable_summary_required",
        ));
    }
    let context = selection.parse(&output)?;
    let (_, mut retention) = metadata.into_parts();
    if let Some(legacy) = legacy_retention {
        retention = retention.merge(legacy);
    }
    Ok(Retained::from_parts(context, retention))
}

#[test]
fn repeated_user_input_is_located_in_the_complete_turn_by_native_id() {
    let items = ["first", "second", "last"].map(|id| {
        json!({
            "turnId": "turn", "item": {"type":"userMessage", "id":id, "text":"repeat"}
        })
    });
    let ids = ["second".to_owned(), "first".to_owned(), "second".to_owned()];
    let inputs = LegacyInputs::collect(&items, ContextExport::Without(&ids)).unwrap();
    assert_eq!(inputs.boundaries.len(), 2);
    assert_eq!(inputs.boundaries["second"]["ordinal"], 1);
    assert_eq!(inputs.boundaries["first"]["users"][2]["id"], "last");
    assert!(LegacyInputs::collect(&items, ContextExport::Before("not-a-user-id")).is_err());
}
