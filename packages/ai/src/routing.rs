use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum RoutePreference {
    Balanced,
    FreeFirst,
    Expiring,
    Speed,
    Cheapest,
    Load,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelRate {
    pub model_id: String,
    pub input_cents_per_million: u64,
    pub output_cents_per_million: u64,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreditBudget {
    /// USD cents. Omit both balanceCents and asOfMs to require an observed USD balance.
    pub reserve_cents: u64,
    pub balance_cents: Option<u64>,
    pub as_of_ms: Option<i64>,
    /// Manual balance is no longer usable at this Unix millisecond.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderBudget {
    /// Native model IDs, not record keys.
    #[serde(default)]
    pub free_models: Vec<String>,
    #[serde(default)]
    pub rates: Vec<ModelRate>,
    pub credits: Option<CreditBudget>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaLimit {
    pub window_id: String,
    pub max_used_percent: u8,
    /// Percentage points of the whole window per local calendar day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_percent: Option<u8>,
    #[serde(default)]
    pub keep_pace: bool,
}

impl QuotaLimit {
    pub fn daily_reached(&self, used: f64) -> bool {
        self.daily_percent
            .is_some_and(|max| f64::from(max) - used <= 0.000001)
    }

    // Earliest time at which the configured pace allows this observed usage.
    pub fn pace_resume(&self, used: f64, period: i64, reset: i64) -> Option<i64> {
        if !self.keep_pace || period <= 0 || used >= f64::from(self.max_used_percent) {
            return None;
        }
        let fraction = 1.0 - used / f64::from(self.max_used_percent);
        Some(reset.saturating_sub((fraction * period as f64).floor() as i64))
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum RoutingStrategy {
    Smart,
    Order,
    Rotate,
    Weight,
}

fn enabled_by_default() -> bool {
    true
}

fn is_enabled(value: &bool) -> bool {
    *value
}

// The MCP reference owns the identity. Generate both flat JSON records from
// the same fields so a request cannot override recordKey or omit a new field
// from the conversion. UniFFI also needs the persisted record to stay flat.
macro_rules! route_records {
    ($($(#[$attr:meta])* $field:ident: $ty:ty),* $(,)?) => {
        #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
        #[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        pub struct RouteSpec {
            $($(#[$attr])* pub $field: $ty,)*
        }

        #[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        pub struct ModelRoute {
            pub record_key: String,
            $($(#[$attr])* pub $field: $ty,)*
        }

        impl RouteSpec {
            pub fn with_id(self, record_key: String) -> ModelRoute {
                ModelRoute { record_key, $($field: self.$field,)* }
            }
        }

        impl ModelRoute {
            pub fn into_spec(self) -> RouteSpec {
                RouteSpec { $($field: self.$field,)* }
            }
        }
    };
}

route_records! {
    name: String,
    /// Ordered provider model record keys or nested route IDs.
    members: Vec<String>,
    strategy: RoutingStrategy,
    #[serde(default)]
    weights: BTreeMap<String, u32>,
    /// Omit for automatic affinity. True pins the session, false reselects on every request.
    sticky: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preference: Option<RoutePreference>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    standby: Vec<String>,
    /// Provider ID → per-window replacements. Missing windows inherit from
    /// the child route or provider. The outermost matching rule wins.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    quota_limits: BTreeMap<String, Vec<QuotaLimit>>,
    /// False keeps the route and its members but removes it from new turns.
    #[serde(default = "enabled_by_default", skip_serializing_if = "is_enabled")]
    enabled: bool,
}

impl ModelRoute {
    pub fn valid_id(value: &str) -> bool {
        !value.is_empty()
            && value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
    }

    pub fn effective_limits<'a>(
        path: impl IntoIterator<Item = &'a ModelRoute>,
        provider: &str,
        defaults: &'a [QuotaLimit],
    ) -> Vec<QuotaLimit> {
        Self::effective_limits_with_source(path, provider, defaults)
            .into_iter()
            .map(|(limit, _)| limit.clone())
            .collect()
    }

    /// The outermost rule for each window wins. No route key means a provider default.
    pub fn effective_limits_with_source<'a>(
        path: impl IntoIterator<Item = &'a ModelRoute>,
        provider: &str,
        defaults: &'a [QuotaLimit],
    ) -> Vec<(&'a QuotaLimit, Option<&'a str>)> {
        let mut limits = Vec::<(&QuotaLimit, Option<&str>)>::new();
        let overrides = path.into_iter().flat_map(|route| {
            route
                .quota_limits
                .get(provider)
                .into_iter()
                .flatten()
                .map(move |rule| (rule, Some(route.record_key.as_str())))
        });
        for (rule, owner) in overrides.chain(defaults.iter().map(|v| (v, None))) {
            if !limits.iter().any(|(v, _)| v.window_id == rule.window_id) {
                limits.push((rule, owner));
            }
        }
        limits
    }

    pub fn keeps_session(&self) -> bool {
        self.sticky.unwrap_or(
            matches!(
                self.strategy,
                RoutingStrategy::Smart | RoutingStrategy::Order
            ) && self.preference != Some(RoutePreference::Load),
        )
    }
}
