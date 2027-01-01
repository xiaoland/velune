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
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RateLimit {
    pub window_minutes: Option<u64>,
    pub used_percent: u32,
    pub resets_at_unix_ms: Option<i64>,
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
