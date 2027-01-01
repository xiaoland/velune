use super::*;
use chrono::{Local, TimeZone};
use rusqlite::{Connection, OptionalExtension, params};
use velune_ai::{CreditBudget, ProviderBudget};

fn day(now: i64) -> Option<(i64, i64)> {
    let date = Local.timestamp_millis_opt(now).single()?.date_naive();
    let midnight = |d: chrono::NaiveDate| {
        Some(
            d.and_hms_opt(0, 0, 0)?
                .and_local_timezone(Local)
                .earliest()?
                .timestamp_millis(),
        )
    };
    Some((midnight(date)?, midnight(date.succ_opt()?)?))
}

// A quota reset within the day starts a new counter, not a new daily allowance.
// Repeated or out-of-order observations must not charge the same usage twice.
#[derive(Default, Clone, Copy)]
struct Counter {
    at: i64,
    reset: Option<i64>,
    high: f64,
    used: f64,
}
impl Counter {
    fn observe(&mut self, start: i64, at: i64, reset: Option<i64>, value: f64) {
        if at <= self.at {
            return;
        }
        let reset_in_day = self
            .reset
            .is_some_and(|r| r <= at && r >= start && reset != self.reset);
        if self.at < start {
            self.used = 0.;
        }
        if reset_in_day {
            self.high = 0.
        }
        if at >= start && self.at > 0 {
            self.used += (value - self.high).max(0.);
        }
        self.high = if self.at == 0 || self.reset.is_some_and(|r| r <= at && reset != self.reset) {
            value
        } else {
            self.high.max(value)
        };
        self.reset = reset;
        self.at = at;
    }
}
impl GatewayView {
    fn database(&self) -> rusqlite::Result<Connection> {
        let db = Connection::open(self.service.home.join("routing-budget.sqlite3"))?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS daily (
            account TEXT, window TEXT, at INTEGER, reset INTEGER, high REAL, used REAL,
            PRIMARY KEY(account,window));
            CREATE TABLE IF NOT EXISTS costs (
            gateway TEXT, provider TEXT, baseline INTEGER, spent INTEGER,
            PRIMARY KEY(gateway,provider,baseline));",
        )?;
        Ok(db)
    }
    pub(super) fn allowance(
        &self,
        provider: &str,
        w: &QuotaWindow,
        now: i64,
    ) -> Option<(f64, i64)> {
        let (start, end) = day(now)?;
        if w.observed_at_ms < start {
            return None;
        }
        let epoch = self.bindings.get(provider)?.binding.as_ref()?.epoch();
        let account = format!(
            "{}-{epoch}",
            crate::quota_history::QuotaHistory::name(&self.gateway_id, provider)
        );
        let key = serde_json::to_string(&(&w.id, &w.model_ids)).ok()?;
        let mut db = self.database().ok()?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .ok()?;
        let saved = tx
            .query_row(
                "SELECT at,reset,high,used FROM daily WHERE account=? AND window=?",
                params![account, key],
                |r| {
                    Ok(Counter {
                        at: r.get(0)?,
                        reset: r.get(1)?,
                        high: r.get(2)?,
                        used: r.get(3)?,
                    })
                },
            )
            .optional()
            .ok()?;
        let mut counter = saved.unwrap_or_default();
        if counter.at == w.observed_at_ms {
            return Some((counter.used, end));
        }
        if counter.at > w.observed_at_ms {
            return None;
        }
        let points = self
            .service
            .history
            .read(
                &self.gateway_id,
                provider,
                &epoch,
                counter.at.max(start - 86400000),
                now,
            )
            .ok()?;
        for p in points {
            if let Some(sample) = p
                .windows
                .iter()
                .find(|v| v.id == w.id && v.model_ids == w.model_ids)
            {
                counter.observe(
                    start,
                    p.observed_at_ms,
                    sample.reset_at_ms,
                    sample.used_percent,
                );
            }
        }
        counter.observe(start, w.observed_at_ms, w.reset_at_ms, w.used_percent);
        tx.execute(
            "INSERT OR REPLACE INTO daily VALUES(?,?,?,?,?,?)",
            params![
                account,
                key,
                counter.at,
                counter.reset,
                counter.high,
                counter.used
            ],
        )
        .ok()?;
        tx.commit().ok()?;
        Some((counter.used, end))
    }
    pub(super) fn balance(&self, provider: &str, b: &CreditBudget) -> Option<u64> {
        if let Some(initial) = b.balance_cents {
            if b.expires_at_ms.is_some_and(|end| end <= now_ms()) {
                return None;
            }
            let spent: Option<i64> = self
                .database()
                .ok()?
                .query_row(
                    "SELECT spent FROM costs WHERE gateway=? AND provider=? AND baseline=?",
                    params![self.gateway_id, provider, b.as_of_ms?],
                    |row| row.get(0),
                )
                .optional()
                .ok()?
                .unwrap_or(Some(0));
            return Some(initial.saturating_sub(u64::try_from(spent?).ok()?.div_ceil(1_000_000)));
        }
        let entry = self
            .service
            .query_binding(
                &self.gateway_id,
                provider,
                Refresh::IfDue,
                Some(self.bindings.get(provider)?),
            )
            .ok()?
            .observation;
        if entry.freshness != QuotaFreshness::Fresh {
            return None;
        }
        let amount = entry
            .balances
            .iter()
            .find(|b| {
                b.unit.eq_ignore_ascii_case("USD") && (b.id == "balance" || b.id == "balance:USD")
            })?
            .amount;
        amount.is_finite().then_some((amount * 100.).floor() as u64)
    }
    pub(super) fn debit(
        &self,
        provider: &str,
        model: &str,
        b: &ProviderBudget,
        usage: velune_gateway::TokenUsage,
    ) -> rusqlite::Result<()> {
        let Some(base) = b.credits.as_ref().and_then(|v| v.as_of_ms) else {
            return Ok(());
        };
        let Some(rate) = b.rates.iter().find(|r| r.model_id == model) else {
            return Ok(());
        };
        // NULL means an unpriced response. Only a new balance reading can reconcile it.
        let amount = usage.input.zip(usage.output).and_then(|(i, o)| {
            let input = i.checked_mul(rate.input_cents_per_million)?;
            i64::try_from(input.checked_add(o.checked_mul(rate.output_cents_per_million)?)?).ok()
        });
        self.database()?.execute("INSERT INTO costs VALUES(?,?,?,?) ON CONFLICT(gateway,provider,baseline) DO UPDATE SET spent=spent+excluded.spent",params![self.gateway_id,provider,base,amount])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reset_does_not_refill_the_daily_budget() {
        let mut counter = Counter::default();
        for (at, reset, value) in [
            (9, 15, 87.),
            (11, 15, 93.),
            (12, 15, 92.),
            (13, 15, 94.),
            (17, 25, 7.),
            (17, 25, 7.),
        ] {
            counter.observe(10, at, Some(reset), value);
        }
        assert_eq!(counter.used, 14.);
        counter.observe(20, 21, Some(25), 10.);
        assert_eq!(counter.used, 3.);
    }
}

