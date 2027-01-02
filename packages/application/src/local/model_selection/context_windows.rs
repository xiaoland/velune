use super::*;
use velune_conversation::model_variant::{
    claude_context_identity, claude_context_key, claude_context_matches,
};

impl CoreRuntime {
    pub(in crate::local) fn context_window_timestamps(
        messages: &[crate::conversation::Message],
    ) -> BTreeMap<String, i64> {
        messages
            .iter()
            .filter(|message| message.role == crate::conversation::MessageRole::User)
            .filter_map(|message| message.timestamp_unix_ms.map(|at| (message.id.clone(), at)))
            .collect()
    }

    pub(super) fn resolve_context_windows(
        &self,
        turns: &mut [crate::conversation::TranscriptTurn],
        requests: &BTreeMap<String, TurnSettings>,
        context_runtime_id: &str,
        timestamps: &BTreeMap<String, i64>,
    ) {
        let mut identities = BTreeMap::new();
        let mut observed = BTreeMap::new();
        let mut keys = Vec::with_capacity(turns.len());
        let mut previous_model = None::<String>;
        for turn in turns.iter_mut() {
            if turn.is_running
                && turn
                    .usage
                    .as_ref()
                    .is_none_or(|usage| usage.context_model.is_none())
                && let Some(previous) = previous_model.as_deref()
                && let Some(request) = requests.get(&turn.user_message_id)
                && self
                    .resolve_runtime_address(
                        request.runtime_id.as_deref().unwrap_or(context_runtime_id),
                    )
                    .configured_instance()
                    .is_ok_and(|runtime| runtime.type_id == RuntimeKind::ClaudeCode)
                && let Some(ModelSelection::Native { model_id, .. }) = &request.model_selection
                && !claude_context_matches(previous, model_id)
            {
                let usage = turn.usage.get_or_insert_with(Default::default);
                usage.context_model = Some(model_id.clone());
                usage.prompt_cache = None;
            }
            let key = (|| {
                let usage = turn.usage.as_mut()?;
                let request = requests.get(&turn.user_message_id);
                let settings = turn.settings.as_ref().or(request);
                let runtime_id = settings
                    .and_then(|settings| settings.runtime_id.as_deref())
                    .or_else(|| request.and_then(|request| request.runtime_id.as_deref()))
                    .unwrap_or(context_runtime_id);
                let runtime = self
                    .resolve_runtime_address(runtime_id)
                    .configured_instance()
                    .ok()?;
                let identity = identities
                    .entry(runtime_id.to_owned())
                    .or_insert_with(|| {
                        let execution = self.resolve_runtime_execution(runtime).ok()?;
                        Some(Identity::new(
                            runtime,
                            &execution,
                            &CatalogKey {
                                source: None,
                                space: None,
                                agent: None,
                                catalog_model: None,
                            },
                        ))
                    })
                    .clone();
                let selection = settings.and_then(|settings| settings.model_selection.as_ref());
                let managed = match selection {
                    Some(ModelSelection::Managed { model_record_key }) => {
                        Some(model_record_key.clone())
                    }
                    _ => None,
                };
                let native = match selection {
                    Some(ModelSelection::Native { model_id, .. }) => Some(model_id.as_str()),
                    _ => settings.and_then(|settings| settings.model.as_deref()),
                };
                let model = if runtime.type_id == RuntimeKind::ClaudeCode {
                    let model = usage.context_model.as_deref().or(native)?;
                    let requested_model =
                        request.and_then(|request| match request.model_selection.as_ref() {
                            Some(ModelSelection::Native { model_id, .. }) => {
                                Some(model_id.as_str())
                            }
                            _ => request.model.as_deref(),
                        });
                    let model = claude_context_identity(model, requested_model.or(native));
                    usage.context_model = Some(model.clone());
                    claude_context_key(&model)
                } else if let Some(key) = &managed {
                    key.clone()
                } else {
                    native?.to_owned()
                };
                let model = managed
                    .as_ref()
                    .map_or(model.clone(), |key| format!("{key}:{model}"));
                if let Some(window) = usage.context_window.filter(|window| *window > 0)
                    && let Some(identity) = &identity
                {
                    let at = timestamps
                        .get(turn.user_message_id.as_str())
                        .copied()
                        .unwrap_or_default();
                    let sample = observed
                        .entry((identity.clone(), model.clone()))
                        .or_insert((window, at));
                    if at >= sample.1 {
                        *sample = (window, at);
                    }
                }
                Some((
                    identity,
                    model,
                    runtime.type_id,
                    runtime_id.to_owned(),
                    managed,
                ))
            })();
            if let Some(model) = turn
                .usage
                .as_ref()
                .and_then(|usage| usage.context_model.as_ref())
            {
                previous_model = Some(model.clone());
            }
            keys.push(key);
        }
        let mut catalogs = self.model_catalogs.borrow_mut();
        catalogs.remember_windows(observed);
        for (turn, key) in turns.iter_mut().zip(keys) {
            let (Some(usage), Some((identity, model, kind, runtime_id, managed))) =
                (&mut turn.usage, key)
            else {
                continue;
            };
            if usage.context_tokens.is_none()
                || usage.context_window.is_some_and(|window| window > 0)
            {
                continue;
            }
            usage.context_window = identity
                .as_ref()
                .and_then(|identity| catalogs.reported_window(identity, &model))
                .or_else(|| {
                    managed
                        .as_deref()
                        .and_then(|key| self.configured_model_context_window(&runtime_id, key))
                })
                .or_else(|| {
                    (kind == RuntimeKind::ClaudeCode && managed.is_none())
                        .then(|| catalog_window(&model))
                        .flatten()
                });
        }
    }
}

/// A small offline subset of the existing models.dev public model directory. The
/// explicit Claude Code extended-window selection is part of the model identity.
fn catalog_window(model: &str) -> Option<u64> {
    static CATALOG: std::sync::LazyLock<BTreeMap<String, u64>> = std::sync::LazyLock::new(|| {
        serde_json::from_str::<BTreeMap<String, u64>>(include_str!(
            "../../claude-context-windows.json"
        ))
        .expect("valid model catalog")
        .into_iter()
        .map(|(model, window)| (claude_context_key(&model), window))
        .collect()
    });
    if let Some(base) = model.strip_suffix("[1m]") {
        return CATALOG.contains_key(base).then_some(1_000_000);
    }
    CATALOG.get(model).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_catalog_distinguishes_model_windows_and_unknown_ids() {
        assert_eq!(catalog_window("claude-sonnet-4-5"), Some(200_000));
        assert_eq!(catalog_window("claude-sonnet-4-5[1m]"), Some(1_000_000));
        assert_eq!(catalog_window("claude-sonnet-4-6"), Some(1_000_000));
        assert_eq!(catalog_window("claude-unreported"), None);
    }
}
