use crate::execution::ExecutionTarget;
use crate::{
    acp::{ConfigOption, ConfigValue},
    acp_adapter::Extensions,
};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

pub fn config_directory(
    target: &ExecutionTarget,
    home: Option<&Path>,
    budget: &crate::probe::ProbeBudget,
) -> crate::acp::Result<PathBuf> {
    let root = if let Some(home) = home {
        target.join_path(home, Path::new(".config"))
    } else if target.is_local()
        && let Some(path) = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    {
        path
    } else {
        target.join_path(&target.file_home(budget)?, Path::new(".config"))
    };
    Ok(target.join_path(&root, Path::new("devin")))
}

pub(crate) const ACP_COMMAND: &str = "acp";

pub fn environment(target: &ExecutionTarget, home: Option<&Path>) -> BTreeMap<String, String> {
    let mut environment = BTreeMap::new();
    // An explicit execution HOME must also isolate XDG overrides inherited from the host.
    if let Some(home) = home {
        for (key, relative) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CACHE_HOME", ".cache"),
            ("XDG_STATE_HOME", ".local/state"),
        ] {
            environment.insert(
                key.into(),
                target
                    .join_path(home, Path::new(relative))
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    environment
}

pub fn supports_mid_turn_prompts(meta: Option<&Map<String, Value>>) -> bool {
    meta.and_then(|m| m.get("cognition.ai/midTurnPrompts")) == Some(&Value::Bool(true))
}

pub(crate) fn negotiate(meta: Option<&Map<String, Value>>) -> Extensions {
    let supports = |key: &str| meta.and_then(|map| map.get(key)) == Some(&Value::Bool(true));
    Extensions {
        new_session_meta: supports("cognition.ai/persistOnCreate")
            .then(|| json!({"cognition.ai/persistOnCreate":true})),
        mid_turn_prompts: supports_mid_turn_prompts(meta),
    }
}

pub(crate) fn effort(options: &[ConfigOption]) -> Option<&ConfigOption> {
    let select = |option: &&ConfigOption| matches!(option.value, ConfigValue::Select(_));
    options
        .iter()
        .filter(select)
        .find(|option| {
            matches!(
                option.category.as_deref(),
                Some("thought_level" | "reasoning_effort")
            )
        })
        .or_else(|| {
            options
                .iter()
                .filter(select)
                .find(|option| option.id == "thought_level")
        })
}

/// A timestamp without the quota error, or a retryable error without the
/// provider's reset timestamp, is insufficient evidence to resume work.
pub(crate) fn rate_limit(
    error: &Value,
    now: time::OffsetDateTime,
) -> Option<crate::conversation::RateLimit> {
    let data = &error["data"];
    if error["code"].as_i64() != Some(-32010)
        || data["cognition.ai/errorKind"] != "unavailable"
        || data["cognition.ai/retryable"] != true
    {
        return None;
    }
    let (_, tail) = error["message"].as_str()?.split_once("(at ")?;
    let (clock, _) = tail.split_once(" UTC)")?;
    let field = |s: &str| {
        if !(1..=2).contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u8>().ok()
    };
    let mut parts = clock.trim().split(':');
    let h = field(parts.next()?)?;
    let m = field(parts.next()?)?;
    let s = match parts.next() {
        None => 0,
        Some(value) => field(value)?,
    };
    if parts.next().is_some() {
        return None;
    }
    let now = now.to_offset(time::UtcOffset::UTC);
    let reset = now.replace_time(time::Time::from_hms(h, m, s).ok()?);
    let reset = if reset <= now {
        reset.checked_add(time::Duration::DAY)?
    } else {
        reset
    };
    Some(crate::conversation::RateLimit {
        window_minutes: None,
        used_percent: 100,
        resets_at_unix_ms: Some(reset.unix_timestamp().checked_mul(1000)?),
    })
}

#[cfg(test)]
mod tests;
