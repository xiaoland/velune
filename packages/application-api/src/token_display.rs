use crate::LocalizedText;
use velune_conversation::TurnUsage;

/// Compact display for integer token counts. Keep exact counts in copy actions.
#[uniffi::export]
pub fn compact_tokens(value: u64) -> String {
    if value < 1_000 {
        return value.to_string();
    }
    for (scale, suffix) in [(1_000_000_000, "B"), (1_000_000, "M"), (1_000, "k")] {
        // Promote at the point where the next smaller unit rounds to 1000.
        if value < scale - scale / 20_000 {
            continue;
        }
        let tenths = value / (scale / 10) + u64::from(value % (scale / 10) >= scale / 20);
        let whole = tenths / 10;
        let fraction = tenths % 10;
        return if fraction == 0 {
            format!("{whole}{suffix}")
        } else {
            format!("{whole}.{fraction}{suffix}")
        };
    }
    value.to_string()
}

pub(crate) fn token_total(
    input: Option<u64>,
    output: Option<u64>,
    read: Option<u64>,
) -> Option<u64> {
    (input.is_some() || output.is_some()).then(|| {
        input
            .unwrap_or_default()
            .saturating_sub(read.unwrap_or_default())
            .saturating_add(output.unwrap_or_default())
    })
}

pub(crate) fn token_text(total: u64, cache_read: Option<u64>, complete: bool) -> LocalizedText {
    let value = compact_tokens(total);
    match (cache_read, complete) {
        (Some(read), true) if read > 0 => {
            LocalizedText::new("{0}，缓存读取 {1}", [value, compact_tokens(read)])
        }
        (Some(read), false) if read > 0 => LocalizedText::new(
            "{0}，缓存读取 {1}（部分轮次未记录）",
            [value, compact_tokens(read)],
        ),
        (Some(_), true) => LocalizedText::plain(&value),
        (Some(_), false) => LocalizedText::new("{0}（部分轮次未记录）", [value]),
        (None, true) => LocalizedText::new("{0}（含缓存）", [value]),
        (None, false) => LocalizedText::new("{0}（含缓存，部分轮次未记录）", [value]),
    }
}

#[uniffi::export]
pub fn turn_token_display(usage: TurnUsage) -> Option<TokenDisplay> {
    let input = usage.inclusive_input();
    let read = usage.known_cache_read();
    token_total(input, usage.output_tokens, read).map(|total| TokenDisplay {
        shown: token_text(total, read, true),
        exact: total.to_string(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TokenDisplay {
    pub shown: LocalizedText,
    pub exact: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_native_input_adds_writes_and_excludes_reads() {
        let usage: TurnUsage = serde_json::from_value(serde_json::json!({
            "inputTokens": 100, "splitInput": true, "cacheReadTokens": 480,
            "cacheWriteTokens": 90, "outputTokens": 50
        }))
        .unwrap();
        let display = turn_token_display(usage).unwrap();
        assert_eq!(display.exact, "240");
        assert_eq!(display.shown.args, ["240", "480"]);
    }

    #[test]
    fn compact_counts_round_once_and_promote_the_suffix() {
        for (count, expected) in [
            (999, "999"),
            (1_051, "1.1k"),
            (56_630, "56.6k"),
            (999_949, "999.9k"),
            (999_950, "1M"),
            (2_172_208, "2.2M"),
            (1_250_000_000, "1.3B"),
            (u64::MAX, "18446744073.7B"),
        ] {
            assert_eq!(compact_tokens(count), expected);
        }
    }
}
