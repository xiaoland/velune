use super::*;
use crate::{QuotaPaceObservation, QuotaPaceStatus};

const NOW: i64 = 1_800_000_000_000;

fn window(id: &str, used: f64) -> QuotaWindowObservation {
    QuotaWindowObservation {
        policy: None,
        id: id.into(),
        model_ids: None,
        used_percent: used,
        reset_at_ms: Some(NOW + 3_600_000),
        window_ms: None,
        observed_at_ms: None,
        expires_at_ms: None,
        pace: None,
    }
}

fn project(
    windows: &[QuotaWindowObservation],
    display: UsageDisplay,
    limits: &[QuotaLimit],
) -> QuotaGroupDisplay {
    quota_group_display(
        &QuotaGroupInput {
            windows,
            limits,
            freshness: QuotaFreshness::Fresh,
            recorded: false,
            display,
            now_ms: NOW,
        },
        true,
    )
}

fn arg(text: &LocalizedText) -> &str {
    &text.args[0]
}

#[test]
fn empty_and_full_remaining_read_as_the_two_ends_of_one_column() {
    let group = project(
        &[window("window:18000", 100.0), window("window:604800", 0.0)],
        UsageDisplay::Remaining,
        &[],
    );
    let [five_hours, seven_days] = &group.windows[..] else {
        panic!("two rows")
    };
    assert_eq!((five_hours.reading, five_hours.fill), (0, 0.0));
    assert_eq!((seven_days.reading, seven_days.fill), (100, 1.0));
    assert_eq!(five_hours.value.template, seven_days.value.template);
    assert_eq!(five_hours.compact_value.template, "{value}%");
    assert_eq!(arg(&five_hours.compact_value), "0");
    assert_eq!(
        (arg(&five_hours.value), arg(&seven_days.value)),
        ("0", "100")
    );
    // The value column is sized from this, so no row can need more than it.
    assert_eq!(group.widest_value.template, "{value}%");
    assert_eq!(arg(&group.widest_value), "100");
    assert_eq!(group.direction_label, LocalizedText::plain("剩余"));
    assert_eq!(
        five_hours.period,
        LocalizedText::new("{value} 小时", ["5".into()])
    );
    assert_eq!(
        seven_days.period,
        LocalizedText::new("{value} 天", ["7".into()])
    );
    assert_eq!(five_hours.tone, QuotaTone::Limit);
    assert_eq!(five_hours.status, Some(LocalizedText::plain("已耗尽")));
    assert_eq!(seven_days.tone, QuotaTone::Normal);
}

#[test]
fn used_direction_flips_every_reading_and_the_label() {
    let group = project(
        &[window("kimi:limit_5h", 100.0), window("kimi:limit_7d", 0.0)],
        UsageDisplay::Used,
        &[],
    );
    assert_eq!(group.direction_label, LocalizedText::plain("已用"));
    assert_eq!(
        group.windows[0].value,
        LocalizedText::new("已用 {value}%", ["100".into()])
    );
    assert_eq!(
        group.windows[1].value,
        LocalizedText::new("已用 {value}%", ["0".into()])
    );
    assert_eq!(group.windows[1].fill, 0.0);
}

#[test]
fn risk_thresholds_use_the_used_share_whatever_the_direction_rounds_to() {
    let at = |used| {
        project(&[window("w", used)], UsageDisplay::Remaining, &[])
            .windows
            .remove(0)
    };
    assert_eq!(at(89.9).tone, QuotaTone::Normal);
    assert_eq!(at(90.0).tone, QuotaTone::Near);
    assert_eq!(at(99.6).tone, QuotaTone::Near);
    // 99.6% used rounds to 0% remaining but is not yet exhausted.
    assert_eq!(at(99.6).reading, 0);
    assert_eq!(
        at(99.6).status,
        Some(LocalizedText::plain("本周期已用至少 90%"))
    );
    assert_eq!(at(100.0).status, Some(LocalizedText::plain("已耗尽")));
    let limits = [QuotaLimit {
        window_id: "w".into(),
        max_used_percent: 80,
        daily_percent: None,
        keep_pace: false,
    }];
    let capped = project(&[window("w", 80.0)], UsageDisplay::Remaining, &limits)
        .windows
        .remove(0);
    assert_eq!(capped.status, Some(LocalizedText::plain("已达限额")));
    assert_eq!(
        capped.notes[0].text.template,
        "剩余已不足保留的 {value}%，暂停新请求"
    );
    assert_eq!(arg(&capped.notes[0].text), "20");
    let under = project(&[window("w", 79.0)], UsageDisplay::Used, &limits)
        .windows
        .remove(0);
    assert_eq!(
        under.notes[0].text,
        LocalizedText::new("上限 {value}%", ["80".into()])
    );
}

