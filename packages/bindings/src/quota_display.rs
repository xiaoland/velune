use super::*;

/// Project one account's quota windows into rows ready to lay out; see `velune_application_api::quota_display`.
#[uniffi::export]
pub fn project_quota_group(
    windows: Vec<QuotaWindowObservation>,
    limits: Vec<QuotaLimit>,
    freshness: QuotaFreshness,
    recorded: bool,
    display: UsageDisplay,
    now_ms: i64,
    models_in_view: bool,
) -> QuotaGroupDisplay {
    quota_group_display(
        &QuotaGroupInput {
            windows: &windows,
            limits: &limits,
            freshness,
            recorded,
            display,
            now_ms,
        },
        models_in_view,
    )
}

#[uniffi::export]
pub fn quota_window_name(id: String, window_ms: Option<i64>) -> LocalizedText {
    velune_application_api::quota_window_name(&id, window_ms)
}

#[uniffi::export]
pub fn quota_ceiling_text(limit: u8, display: UsageDisplay, reached: bool) -> LocalizedText {
    velune_application_api::quota_ceiling_text(limit, display, reached)
}

#[uniffi::export]
pub fn quota_limit_option(limit: u8, display: UsageDisplay) -> LocalizedText {
    velune_application_api::quota_limit_option(limit, display)
}

#[uniffi::export]
pub fn quota_balance_name(id: String, unit: String) -> LocalizedText {
    velune_application_api::quota_balance_name(&id, &unit)
}

#[uniffi::export]
pub fn quota_credits_text(credits: ComposerQuotaCredits, last_reading: bool) -> LocalizedText {
    velune_application_api::quota_credits_text(&credits, last_reading)
}

#[uniffi::export]
pub fn quota_origin_label(origin: QuotaOrigin) -> LocalizedText {
    velune_application_api::quota_origin_label(origin)
}

#[uniffi::export]
pub fn quota_status_text(
    quota: QuotaObservation,
    problem: Option<String>,
    last_reading: bool,
) -> QuotaTimedText {
    velune_application_api::quota_status_text(&quota, problem.as_deref(), last_reading)
}

#[uniffi::export]
pub fn quota_status_display(
    quota: QuotaObservation,
    problem: Option<String>,
    last_reading: bool,
) -> QuotaStatusDisplay {
    velune_application_api::quota_status_display(&quota, problem.as_deref(), last_reading)
}
