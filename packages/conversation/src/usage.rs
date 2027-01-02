use super::*;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TurnUsage {
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    #[serde(default)]
    pub context_tokens: Option<u64>,
    #[serde(default)]
    pub context_window: Option<u64>,
    #[serde(default)]
    pub session_cost_micro_usd: Option<u64>,
    #[serde(default)]
    pub rate_limits: Vec<RateLimit>,
    /// The native input counter reports ordinary input, with cache reads and
    /// writes recorded separately (Cohub). Other adapters report inclusive input.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[uniffi(default = false)]
    pub split_input: bool,
    /// The model of the latest context sample, which can differ from the turn's first model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub context_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub prompt_cache: Option<PromptCache>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RateLimit {
    pub window_minutes: Option<u64>,
    pub used_percent: u32,
    pub resets_at_unix_ms: Option<i64>,
}

/// A main-session cache access with a reported lifetime. Times use the execution host's clock.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct PromptCache {
    pub expires_at_unix_ms: i64,
    pub ttl_seconds: u32,
}

impl PromptCache {
    pub fn observe(previous: Option<Self>, usage: &serde_json::Value, at_ms: i64) -> Option<Self> {
        let count = |key: &str| usage[key].as_u64().unwrap_or_default();
        let ttl_seconds = if count("cache_creation_input_tokens") > 0 {
            let creation = &usage["cache_creation"];
            if creation["ephemeral_5m_input_tokens"]
                .as_u64()
                .unwrap_or_default()
                > 0
            {
                300
            } else if creation["ephemeral_1h_input_tokens"]
                .as_u64()
                .unwrap_or_default()
                > 0
            {
                3600
            } else {
                return None;
            }
        } else if count("cache_read_input_tokens") > 0 {
            previous?.ttl_seconds
        } else {
            return previous;
        };
        Some(Self {
            expires_at_unix_ms: at_ms.checked_add(i64::from(ttl_seconds) * 1000)?,
            ttl_seconds,
        })
    }
}

impl TurnUsage {
    pub fn inclusive_input(&self) -> Option<u64> {
        self.input_tokens.map(|input| {
            if self.split_input {
                input
                    .saturating_add(self.cache_read_tokens.unwrap_or_default())
                    .saturating_add(self.cache_write_tokens.unwrap_or_default())
            } else {
                input
            }
        })
    }

    /// A read can be subtracted only when it belongs to reported input.
    pub fn known_cache_read(&self) -> Option<u64> {
        let read = self.cache_read_tokens?;
        (read <= self.inclusive_input()?).then_some(read)
    }

    pub fn add(&mut self, later: &TurnUsage) {
        fn sum(total: &mut Option<u64>, value: Option<u64>) {
            *total = total.zip(value).map(|(a, b)| a.saturating_add(b));
        }
        sum(&mut self.input_tokens, later.input_tokens);
        sum(&mut self.cache_read_tokens, later.cache_read_tokens);
        sum(&mut self.cache_write_tokens, later.cache_write_tokens);
        sum(&mut self.output_tokens, later.output_tokens);
        sum(&mut self.reasoning_tokens, later.reasoning_tokens);
        if later.context_model.is_some() {
            self.context_model = later.context_model.clone();
            self.context_window = later.context_window;
            self.prompt_cache = later.prompt_cache;
        }
        if later.context_tokens.is_some() {
            self.context_tokens = later.context_tokens;
        }
        if later.context_window.is_some() {
            self.context_window = later.context_window;
        }
        if later.session_cost_micro_usd.is_some() {
            self.session_cost_micro_usd = later.session_cost_micro_usd;
        }
        if !later.rate_limits.is_empty() {
            self.rate_limits = later.rate_limits.clone();
        }
    }
}

pub fn micro_usd(dollars: f64) -> Option<u64> {
    (dollars.is_finite() && dollars > 0.0).then(|| (dollars * 1_000_000.0).round() as u64)
}
