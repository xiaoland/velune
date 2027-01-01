//! The one place that decides what a quota window reads: the period name, the shown value and
//! direction, the time marker, the risk tone, the reset wording and the supporting notes. Clients
//! only lay it out.

use crate::{
    LocalizedText, QuotaFreshness, QuotaPaceStatus, QuotaWindowObservation, UsageDisplay,
    config::QuotaLimit,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum QuotaTone {
    /// A current reading with room left.
    Normal,
    /// At least 90% used, or on pace to run out before the reset.
    Near,
    /// The configured ceiling is reached, or the window is used up.
    Limit,
    /// Not a current reading: an expired window or a conversation record.
    Muted,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum QuotaTimeStyle {
    /// Absolute date and time in the viewer's locale and time zone.
    DateTime,
    /// Relative to now, in the viewer's locale.
    Relative,
}

/// A sentence that may embed one moment. The client formats `at_ms` natively and passes it as the
/// single slot of `text`; without a moment the text has no slot.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaTimedText {
    pub text: LocalizedText,
    pub at_ms: Option<i64>,
    pub style: QuotaTimeStyle,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaTimeProgress {
    pub text: LocalizedText,
    pub marker: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindowDisplay {
    pub id: String,
    /// Short period name such as "5 小时"; the models it covers are described separately.
    pub period: LocalizedText,
    pub models: Option<LocalizedText>,
    /// The rounded reading in the chosen direction, 0 through 100.
    pub reading: u8,
    /// How much of the track to fill, 0.0 through 1.0. It always agrees with `reading`.
    pub fill: f64,
    pub value: LocalizedText,
    pub compact_value: LocalizedText,
    pub time_progress: Option<QuotaTimeProgress>,
    /// Color of the period reading. A daily suspension doesn't deplete the period.
    pub reading_tone: QuotaTone,
    /// Overall status, including shorter-lived rules such as the daily allowance.
    pub tone: QuotaTone,
    pub status: Option<LocalizedText>,
    pub reset: Option<QuotaTimedText>,
    pub notes: Vec<QuotaTimedText>,
    pub hidden_details: Vec<QuotaTimedText>,
    pub current: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaGroupDisplay {
    pub direction: UsageDisplay,
    /// "剩余" or "已用": what every reading in the group means.
    pub direction_label: LocalizedText,
    pub windows: Vec<QuotaWindowDisplay>,
    /// The current window a one-line summary should quote: the highest risk, then the most used.
    pub tightest: Option<u32>,
    /// The widest reading the value column can show, for sizing that column once per group.
    pub widest_value: LocalizedText,
}

pub struct QuotaGroupInput<'a> {
    pub windows: &'a [QuotaWindowObservation],
    pub limits: &'a [QuotaLimit],
    pub freshness: QuotaFreshness,
    /// Windows taken from a conversation record never read as current.
    pub recorded: bool,
    pub display: UsageDisplay,
    pub now_ms: i64,
}

fn value_text(display: UsageDisplay, reading: &str) -> LocalizedText {
    match display {
        UsageDisplay::Remaining => LocalizedText::new("剩余 {value}%", [reading.to_owned()]),
        UsageDisplay::Used => LocalizedText::new("已用 {value}%", [reading.to_owned()]),
    }
}

fn compact_value_text(reading: &str) -> LocalizedText {
    LocalizedText::new("{value}%", [reading.to_owned()])
}

pub(crate) fn period_name(id: &str, window_ms: Option<i64>) -> LocalizedText {
    if id.starts_with("record:") && window_ms.is_none() {
        return LocalizedText::plain("限额");
    }
    let plain = |text: &str| Some(LocalizedText::plain(text));
    let named = match id {
        "openrouter:keyLimit" => plain("Key 花费上限"),
        "ark:session" | "kimi:limit_5h" => plain("5 小时"),
        "kimi:limit_7d" => plain("7 天"),
        "ark:weekly" => plain("周"),
        "ark:monthly" => plain("订阅月"),
        "kimi:limit_month_total" => plain("会员月度总额度"),
        "kimi:limit_month_code" => plain("月度编程额度"),
        "gemini-5h" => plain("Gemini 5 小时"),
        "gemini-weekly" => plain("Gemini 每周"),
        "3p-5h" => plain("第三方模型 5 小时"),
        "3p-weekly" => plain("第三方模型 每周"),
        "gemini-argon-wtu-weekly" => plain("Gemini Argon WTU 每周"),
        _ => None,
    };
    if let Some(named) = named {
        return named;
    }
    let seconds = id
        .strip_prefix("window:")
        .and_then(|seconds| seconds.parse::<i64>().ok())
        .or_else(|| window_ms.map(|ms| ms / 1000))
        .filter(|seconds| *seconds > 0);
    match seconds {
        Some(seconds) if seconds % 86_400 == 0 => {
            LocalizedText::new("{value} 天", [(seconds / 86_400).to_string()])
        }
        Some(seconds) if seconds % 3_600 == 0 => {
            LocalizedText::new("{value} 小时", [(seconds / 3_600).to_string()])
        }
        Some(seconds) => LocalizedText::new("{value} 分钟", [(seconds / 60).max(1).to_string()]),
        None => LocalizedText::new("{value}窗口", [id.to_owned()]),
    }
}

pub(crate) fn ceiling_text(limit: u8, display: UsageDisplay, reached: bool) -> LocalizedText {
    let kept = (100 - i32::from(limit.min(100))).to_string();
    let limit = limit.to_string();
    match (display, reached) {
        (UsageDisplay::Used, false) => LocalizedText::new("上限 {value}%", [limit]),
        (UsageDisplay::Used, true) => LocalizedText::new("已达上限 {value}%，暂停新请求", [limit]),
        (UsageDisplay::Remaining, false) => LocalizedText::new("保留 {value}%", [kept]),
        (UsageDisplay::Remaining, true) => {
            LocalizedText::new("剩余已不足保留的 {value}%，暂停新请求", [kept])
        }
    }
}

fn is_current(window: &QuotaWindowObservation, input: &QuotaGroupInput<'_>) -> bool {
    if input.recorded || !matches!(input.freshness, QuotaFreshness::Fresh) {
        return false;
    }
    if window
        .reset_at_ms
        .is_some_and(|reset| reset <= input.now_ms)
    {
        return false;
    }
    match (window.observed_at_ms, window.expires_at_ms) {
        (Some(observed), Some(expires)) => {
            (0.0..=100.0).contains(&window.used_percent)
                && observed <= input.now_ms
                && expires > input.now_ms
        }
        _ => true,
    }
}

fn plain_time(text: LocalizedText) -> QuotaTimedText {
    QuotaTimedText {
        text,
        at_ms: None,
        style: QuotaTimeStyle::DateTime,
    }
}

fn compact_amount(value: f64) -> String {
    let text = format!("{value:.1}");
    text.strip_suffix(".0").unwrap_or(&text).to_owned()
}

fn time_progress_text(
    display: UsageDisplay,
    unit_ms: i64,
    amount: f64,
    total: f64,
) -> LocalizedText {
    let unit = match unit_ms {
        86_400_000 => "天",
        3_600_000 => "小时",
        _ => "分钟",
    };
    let template = match (display, unit) {
        (UsageDisplay::Used, "天") => "已过 {0} / {1} 天",
        (UsageDisplay::Used, "小时") => "已过 {0} / {1} 小时",
        (UsageDisplay::Used, _) => "已过 {0} / {1} 分钟",
        (UsageDisplay::Remaining, "天") => "还剩 {0} / {1} 天",
        (UsageDisplay::Remaining, "小时") => "还剩 {0} / {1} 小时",
        (UsageDisplay::Remaining, _) => "还剩 {0} / {1} 分钟",
    };
    LocalizedText::new(template, [compact_amount(amount), compact_amount(total)])
}

/// The clock position holds until the window resets, even when the usage reading is old or recorded.
fn time_progress(
    window: &QuotaWindowObservation,
    input: &QuotaGroupInput<'_>,
) -> Option<QuotaTimeProgress> {
    let window_ms = window.window_ms.filter(|ms| *ms > 0)?;
    let reset = window.reset_at_ms?;
    let start = reset.checked_sub(window_ms)?;
    if !(0.0..=100.0).contains(&window.used_percent)
        || input.now_ms < start
        || input.now_ms >= reset
        || window.observed_at_ms.is_some_and(|observed| {
            !(start..=input.now_ms).contains(&observed) || observed >= reset
        })
    {
        return None;
    }
    let unit_ms = if window_ms % 86_400_000 == 0 {
        86_400_000
    } else if window_ms % 3_600_000 == 0 {
        3_600_000
    } else {
        60_000
    };
    let total = window_ms as f64 / unit_ms as f64;
    let elapsed_ms = input.now_ms - start;
    let left_ms = reset - input.now_ms;
    let elapsed = elapsed_ms as f64 / unit_ms as f64;
    let left = left_ms as f64 / unit_ms as f64;
    let (amount, marker) = match input.display {
        UsageDisplay::Used => (elapsed, elapsed_ms as f64 / window_ms as f64),
        UsageDisplay::Remaining => (left, left_ms as f64 / window_ms as f64),
    };
    Some(QuotaTimeProgress {
        text: time_progress_text(input.display, unit_ms, amount.clamp(0.0, total), total),
        marker: marker.clamp(0.0, 1.0),
    })
}

fn window_display(
    window: &QuotaWindowObservation,
    input: &QuotaGroupInput<'_>,
    models_in_view: bool,
) -> QuotaWindowDisplay {
    let current = is_current(window, input);
    let used = window.used_percent.clamp(0.0, 100.0);
    let shown = match input.display {
        UsageDisplay::Remaining => 100.0 - used,
        UsageDisplay::Used => used,
    };
    let reading = shown.round() as u8;
    let rule = input
        .limits
        .iter()
        .find(|limit| limit.window_id == window.id);
    let limit = rule.map(|r| r.max_used_percent).filter(|v| *v < 100);
    let reached = current && limit.is_some_and(|limit| window.used_percent >= f64::from(limit));
    let policy = window.policy.as_ref();
    let daily_used = policy
        .filter(|p| current && p.daily_reset_at_ms.is_some_and(|at| at > input.now_ms))
        .and_then(|p| p.daily_used_percent);
    let daily = rule.and_then(|r| r.daily_percent);
    let daily_reached = rule
        .zip(daily_used)
        .is_some_and(|(r, used)| r.daily_reached(used));
    let pace_resume = rule
        .and_then(|r| r.pace_resume(used, window.window_ms?, window.reset_at_ms?))
        .filter(|at| current && *at > input.now_ms);
    let pace_runs_out = current
        && window
            .pace
            .as_ref()
            .is_some_and(|pace| pace.status == QuotaPaceStatus::RunsOutBeforeReset);
    let near_ceiling =
        limit.is_some_and(|v| window.used_percent >= f64::from(v.saturating_sub(15)));
    let near_exhaustion = window.used_percent >= 90.0;
    let reading_tone = if !current {
        QuotaTone::Muted
    } else if window.used_percent >= 100.0 || reached {
        QuotaTone::Limit
    } else if near_ceiling || near_exhaustion || pace_runs_out {
        QuotaTone::Near
    } else {
        QuotaTone::Normal
    };
    let (tone, status) = if !current {
        (QuotaTone::Muted, None)
    } else if window.used_percent >= 100.0 {
        (QuotaTone::Limit, Some(LocalizedText::plain("已耗尽")))
    } else if reached {
        (QuotaTone::Limit, Some(LocalizedText::plain("已达限额")))
    } else if daily_reached {
        (QuotaTone::Limit, Some(LocalizedText::plain("已达每日上限")))
    } else if pace_resume.is_some() {
        (QuotaTone::Limit, Some(LocalizedText::plain("超出均匀用量")))
    } else if daily
        .zip(daily_used)
        .is_some_and(|(max, used)| f64::from(max) - used <= 1.0)
    {
        (QuotaTone::Near, Some(LocalizedText::plain("接近每日上限")))
    } else if near_ceiling {
        (QuotaTone::Near, Some(LocalizedText::plain("接近自设上限")))
    } else if near_exhaustion {
        (
            QuotaTone::Near,
            Some(LocalizedText::plain("本周期已用至少 90%")),
        )
    } else if pace_runs_out {
        (QuotaTone::Near, Some(LocalizedText::plain("预计提前用尽")))
    } else {
        (QuotaTone::Normal, None)
    };
    let progress = time_progress(window, input);
    let reset_text = window.reset_at_ms.map(|at| QuotaTimedText {
        text: if at <= input.now_ms {
            LocalizedText::new("原定重置于 {value}", [String::new()])
        } else {
            LocalizedText::new("重置于 {value}", [String::new()])
        },
        at_ms: Some(at),
        style: QuotaTimeStyle::DateTime,
    });
    let show_reset = reset_text.is_some()
        && (progress.is_none() || matches!(tone, QuotaTone::Near | QuotaTone::Limit));
    let mut hidden_details = Vec::new();
    if let Some(reset) = reset_text.clone().filter(|_| !show_reset) {
        hidden_details.push(reset);
    }
    let mut notes = Vec::new();
    let ceiling_visible = current && near_ceiling;
    if let Some(limit) = limit {
        let ceiling = plain_time(ceiling_text(limit, input.display, reached));
        if ceiling_visible {
            notes.push(ceiling);
        } else {
            hidden_details.push(ceiling);
        }
    }
    let daily_near = daily
        .zip(daily_used)
        .is_some_and(|(max, used)| f64::from(max) - used <= 1.0);
    let daily_visible = daily_reached || daily_near;
    if let Some(max) = daily {
        let text = match daily_used {
            Some(used) => {
                let value = format!("{used:.2}");
                LocalizedText::new(
                    "今日已用 {0}% / {1}%",
                    [
                        value.trim_end_matches('0').trim_end_matches('.').into(),
                        max.to_string(),
                    ],
                )
            }
            None => LocalizedText::new("每日上限 {value}%", [max.to_string()]),
        };
        if daily_visible {
            notes.push(plain_time(text));
        } else {
            hidden_details.push(plain_time(text));
        }
        if daily_used.is_some() {
            let reset = QuotaTimedText {
                text: LocalizedText::new("每日额度重置于 {value}", [String::new()]),
                at_ms: policy.and_then(|p| p.daily_reset_at_ms),
                style: QuotaTimeStyle::DateTime,
            };
            if daily_visible {
                notes.push(reset);
            } else {
                hidden_details.push(reset);
            }
        }
    }
    if rule.is_some_and(|r| r.keep_pace) {
        let note = if let Some(at) = pace_resume {
            QuotaTimedText {
                text: LocalizedText::new("均匀使用暂停至 {value}", [String::new()]),
                at_ms: Some(at),
                style: QuotaTimeStyle::DateTime,
            }
        } else {
            plain_time(LocalizedText::plain("均匀使用"))
        };
        if pace_resume.is_some() {
            notes.push(note);
        } else {
            hidden_details.push(note);
        }
    }
    if let Some(policy) = policy
        && rule.is_some()
    {
        let note = plain_time(match &policy.route_name {
            Some(name) => LocalizedText::new("路由「{value}」", [name.clone()]),
            None => LocalizedText::plain("提供商上限"),
        });
        if ceiling_visible || daily_visible || pace_resume.is_some() {
            notes.push(note);
        } else {
            hidden_details.push(note);
        }
    }
    if pace_runs_out && let Some(end) = window.pace.as_ref().and_then(|pace| pace.runs_out_at_ms) {
        notes.push(QuotaTimedText {
            text: LocalizedText::new("按目前的平均速度约{value}用尽", [String::new()]),
            at_ms: Some(end),
            style: QuotaTimeStyle::Relative,
        });
    }
    if !current && !input.recorded && matches!(input.freshness, QuotaFreshness::Fresh) {
        notes.push(plain_time(LocalizedText::plain("观测已过期")));
    }
    let models = window
        .model_ids
        .as_ref()
        .filter(|ids| models_in_view && !ids.is_empty())
        .map(|ids| LocalizedText::new("仅 {value}", [ids.join(", ")]));
    QuotaWindowDisplay {
        id: window.id.clone(),
        period: period_name(&window.id, window.window_ms),
        models,
        reading,
        fill: f64::from(reading) / 100.0,
        value: value_text(input.display, &reading.to_string()),
        compact_value: compact_value_text(&reading.to_string()),
        time_progress: progress,
        reading_tone,
        tone,
        status,
        reset: if show_reset { reset_text } else { None },
        notes,
        hidden_details,
        current,
    }
}

/// Project one account's windows into rows that share a direction, a value column and an order.
/// Windows scoped to no model are left out; shorter periods come before longer ones and windows of
/// the same length keep the order the provider reported them in.
pub fn quota_group_display(input: &QuotaGroupInput<'_>, models_in_view: bool) -> QuotaGroupDisplay {
    let mut windows: Vec<&QuotaWindowObservation> = input
        .windows
        .iter()
        .filter(|window| window.model_ids.as_ref().is_none_or(|ids| !ids.is_empty()))
        .collect();
    windows.sort_by_key(|window| window.window_ms.filter(|ms| *ms > 0).unwrap_or(i64::MAX));
    let rows: Vec<QuotaWindowDisplay> = windows
        .iter()
        .map(|window| window_display(window, input, models_in_view))
        .collect();
    let tightest = rows
        .iter()
        .zip(&windows)
        .enumerate()
        .filter(|(_, (row, _))| row.current)
        .max_by(|(_, (a, a_window)), (_, (b, b_window))| {
            let rank = |tone: QuotaTone| match tone {
                QuotaTone::Limit => 2,
                QuotaTone::Near => 1,
                _ => 0,
            };
            let used = |window: &QuotaWindowObservation| window.used_percent.clamp(0.0, 100.0);
            (rank(a.tone), used(a_window))
                .partial_cmp(&(rank(b.tone), used(b_window)))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(index, _)| index as u32);
    QuotaGroupDisplay {
        direction: input.display,
        direction_label: match input.display {
            UsageDisplay::Remaining => LocalizedText::plain("剩余"),
            UsageDisplay::Used => LocalizedText::plain("已用"),
        },
        windows: rows,
        tightest,
        widest_value: compact_value_text("100"),
    }
}

#[cfg(test)]
mod tests;