#[test]
fn pace_that_runs_out_before_the_reset_warns_with_a_relative_time() {
    let mut paced = window("w", 40.0);
    paced.pace = Some(QuotaPaceObservation {
        expected_used_percent: 20.0,
        runs_out_at_ms: Some(NOW + 60_000),
        status: QuotaPaceStatus::RunsOutBeforeReset,
    });
    let row = project(&[paced], UsageDisplay::Used, &[]).windows.remove(0);
    assert_eq!(row.tone, QuotaTone::Near);
    assert_eq!(row.notes[0].style, QuotaTimeStyle::Relative);
    assert_eq!(row.notes[0].at_ms, Some(NOW + 60_000));
}

#[test]
fn a_window_stops_being_current_exactly_at_its_reset() {
    let reset = |at| {
        let mut w = window("w", 50.0);
        w.reset_at_ms = at;
        project(&[w], UsageDisplay::Used, &[]).windows.remove(0)
    };
    let before = reset(Some(NOW + 1));
    assert!(before.current);
    assert_eq!(
        before.reset.as_ref().expect("visible reset").text.template,
        "重置于 {value}"
    );
    let at = reset(Some(NOW));
    assert!(!at.current);
    assert_eq!(at.tone, QuotaTone::Muted);
    assert_eq!(
        at.reset.as_ref().expect("visible reset").text.template,
        "原定重置于 {value}"
    );
    assert_eq!(
        at.notes,
        vec![plain_time(LocalizedText::plain("观测已过期"))]
    );
    let unknown = reset(None);
    assert!(unknown.current);
    assert_eq!(unknown.reset, None);
    assert!(unknown.hidden_details.is_empty());
}

#[test]
fn only_the_window_with_an_expired_observation_is_demoted() {
    let mut old = window("old", 10.0);
    old.observed_at_ms = Some(NOW - 10);
    old.expires_at_ms = Some(NOW);
    let mut live = window("live", 10.0);
    live.observed_at_ms = Some(NOW - 10);
    live.expires_at_ms = Some(NOW + 1);
    let group = project(&[old, live], UsageDisplay::Used, &[]);
    assert_eq!(
        group.windows.iter().map(|w| w.current).collect::<Vec<_>>(),
        [false, true]
    );
}

#[test]
fn recorded_and_stale_readings_are_muted_without_per_window_expiry_notes() {
    for (freshness, recorded) in [
        (QuotaFreshness::Stale, false),
        (QuotaFreshness::Fresh, true),
    ] {
        let group = quota_group_display(
            &QuotaGroupInput {
                windows: &[window("w", 100.0)],
                limits: &[],
                freshness,
                recorded,
                display: UsageDisplay::Used,
                now_ms: NOW,
            },
            true,
        );
        let row = &group.windows[0];
        assert_eq!(
            (row.tone, row.status.clone(), row.current),
            (QuotaTone::Muted, None, false)
        );
        assert!(
            row.notes.is_empty(),
            "the group header carries the observation time"
        );
    }
}

#[test]
fn shorter_periods_come_first_and_ties_and_scoped_windows_are_kept_in_report_order() {
    let mut week = window("week", 1.0);
    week.window_ms = Some(604_800_000);
    let mut hours = window("hours", 1.0);
    hours.window_ms = Some(18_000_000);
    let mut sonnet = window("sonnet", 1.0);
    sonnet.window_ms = Some(604_800_000);
    sonnet.model_ids = Some(vec!["sonnet".into(), "haiku".into()]);
    let mut none = window("none", 1.0);
    none.model_ids = Some(vec![]);
    let group = project(&[week, hours, sonnet, none], UsageDisplay::Used, &[]);
    let ids: Vec<_> = group.windows.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, ["hours", "week", "sonnet"]);
    assert_eq!(
        group.windows[2].models,
        Some(LocalizedText::new("仅 {value}", ["sonnet, haiku".into()]))
    );
    assert_eq!(
        group.windows[2].period,
        LocalizedText::new("{value} 天", ["7".into()])
    );
}

