//! Quota wording that is not a window row: names of windows and balances, the ceiling sentences,
//! the limit picker options and the credits line. Every client asks here instead of keeping a copy.

use crate::{
    ComposerQuotaCredits, LocalizedText, QuotaFreshness, QuotaObservation, QuotaOrigin,
    QuotaTimeStyle, QuotaTimedText, UsageDisplay,
    quota_display::{ceiling_text, period_name},
};
use serde::{Deserialize, Serialize};

/// The short name of a window, from its id and (when known) length.
pub fn quota_window_name(id: &str, window_ms: Option<i64>) -> LocalizedText {
    period_name(id, window_ms)
}

/// A used-percent ceiling as the user reads it; `reached` is the pause-new-requests sentence.
pub fn quota_ceiling_text(limit: u8, display: UsageDisplay, reached: bool) -> LocalizedText {
    ceiling_text(limit, display, reached)
}

/// One entry of the ceiling picker.
pub fn quota_limit_option(limit: u8, display: UsageDisplay) -> LocalizedText {
    match display {
        UsageDisplay::Remaining => LocalizedText::new(
            "保留 {value}%",
            [(100 - i32::from(limit.min(100))).to_string()],
        ),
        UsageDisplay::Used => LocalizedText::new("已用 {value}%", [limit.to_string()]),
    }
}

pub fn quota_balance_name(id: &str, unit: &str) -> LocalizedText {
    match id {
        "openrouter:keyLimitRemaining" => LocalizedText::plain("Key 剩余额度"),
        "balance" => LocalizedText::plain("可用余额"),
        _ if id.starts_with("balance:") => LocalizedText::new("余额（{value}）", [unit.to_owned()]),
        _ => LocalizedText::plain(id),
    }
}

