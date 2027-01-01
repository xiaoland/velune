use serde::Deserialize;
use std::path::Path;
use velune_gateway::AnalyticsRecord;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rates {
    rates: Vec<Rate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Rate {
    provider_id: String,
    model_record_key: String,
    pub(super) currency: String,
    pub(super) version: String,
    input: u64,
    output: u64,
    cache_read: Option<u64>,
    cache_creation: Option<u64>,
}

impl Rates {
    pub(super) fn load(home: &Path) -> Self {
        let path = home.join("analytics-rates.json");
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|error| {
                tracing::warn!(event = "analytics_rate_card_invalid", %error);
                Self::default()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => {
                tracing::warn!(event = "analytics_rate_card_unavailable", %error);
                Self::default()
            }
        }
    }

    pub(super) fn estimate(&self, record: &AnalyticsRecord) -> Option<(u64, &Rate)> {
        if !record.usage_complete {
            return None;
        }
        let mut matches = self.rates.iter().filter(|rate| {
            rate.provider_id == record.provider_id
                && rate.model_record_key == record.model_record_key
        });
        let rate = matches.next()?;
        if matches.next().is_some()
            || rate.currency.len() != 3
            || !rate.currency.bytes().all(|c| c.is_ascii_uppercase())
            || rate.version.trim().is_empty()
        {
            return None;
        }
        let meter = &record.usage;
        let input = meter.input?;
        let output = meter.output?;
        let cache_read = rate.cache_read?;
        let cache_creation = rate.cache_creation?;
        let weighted = if cache_read == rate.input && cache_creation == rate.input {
            u128::from(input) * u128::from(rate.input)
        } else {
            let read = meter.cache_read_input.or(meter.cached_input)?;
            let creation = match meter.cache_creation_input {
                Some(tokens) => tokens,
                None if matches!(
                    record.protocol,
                    velune_gateway::Protocol::ChatCompletions
                        | velune_gateway::Protocol::Responses
                        | velune_gateway::Protocol::Gemini
                ) =>
                {
                    0
                }
                None => return None,
            };
            let ordinary = input.checked_sub(read)?.checked_sub(creation)?;
            (u128::from(ordinary) * u128::from(rate.input))
                .checked_add(u128::from(read) * u128::from(cache_read))?
                .checked_add(u128::from(creation) * u128::from(cache_creation))?
        };
        let total = weighted.checked_add(u128::from(output) * u128::from(rate.output))?;
        let micros = u64::try_from(total.checked_add(500_000)? / 1_000_000).ok()?;
        (micros <= i64::MAX as u64).then_some((micros, rate))
    }
}
