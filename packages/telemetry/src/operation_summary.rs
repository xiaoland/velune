use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(60);
const BIN_MS: u64 = 10;
const BINS: usize = 501;
const MAX_OPERATIONS: usize = 256;

struct Distribution {
    bins: [u64; BINS],
    count: u64,
    max_ms: u64,
}
impl Default for Distribution {
    fn default() -> Self {
        Self {
            bins: [0; BINS],
            count: 0,
            max_ms: 0,
        }
    }
}
impl Distribution {
    fn record(&mut self, ms: u64) {
        let bin = (ms.div_ceil(BIN_MS) as usize).min(BINS - 1);
        self.bins[bin] += 1;
        self.count += 1;
        self.max_ms = self.max_ms.max(ms);
    }
    fn percentile(&self, percent: u64) -> u64 {
        let rank = (self.count * percent).div_ceil(100);
        let mut seen = 0;
        for (bin, count) in self.bins.iter().enumerate() {
            seen += count;
            if seen >= rank {
                return (bin as u64 * BIN_MS).min(self.max_ms);
            }
        }
        self.max_ms
    }
}

struct Window {
    started: Instant,
    closed: bool,
    operations: BTreeMap<&'static str, Distribution>,
}
pub(crate) struct Summaries(Mutex<Window>);
impl Default for Summaries {
    fn default() -> Self {
        Self(Mutex::new(Window {
            started: Instant::now(),
            closed: false,
            operations: BTreeMap::new(),
        }))
    }
}

impl Summaries {
    pub(crate) fn record(&self, operation: &'static str, elapsed: Duration) -> bool {
        // await_changes normally waits for a change or a polling deadline.
        let limit = if operation == "bindings.await_changes" {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(250)
        };
        if elapsed >= limit {
            return false;
        }
        let mut window = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if window.closed
            || (window.operations.len() >= MAX_OPERATIONS
                && !window.operations.contains_key(operation))
        {
            return false;
        }
        window
            .operations
            .entry(operation)
            .or_default()
            .record(elapsed.as_millis() as u64);
        true
    }

    pub(crate) fn close(&self, dispatch: &tracing::Dispatch) {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .closed = true;
        self.flush(dispatch, true);
    }

    pub(crate) fn flush(&self, dispatch: &tracing::Dispatch, force: bool) {
        let (elapsed, operations) = {
            let mut window = self.0.lock().unwrap_or_else(|error| error.into_inner());
            let elapsed = window.started.elapsed();
            if !force && elapsed < WINDOW {
                return;
            }
            window.started = Instant::now();
            (elapsed, std::mem::take(&mut window.operations))
        };
        tracing::dispatcher::with_default(dispatch, || {
            for (operation, distribution) in operations {
                let bins: Vec<_> = distribution
                    .bins
                    .iter()
                    .enumerate()
                    .filter(|(_, count)| **count != 0)
                    .map(|(bin, count)| ((bin as u64 * BIN_MS).min(distribution.max_ms), *count))
                    .collect();
                let histogram = serde_json::to_string(&bins).expect("serialize duration histogram");
                tracing::event!(name: "velune.operation.summary", target: "velune_telemetry", parent: None, tracing::Level::INFO,
                    velune.event.name = "velune.operation.summary", velune.operation = operation,
                    velune.outcome = "success", count = distribution.count,
                    window_ms = elapsed.as_millis() as u64, p50_ms = distribution.percentile(50),
                    p95_ms = distribution.percentile(95), max_ms = distribution.max_ms,
                    histogram = histogram.as_str());
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distribution_preserves_count_tail_and_maximum() {
        let mut distribution = Distribution::default();
        for ms in [1, 2, 10, 12, 249] {
            distribution.record(ms);
        }
        assert_eq!(distribution.count, 5);
        assert_eq!(distribution.percentile(50), 10);
        assert_eq!(distribution.percentile(95), 249);
        assert_eq!(distribution.max_ms, 249);
        let summaries = Summaries::default();
        assert!(summaries.record("bindings.await_changes", Duration::from_secs(1)));
        assert!(!summaries.record("bindings.await_changes", Duration::from_secs(5)));
        assert!(!summaries.record("bindings.read_conversation", Duration::from_millis(250)));
        summaries.close(&tracing::Dispatch::none());
        assert!(!summaries.record("bindings.await_changes", Duration::from_millis(10)));
    }
}