#[test]
fn the_summary_quotes_the_riskiest_current_window_then_the_most_used() {
    let mut expired = window("expired", 99.0);
    expired.reset_at_ms = Some(NOW);
    let pick = |windows: &[QuotaWindowObservation], limits: &[QuotaLimit]| {
        let group = project(windows, UsageDisplay::Used, limits);
        group
            .tightest
            .map(|index| group.windows[index as usize].id.clone())
    };
    assert_eq!(
        pick(
            &[window("a", 30.0), window("b", 60.0), expired.clone()],
            &[]
        )
        .as_deref(),
        Some("b")
    );
    // A reached ceiling outranks a window that is merely more used.
    let capped = [QuotaLimit {
        window_id: "a".into(),
        max_used_percent: 30,
        daily_percent: None,
        keep_pace: false,
    }];
    assert_eq!(
        pick(&[window("a", 30.0), window("b", 60.0)], &capped).as_deref(),
        Some("a")
    );
    assert_eq!(pick(&[expired], &[]), None);
}

#[test]
fn period_names_fall_back_from_known_ids_to_the_window_length_to_the_raw_id() {
    assert_eq!(
        period_name("window:90", None),
        LocalizedText::new("{value} 分钟", ["1".into()])
    );
    assert_eq!(
        period_name("vendor:x", Some(7_200_000)),
        LocalizedText::new("{value} 小时", ["2".into()])
    );
    assert_eq!(
        period_name("vendor:x", None),
        LocalizedText::new("{value}窗口", ["vendor:x".into()])
    );
    assert_eq!(period_name("ark:weekly", None), LocalizedText::plain("周"));
    // A limit copied from a conversation record carries no period of its own.
    assert_eq!(period_name("record:0", None), LocalizedText::plain("限额"));
}

#[test]
fn a_configured_limit_warns_fifteen_points_before_it_is_reached() {
    let limits = [QuotaLimit {
        window_id: "w".into(),
        max_used_percent: 80,
        daily_percent: None,
        keep_pace: false,
    }];
    let tone = |used| project(&[window("w", used)], UsageDisplay::Used, &limits).windows[0].tone;
    assert_eq!(tone(64.0), QuotaTone::Normal);
    assert_eq!(tone(65.0), QuotaTone::Near);
    assert_eq!(tone(80.0), QuotaTone::Limit);
}

fn timed_window(id: &str, used: f64, window_ms: i64, reset_at_ms: i64) -> QuotaWindowObservation {
    let mut window = window(id, used);
    window.window_ms = Some(window_ms);
    window.reset_at_ms = Some(reset_at_ms);
    window
}

fn progress_args(row: &QuotaWindowDisplay) -> Vec<String> {
    row.time_progress
        .as_ref()
        .expect("time progress")
        .text
        .args
        .clone()
}

fn assert_marker(row: &QuotaWindowDisplay, expected: f64) {
    let marker = row.time_progress.as_ref().expect("time progress").marker;
    assert!(
        (marker - expected).abs() < 0.000_001,
        "marker {marker} != {expected}"
    );
}

#[test]
fn remaining_time_text_and_marker_follow_the_reading_direction() {
    let seven_days = 604_800_000;
    let left = 241_920_000;
    let row = project(
        &[timed_window("w", 30.0, seven_days, NOW + left)],
        UsageDisplay::Remaining,
        &[],
    )
    .windows
    .remove(0);
    let progress = row.time_progress.as_ref().expect("time progress");
    assert_eq!(progress.text.template, "还剩 {0} / {1} 天");
    assert_eq!(progress_args(&row), ["2.8", "7"]);
    assert_marker(&row, 0.4);
    assert_eq!(row.reset, None);
    assert_eq!(row.hidden_details[0].text.template, "重置于 {value}");
}

#[test]
fn used_time_text_and_marker_follow_the_fill_direction() {
    let seven_days = 604_800_000;
    let left = 241_920_000;
    let row = project(
        &[timed_window("w", 30.0, seven_days, NOW + left)],
        UsageDisplay::Used,
        &[],
    )
    .windows
    .remove(0);
    let progress = row.time_progress.as_ref().expect("time progress");
    assert_eq!(progress.text.template, "已过 {0} / {1} 天");
    assert_eq!(progress_args(&row), ["4.2", "7"]);
    assert_marker(&row, 0.6);
}

