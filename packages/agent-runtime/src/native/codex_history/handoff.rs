use super::*;

pub fn codex_thread_model(
    config: &crate::history::HistoryConfig,
    id: &str,
) -> Result<Retained<(String, String)>> {
    let mut rpc = codex::history_client_at(config)?;
    let metadata = read_metadata(&mut rpc, id)?;
    metadata.try_map(|metadata| {
        let thread = &metadata["thread"];
        let provider = thread["modelProvider"]
            .as_str()
            .filter(|provider| !provider.is_empty())
            .ok_or_else(|| Error::new("Codex 未返回会话当前 provider"))?;
        let model = thread["model"]
            .as_str()
            .filter(|model| !model.is_empty())
            .ok_or_else(|| Error::new("Codex 未返回会话当前模型"))?;
        Ok((model.to_owned(), provider.to_owned()))
    })
}

pub fn codex_models_for_provider(
    config: &crate::history::HistoryConfig,
    provider: &str,
) -> Result<Retained<Vec<ModelOption>>> {
    if provider.trim().is_empty() {
        return Err(Error::with_code("Codex provider is empty", "invalid_input"));
    }
    #[derive(Deserialize)]
    struct Tier {
        id: String,
        name: String,
    }
    let mut rpc = codex::history_client_at_with_provider(config, Some(provider))?;
    pages(
        &mut rpc,
        "model/list",
        json!({"limit":100,"includeHidden":false}),
    )?
    .try_map(|models| {
        let mut options = Vec::new();
        for model in &models {
            let id = model["model"]
                .as_str()
                .ok_or_else(|| Error::new("Codex 模型缺少身份"))?;
            let name = model["displayName"].as_str().unwrap_or(id).to_owned();
            let efforts = model["supportedReasoningEfforts"].as_array().map(|levels| {
                levels
                    .iter()
                    .filter_map(|effort| effort["reasoningEffort"].as_str().map(str::to_owned))
                    .collect::<Vec<_>>()
            });
            options.push(ModelOption {
                model: RuntimeModel {
                    provider_id: Some(provider.to_owned()),
                    id: id.to_owned(),
                    name: name.clone(),
                },
                reasoning_efforts: efforts.clone(),
                is_default: model["isDefault"] == true,
            });
            let tiers = model
                .get("serviceTiers")
                .cloned()
                .map(serde_json::from_value::<Vec<Tier>>)
                .transpose()
                .map_err(|error| Error::new(format!("Codex 速度档位目录格式无效：{error}")))?
                .unwrap_or_default();
            options.extend(
                tiers
                    .into_iter()
                    .filter(|tier| !tier.id.is_empty())
                    .map(|tier| ModelOption {
                        model: RuntimeModel {
                            provider_id: Some(provider.to_owned()),
                            id: velune_conversation::model_variant::codex_speed_model(id, &tier.id),
                            name: format!("{name}（{}）", tier.name),
                        },
                        reasoning_efforts: efforts.clone(),
                        is_default: false,
                    }),
            );
        }
        Ok(options)
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandoffSummaryRecovery {
    Archived,
    NotFound,
    RetainedChanged,
    RetainedUnverified,
}

pub fn verify_codex_handoff_summary_source(
    config: &crate::history::HistoryConfig,
    source_native_id: &str,
    source_provider_id: &str,
    source_model_id: &str,
    source_turn_id: &str,
    expected_fingerprint: &str,
) -> Result<bool> {
    if config.kind != crate::version::RuntimeKind::Codex166 {
        return Err(Error::with_code(
            "handoff summary verification is only supported for Codex",
            "unsupported",
        ));
    }
    let mut rpc = codex::history_client_at(config)?;
    let metadata = read_metadata(&mut rpc, source_native_id)?;
    let Some(path) = metadata["thread"]["path"].as_str() else {
        return Ok(false);
    };
    let source_model_base = velune_conversation::model_variant::split_codex_speed(source_model_id)
        .map(|(model, _)| model)
        .unwrap_or_else(|| source_model_id.to_owned());
    if metadata["thread"]["model"].as_str() != Some(source_model_base.as_str())
        || metadata["thread"]["modelProvider"].as_str() != Some(source_provider_id)
    {
        return Ok(false);
    }
    let turns = rpc.request(
        "thread/turns/list",
        &json!({"threadId":source_native_id,"limit":1,"sortDirection":"desc","itemsView":"notLoaded"}),
    )?;
    let Some(turn) = turns["data"].as_array().and_then(|turns| turns.first()) else {
        return Ok(false);
    };
    let turn_id = turn["id"].as_str().or_else(|| turn["turnId"].as_str());
    if turn_id != Some(source_turn_id) || turn["status"].as_str() == Some("inProgress") {
        return Ok(false);
    }
    let fingerprint = config
        .execution
        .read_file(Path::new(path))
        .map(|bytes| format!("{:x}", Sha256::digest(bytes)))?;
    Ok(fingerprint == expected_fingerprint)
}

pub fn recover_codex_handoff_summary(
    config: &crate::history::HistoryConfig,
    source_native_id: &str,
    work_id: &str,
    expected_temporary_thread_id: Option<&str>,
    expected_temporary_fingerprint: Option<&str>,
) -> Result<HandoffSummaryRecovery> {
    if config.kind != crate::version::RuntimeKind::Codex166 {
        return Err(Error::with_code(
            "handoff summary recovery is only supported for Codex",
            "unsupported",
        ));
    }
    let marker = format!("velune_handoff_summary:{work_id}");
    let belongs_to_source = |thread: &Value| {
        thread["threadSource"].as_str() == Some(marker.as_str())
            && ["forkedFromThreadId", "forkedFromId", "forkedFrom"]
                .iter()
                .any(|field| thread[*field].as_str() == Some(source_native_id))
    };
    let mut rpc = codex::history_client_at(config)?;
    let mut candidate_pages = Vec::new();
    let mut candidate_ids = HashSet::new();
    for archived in [false, true] {
        let threads = pages(
            &mut rpc,
            "thread/list",
            json!({
                "limit":100,"archived":archived,"modelProviders":[],
                "sourceKinds":SOURCE_KINDS,"sortKey":"created_at","sortDirection":"desc"
            }),
        )?;
        candidate_pages.push(threads.map(|threads| {
            threads
                .into_iter()
                .filter(|thread| {
                    let id = thread["id"].as_str();
                    belongs_to_source(thread)
                        && id.is_some_and(|id| candidate_ids.insert(id.to_owned()))
                })
                .collect::<Vec<_>>()
        }));
    }
    let candidates: Vec<&Value> = candidate_pages
        .iter()
        .flat_map(|page| page.iter())
        .collect();
    if candidates.is_empty() {
        return Ok(HandoffSummaryRecovery::NotFound);
    }
    if candidates.len() != 1 {
        return Ok(HandoffSummaryRecovery::RetainedUnverified);
    }
    let Some(id) = candidates[0]["id"].as_str() else {
        return Ok(HandoffSummaryRecovery::RetainedUnverified);
    };
    if expected_temporary_thread_id.is_some_and(|expected| expected != id) {
        return Ok(HandoffSummaryRecovery::RetainedChanged);
    }
    let Some(expected_fingerprint) = expected_temporary_fingerprint else {
        return Ok(HandoffSummaryRecovery::RetainedUnverified);
    };
    let metadata = read_metadata(&mut rpc, id)?;
    let thread = &metadata["thread"];
    if !belongs_to_source(thread) {
        return Ok(HandoffSummaryRecovery::RetainedChanged);
    }
    let Some(path) = thread["path"].as_str() else {
        return Ok(HandoffSummaryRecovery::RetainedUnverified);
    };
    let digest = config
        .execution
        .read_file(Path::new(path))
        .map(|bytes| format!("{:x}", Sha256::digest(bytes)))?;
    if digest != expected_fingerprint {
        return Ok(HandoffSummaryRecovery::RetainedChanged);
    }
    for archived in [false, true] {
        let threads = pages(
            &mut rpc,
            "thread/list",
            json!({
                "limit":100,"archived":archived,"modelProviders":[],
                "sourceKinds":SOURCE_KINDS,"sortKey":"created_at","sortDirection":"desc"
            }),
        )?;
        if threads.iter().any(|child| {
            child["forkedFromThreadId"].as_str() == Some(id)
                || child["forkedFromId"].as_str() == Some(id)
                || child["parentThreadId"].as_str() == Some(id)
        }) {
            return Ok(HandoffSummaryRecovery::RetainedUnverified);
        }
    }
    rpc.request("thread/archive", &json!({"threadId":id}))?;
    rpc.shutdown();
    Ok(HandoffSummaryRecovery::Archived)
}
