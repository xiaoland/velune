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

#[cfg(test)]
mod tests {
    use super::*;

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