#[cfg(test)]
#[test]
fn manual_credit_estimate_survives_restart_and_stops_on_unreported_usage() {
    let home = tempfile::tempdir().unwrap();
    let open = || SubscriptionQuota::new(home.path().into(), &[], Default::default()).source("g");
    let source = open();
    let mut credits = CreditBudget {
        as_of_ms: Some(50),
        reserve_cents: 100,
        balance_cents: Some(500),
        expires_at_ms: None,
    };
    let budget = ProviderBudget {
        rates: vec![velune_ai::ModelRate {
            model_id: "model".into(),
            input_cents_per_million: 100,
            output_cents_per_million: 500,
        }],
        credits: Some(credits.clone()),
        ..Default::default()
    };
    source.record_usage(
        "p",
        "model",
        &budget,
        velune_gateway::TokenUsage {
            input: Some(50_000),
            output: Some(100_000),
            ..Default::default()
        },
    );
    drop(source);
    let other = open();
    assert_eq!(other.usd_cents("p", &credits), Some(445));
    credits.expires_at_ms = Some(now_ms());
    assert_eq!(other.usd_cents("p", &credits), None);
    credits.expires_at_ms = None;
    assert_eq!(other.usd_cents("p2", &credits), Some(500));
    other.record_usage("p", "model", &budget, Default::default());
    assert_eq!(other.usd_cents("p", &credits), None);
    credits.as_of_ms = Some(60);
    assert_eq!(other.usd_cents("p", &credits), Some(500));
}
