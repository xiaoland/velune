use crate::RuntimeKind;

pub const CODEX_SPEED_PREFIX: &str = "velune:codex-speed:";

pub fn codex_speed_model(base: &str, tier: &str) -> String {
    let pair = [base, tier];
    format!(
        "{CODEX_SPEED_PREFIX}{}",
        serde_json::to_string(&pair).expect("a string pair encodes")
    )
}

pub fn split_codex_speed(model_id: &str) -> Option<(String, String)> {
    let encoded = model_id.strip_prefix(CODEX_SPEED_PREFIX)?;
    let (base, tier) = serde_json::from_str::<(String, String)>(encoded).ok()?;
    if base.is_empty() || tier.is_empty() {
        return None;
    }
    Some((base, tier))
}

pub fn display_model_name(kind: RuntimeKind, model_id: &str) -> String {
    if kind == RuntimeKind::Codex166
        && let Some((base, tier)) = split_codex_speed(model_id)
    {
        return format!("{base}（{tier}）");
    }
    model_id.to_owned()
}

/// Claude can report a dated API ID even when the selection or result uses an
/// undated alias. Preserve the explicit extended-window variant.
pub fn claude_context_key(model: &str) -> String {
    let lower = model.to_ascii_lowercase();
    let (base, extended) = lower
        .strip_suffix("[1m]")
        .map_or((lower.as_str(), false), |base| (base, true));
    let base = base.strip_prefix("anthropic.").unwrap_or(base);
    let base = base
        .strip_suffix("-v1:0")
        .or_else(|| base.strip_suffix("-v1"))
        .unwrap_or(base);
    let base = base
        .rsplit_once('-')
        .filter(|(head, date)| {
            head.starts_with("claude-")
                && date.len() == 8
                && date.bytes().all(|b| b.is_ascii_digit())
        })
        .map_or(base, |(head, _)| head);
    let base = base.strip_suffix("-latest").unwrap_or(base);
    if extended {
        format!("{base}[1m]")
    } else {
        base.to_owned()
    }
}

pub fn claude_context_identity(reported: &str, selected: Option<&str>) -> String {
    let reported_key = claude_context_key(reported);
    if let Some(selected) = selected {
        let selected_key = claude_context_key(selected);
        if let Some(base) = selected_key.strip_suffix("[1m]")
            && (base == reported_key || claude_family_alias_matches(base, &reported_key))
        {
            return format!("{reported_key}[1m]");
        }
    }
    reported.to_owned()
}

fn claude_family_alias_matches(alias: &str, model: &str) -> bool {
    matches!(alias, "opus" | "sonnet" | "haiku" | "fable")
        && model.strip_prefix("claude-").is_some_and(|model| {
            model
                .strip_prefix(alias)
                .is_some_and(|suffix| suffix.starts_with('-'))
        })
}

/// Compare a requested alias or explicit window variant with a recorded response.
pub fn claude_context_matches(reported: &str, selected: &str) -> bool {
    let reported = claude_context_key(reported);
    let selected = claude_context_key(selected);
    let extended = reported.ends_with("[1m]");
    if extended != selected.ends_with("[1m]") {
        return false;
    }
    let reported = reported.strip_suffix("[1m]").unwrap_or(&reported);
    let selected = selected.strip_suffix("[1m]").unwrap_or(&selected);
    selected == reported || claude_family_alias_matches(selected, reported)
}

/// A result can key its model usage by the request alias instead of the actual
/// response ID. Accept a unique match, rejecting an ambiguous family.
pub fn claude_reported_window(
    model: &str,
    models: &serde_json::Map<String, serde_json::Value>,
) -> Option<u64> {
    let window =
        |value: &serde_json::Value| value["contextWindow"].as_u64().filter(|window| *window > 0);
    if let Some(value) = models.get(model).and_then(window) {
        return Some(value);
    }
    let key = claude_context_key(model);
    let base = key.strip_suffix("[1m]").unwrap_or(&key);
    let mut matches = models.iter().filter_map(|(id, value)| {
        let candidate = claude_context_key(id);
        let candidate_base = candidate.strip_suffix("[1m]").unwrap_or(&candidate);
        let value = window(value)?;
        (candidate == key
            || (candidate_base == base || claude_family_alias_matches(candidate_base, base))
                && (!key.ends_with("[1m]") || value >= 1_000_000)
                && (!candidate.ends_with("[1m]") || key.ends_with("[1m]")))
        .then_some(value)
    });
    let first = matches.next()?;
    matches.all(|value| value == first).then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_result_matches_dated_models_and_keeps_extended_variants_distinct() {
        let models = serde_json::json!({"sonnet": {"contextWindow": 200000},
            "sonnet[1m]": {"contextWindow": 1000000}});
        assert_eq!(
            claude_context_identity("claude-sonnet-4-5-20250929", Some("sonnet[1m]")),
            "claude-sonnet-4-5[1m]"
        );
        assert_eq!(
            claude_reported_window("claude-sonnet-4-5-20250929", models.as_object().unwrap()),
            Some(200000)
        );
        assert_eq!(
            claude_reported_window("claude-sonnet-4-5[1m]", models.as_object().unwrap()),
            Some(1000000)
        );
        assert_eq!(
            claude_context_key("claude-sonnet-4-5-20250929"),
            "claude-sonnet-4-5"
        );
    }

    #[test]
    fn codex_speed_ids_round_trip_unambiguously() {
        let id = codex_speed_model("gpt-5.1-codex", "priority");
        assert_eq!(
            split_codex_speed(&id),
            Some(("gpt-5.1-codex".to_owned(), "priority".to_owned()))
        );
        let nested = codex_speed_model("gpt~fast", "fast");
        assert_eq!(
            split_codex_speed(&nested),
            Some(("gpt~fast".to_owned(), "fast".to_owned()))
        );
        for ordinary in [
            "gpt-5.1-codex",
            "gpt-5.1-codex~fast",
            "velune:codex-speed:garbage",
        ] {
            assert_eq!(split_codex_speed(ordinary), None, "{ordinary}");
        }
        assert_eq!(
            display_model_name(RuntimeKind::Codex166, &id),
            "gpt-5.1-codex（priority）"
        );
        assert_eq!(display_model_name(RuntimeKind::ClaudeCode, &id), id);
    }
}