#[test]
fn whole_hour_and_minute_windows_use_their_own_units() {
    let five_hours = project(
        &[timed_window("h", 30.0, 18_000_000, NOW + 9_000_000)],
        UsageDisplay::Remaining,
        &[],
    )
    .windows
    .remove(0);
    assert_eq!(
        five_hours
            .time_progress
            .as_ref()
            .expect("time progress")
            .text
            .template,
        "还剩 {0} / {1} 小时"
    );
    assert_eq!(progress_args(&five_hours), ["2.5", "5"]);
    assert_marker(&five_hours, 0.5);

    let minutes = project(
        &[timed_window("m", 30.0, 5_400_000, NOW + 1_800_000)],
        UsageDisplay::Used,
        &[],
    )
    .windows
    .remove(0);
    assert_eq!(
        minutes
            .time_progress
            .as_ref()
            .expect("time progress")
            .text
            .template,
        "已过 {0} / {1} 分钟"
    );
    assert_eq!(progress_args(&minutes), ["60", "90"]);
    assert_marker(&minutes, 60.0 / 90.0);
}

#[test]
fn time_progress_covers_the_two_ends_of_a_window() {
    let seven_days = 604_800_000;
    let reset = NOW + seven_days;
    let fresh = project(
        &[timed_window("w", 0.0, seven_days, reset)],
        UsageDisplay::Used,
        &[],
    )
    .windows
    .remove(0);
    assert_eq!(progress_args(&fresh), ["0", "7"]);
    assert_marker(&fresh, 0.0);

    let mut ending = timed_window("w", 99.0, seven_days, NOW + 60_000);
    ending.observed_at_ms = Some(NOW - 60_000);
    ending.expires_at_ms = Some(NOW + 60_000);
    let ending = project(&[ending], UsageDisplay::Remaining, &[])
        .windows
        .remove(0);
    assert_eq!(progress_args(&ending), ["0", "7"]);
    assert!(ending.time_progress.as_ref().expect("time progress").marker < 0.001);
}

#[test]
fn time_progress_is_hidden_when_the_window_cannot_prove_it() {
    let mut missing_window = timed_window("missing", 30.0, 604_800_000, NOW + 1_000);
    missing_window.window_ms = None;
    let missing_reset = timed_window("no-reset", 30.0, 604_800_000, NOW + 1_000);
    let mut missing_reset = missing_reset;
    missing_reset.reset_at_ms = None;
    let before_start = timed_window("before", 30.0, 604_800_000, NOW + 604_800_001);
    let after_reset = timed_window("after", 30.0, 604_800_000, NOW);
    let mut before_window = timed_window("before-window", 30.0, 3_600_000, NOW + 3_600_000);
    before_window.observed_at_ms = Some(NOW - 1);
    before_window.expires_at_ms = Some(NOW + 1_000);
    let mut impossible = timed_window("impossible", 100.1, 3_600_000, NOW + 3_600_000);
    impossible.observed_at_ms = Some(NOW);
    impossible.expires_at_ms = Some(NOW + 1_000);
    let rows = project(
        &[
            missing_window,
            missing_reset,
            before_start,
            after_reset,
            before_window,
            impossible,
        ],
        UsageDisplay::Used,
        &[],
    );
    assert!(rows.windows.iter().all(|row| row.time_progress.is_none()));
}

#[test]
fn old_readings_keep_the_time_position_until_the_window_resets() {
    for (freshness, recorded) in [
        (QuotaFreshness::Stale, false),
        (QuotaFreshness::Fresh, true),
    ] {
        let group = quota_group_display(
            &QuotaGroupInput {
                windows: &[timed_window("w", 30.0, 604_800_000, NOW + 302_400_000)],
                limits: &[],
                freshness,
                recorded,
                display: UsageDisplay::Used,
                now_ms: NOW,
            },
            true,
        );
        let row = &group.windows[0];
        assert!(!row.current);
        assert_eq!(row.time_progress.as_ref().unwrap().marker, 0.5);
        assert!(row.reset.is_none());
    }
}