/// The credits balance, or why there is none; a last reading is marked as such.
pub fn quota_credits_text(credits: &ComposerQuotaCredits, last_reading: bool) -> LocalizedText {
    let observation = credits.observation.as_ref();
    if observation.and_then(|value| value.unlimited) == Some(true) {
        return LocalizedText::plain(if credits.stale || last_reading {
            "不限量（上次余额）"
        } else {
            "不限量"
        });
    }
    let amount = observation
        .and_then(|value| value.balance.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    match amount {
        Some(amount) if credits.stale || last_reading => {
            LocalizedText::new("{value}（上次余额）", [amount.to_owned()])
        }
        Some(amount) => LocalizedText::plain(amount),
        None if credits.failed => LocalizedText::plain("暂时无法读取"),
        None if credits.refreshing => LocalizedText::plain("读取中…"),
        None => LocalizedText::plain("未报告"),
    }
}

pub fn quota_origin_label(origin: QuotaOrigin) -> LocalizedText {
    LocalizedText::plain(match origin {
        QuotaOrigin::Provider => "提供商账户",
        QuotaOrigin::RuntimeLogin => "代理登录账户",
        QuotaOrigin::ConversationRecord => "会话记录中的限额",
    })
}

/// When the quota was observed, or why it is missing. `problem` is the already localized
/// diagnostic, if any; `last_reading` marks a reading kept after a failed refresh.
pub fn quota_status_text(
    quota: &QuotaObservation,
    problem: Option<&str>,
    last_reading: bool,
) -> QuotaTimedText {
    let plain = |text: LocalizedText| QuotaTimedText {
        text,
        at_ms: None,
        style: QuotaTimeStyle::Relative,
    };
    if quota.refreshing {
        return plain(LocalizedText::plain("正在读取额度…"));
    }
    if last_reading {
        return plain(LocalizedText::plain("上次观测已过期。"));
    }
    let observed = quota
        .windows
        .iter()
        .filter_map(|window| window.observed_at_ms)
        .chain(quota.balances.iter().map(|balance| balance.observed_at_ms))
        .max();
    let timed = |template: &str, fallback: &str| match observed {
        Some(at) => QuotaTimedText {
            text: LocalizedText::new(template, [String::new()]),
            at_ms: Some(at),
            style: QuotaTimeStyle::Relative,
        },
        None => plain(LocalizedText::plain(fallback)),
    };
    match (quota.freshness, problem) {
        (QuotaFreshness::Stale, Some(problem)) => plain(LocalizedText::new(
            "{value} 上次观测已过期。",
            [problem.to_owned()],
        )),
        (QuotaFreshness::Stale, None) => timed(
            "额度已过期（{value}观测），再次使用或刷新时更新",
            "额度已过期，再次使用或刷新时更新",
        ),
        (_, Some(problem)) => plain(LocalizedText::plain(problem)),
        (QuotaFreshness::Fresh, None) if quota.windows.is_empty() && quota.balances.is_empty() => {
            plain(LocalizedText::plain("提供商未报告额度上限或余额"))
        }
        (QuotaFreshness::Fresh, None) => timed("额度于{value}更新", "额度已更新"),
        (QuotaFreshness::Unknown, None) => plain(LocalizedText::plain("尚未取得额度")),
        (QuotaFreshness::Unsupported, None) => plain(LocalizedText::plain("此来源不报告额度")),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaStatusDisplay {
    pub inline: Option<QuotaTimedText>,
    pub detail: QuotaTimedText,
}

pub fn quota_status_display(
    quota: &QuotaObservation,
    problem: Option<&str>,
    last_reading: bool,
) -> QuotaStatusDisplay {
    let detail = quota_status_text(quota, problem, last_reading);
    let inline = if quota.refreshing
        || last_reading
        || problem.is_some()
        || !matches!(quota.freshness, QuotaFreshness::Fresh)
        || (quota.windows.is_empty() && quota.balances.is_empty())
    {
        Some(detail.clone())
    } else {
        None
    };
    QuotaStatusDisplay { inline, detail }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProviderAccountCredits;

    fn credits(balance: Option<&str>, unlimited: bool, stale: bool) -> ComposerQuotaCredits {
        ComposerQuotaCredits {
            observation: Some(ProviderAccountCredits {
                has_credits: Some(true),
                unlimited: Some(unlimited),
                balance: balance.map(str::to_owned),
            }),
            stale,
            refreshing: false,
            failed: false,
        }
    }

    #[test]
    fn a_stale_or_last_balance_is_marked_and_a_blank_one_is_not_a_zero() {
        assert_eq!(
            quota_credits_text(&credits(Some(" 32.50 "), false, false), false).template,
            "32.50"
        );
        let last = quota_credits_text(&credits(Some("32.50"), false, false), true);
        assert_eq!(
            (last.template.as_str(), last.args[0].as_str()),
            ("{value}（上次余额）", "32.50")
        );
        assert_eq!(
            quota_credits_text(&credits(Some("  "), false, false), false).template,
            "未报告"
        );
        assert_eq!(
            quota_credits_text(&credits(None, true, true), false).template,
            "不限量（上次余额）"
        );
        assert_eq!(
            quota_credits_text(&credits(None, true, false), false).template,
            "不限量"
        );
    }

    #[test]
    fn the_status_names_the_observation_time_or_the_reason_there_is_none() {
        use crate::QuotaBalanceObservation;
        let quota = |freshness, problem: Option<&str>| QuotaObservation {
            freshness,
            windows: vec![],
            balances: vec![QuotaBalanceObservation {
                id: "balance".into(),
                amount: 1.0,
                unit: "USD".into(),
                observed_at_ms: 7,
            }],
            available: None,
            refreshing: false,
            problem: problem.map(str::to_owned),
        };
        let fresh = quota_status_text(&quota(QuotaFreshness::Fresh, None), None, false);
        assert_eq!(
            (fresh.text.template.as_str(), fresh.at_ms),
            ("额度于{value}更新", Some(7))
        );
        let stale = quota_status_text(
            &quota(QuotaFreshness::Stale, Some("x")),
            Some("登录失效"),
            false,
        );
        assert_eq!(stale.text.args, ["登录失效"]);
        let last = quota_status_text(&quota(QuotaFreshness::Fresh, None), None, true);
        assert_eq!(last.text.template, "上次观测已过期。");
        let none = quota_status_text(&quota(QuotaFreshness::Unknown, None), None, false);
        assert_eq!(none.text.template, "尚未取得额度");
    }

    #[test]
    fn ceilings_and_options_read_as_the_share_kept_back_when_remaining() {
        let option = quota_limit_option(85, UsageDisplay::Remaining);
        assert_eq!(
            (option.template.as_str(), option.args[0].as_str()),
            ("保留 {value}%", "15")
        );
        assert_eq!(quota_limit_option(85, UsageDisplay::Used).args[0], "85");
        assert_eq!(quota_window_name("kimi:limit_7d", None).template, "7 天");
    }

    #[test]
    fn only_attention_states_take_an_inline_status_row() {
        use crate::QuotaBalanceObservation;
        let balance = QuotaBalanceObservation {
            id: "balance".into(),
            amount: 1.0,
            unit: "USD".into(),
            observed_at_ms: 7,
        };
        let quota = |freshness, refreshing| QuotaObservation {
            freshness,
            windows: vec![],
            balances: vec![balance.clone()],
            available: None,
            refreshing,
            problem: None,
        };
        let fresh = quota_status_display(&quota(QuotaFreshness::Fresh, false), None, false);
        assert_eq!(fresh.inline, None);
        assert_eq!(fresh.detail.text.template, "额度于{value}更新");
        assert!(
            quota_status_display(&quota(QuotaFreshness::Fresh, true), None, false)
                .inline
                .is_some()
        );
        assert!(
            quota_status_display(&quota(QuotaFreshness::Stale, false), None, false)
                .inline
                .is_some()
        );
        assert!(
            quota_status_display(&quota(QuotaFreshness::Fresh, false), None, true)
                .inline
                .is_some()
        );
        let empty = QuotaObservation {
            balances: vec![],
            ..quota(QuotaFreshness::Fresh, false)
        };
        assert!(quota_status_display(&empty, None, false).inline.is_some());
    }
}