#[test]
fn reset_is_inline_near_the_limit_but_hidden_on_a_normal_timed_window() {
    let mut normal = timed_window("normal", 30.0, 604_800_000, NOW + 1_000_000);
    normal.observed_at_ms = Some(NOW - 1_000);
    normal.expires_at_ms = Some(NOW + 1_000);
    let normal = project(&[normal], UsageDisplay::Used, &[])
        .windows
        .remove(0);
    assert_eq!(normal.reset, None);
    assert_eq!(normal.hidden_details[0].text.template, "重置于 {value}");

    let mut near = timed_window("near", 91.0, 604_800_000, NOW + 1_000_000);
    near.observed_at_ms = Some(NOW - 1_000);
    near.expires_at_ms = Some(NOW + 1_000);
    let near = project(&[near], UsageDisplay::Used, &[]).windows.remove(0);
    assert!(near.time_progress.is_some());
    assert_eq!(
        near.reset.as_ref().expect("visible reset").text.template,
        "重置于 {value}"
    );
    assert!(near.hidden_details.is_empty());
}

#[test]
fn a_configured_limit_is_hidden_until_it_is_close() {
    let limits = [QuotaLimit {
        window_id: "w".into(),
        max_used_percent: 80,
        daily_percent: None,
        keep_pace: false,
    }];
    let normal = project(&[window("w", 30.0)], UsageDisplay::Used, &limits)
        .windows
        .remove(0);
    assert!(normal.notes.is_empty());
    assert_eq!(
        normal.hidden_details[0].text,
        LocalizedText::new("上限 {value}%", ["80".into()])
    );
    let near = project(&[window("w", 65.0)], UsageDisplay::Used, &limits)
        .windows
        .remove(0);
    assert_eq!(
        near.notes[0].text,
        LocalizedText::new("上限 {value}%", ["80".into()])
    );
}

#[test]
fn daily_status_distinguishes_route_allowance_from_the_whole_window_and_expires() {
    let limits = [QuotaLimit {
        window_id: "week".into(),
        daily_percent: Some(14),
        max_used_percent: 100,
        keep_pace: false,
    }];
    let mut week = window("week", 52.);
    week.policy = Some(crate::QuotaPolicyObservation {
        route_name: Some("worker".into()),
        daily_used_percent: Some(14.),
        daily_reset_at_ms: Some(NOW + 10_000),
    });
    let project_one = |w: &QuotaWindowObservation| {
        project(std::slice::from_ref(w), UsageDisplay::Remaining, &limits)
            .windows
            .remove(0)
    };
    let row = project_one(&week);
    assert_eq!(row.tone, QuotaTone::Limit);
    assert_eq!(row.reading_tone, QuotaTone::Normal);
    assert_eq!(row.reading, 48);
    assert_eq!(row.status, Some(LocalizedText::plain("已达每日上限")));
    assert!(row.notes.iter().any(|n| n.text.args == ["14", "14"]));
    assert!(row.notes.iter().any(|n| n.text.args == ["worker"]));
    assert!(row.notes.iter().any(|n| n.at_ms == Some(NOW + 10_000)));
    week.policy.as_mut().unwrap().daily_used_percent = Some(10.);
    let normal = project_one(&week);
    assert!(normal.notes.is_empty());
    assert!(
        normal
            .hidden_details
            .iter()
            .any(|n| n.text.args == ["10", "14"])
    );
    assert!(
        normal
            .hidden_details
            .iter()
            .any(|n| n.text.args == ["worker"])
    );
    week.policy.as_mut().unwrap().daily_used_percent = Some(13.5);
    assert_eq!(
        project_one(&week).status,
        Some(LocalizedText::plain("接近每日上限"))
    );
    week.policy.as_mut().unwrap().daily_reset_at_ms = Some(NOW);
    week.used_percent = 86.;
    assert_eq!(project_one(&week).tone, QuotaTone::Normal);
    week.policy.as_mut().unwrap().daily_reset_at_ms = Some(NOW + 60_000);
    week.expires_at_ms = Some(NOW);
    week.observed_at_ms = Some(NOW - 1);
    let stale = project_one(&week);
    assert!(stale.status.is_none());
    assert!(!stale.notes.iter().any(|n| n.text.args == ["13.5", "14"]));
}
