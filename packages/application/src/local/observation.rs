//! In-memory observations. Failure never replaces the last successful value.
use std::collections::BTreeMap;
use velune_application_api::Failure;

#[derive(Clone, Debug)]
pub(super) struct Known<T> {
    pub value: T,
    pub at_ms: i64,
}

#[derive(Clone, Debug)]
pub(super) struct Observation<T> {
    pub generation: u64,
    pub version: u64,
    pub last_good: Option<Known<T>>,
    pub failure: Option<Known<Failure>>,
    pub in_flight: Option<u64>,
}

pub(super) struct Observations<K, T> {
    entries: BTreeMap<K, Observation<T>>,
    sequence: u64,
}

impl<K, T> Default for Observations<K, T> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            sequence: 0,
        }
    }
}

impl<K: Ord, T> Observations<K, T> {
    pub fn get(&self, key: &K) -> Option<&Observation<T>> {
        self.entries.get(key)
    }

    pub fn ensure(&mut self, key: K) -> &Observation<T> {
        self.entries.entry(key).or_insert_with(|| {
            self.sequence += 1;
            Observation {
                generation: self.sequence,
                version: self.sequence,
                last_good: None,
                failure: None,
                in_flight: None,
            }
        })
    }

    pub fn begin(&mut self, key: K) -> u64 {
        self.sequence += 1;
        let attempt = self.sequence;
        let entry = self.entries.entry(key).or_insert_with(|| Observation {
            generation: attempt,
            version: 0,
            last_good: None,
            failure: None,
            in_flight: None,
        });
        entry.in_flight = Some(attempt);
        entry.version = attempt;
        attempt
    }

    pub fn settle(
        &mut self,
        key: &K,
        attempt: u64,
        at_ms: i64,
        result: Result<T, Failure>,
    ) -> Option<&Observation<T>> {
        let entry = self.entries.get_mut(key)?;
        if entry.in_flight != Some(attempt) {
            return None;
        }
        entry.in_flight = None;
        self.sequence += 1;
        entry.version = self.sequence;
        match result {
            Ok(value) => {
                entry.last_good = Some(Known { value, at_ms });
                entry.failure = None;
            }
            Err(value) => entry.failure = Some(Known { value, at_ms }),
        }
        Some(entry)
    }

    pub fn invalidate(&mut self, matches: impl Fn(&K) -> bool) {
        self.entries.retain(|key, _| !matches(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_results_cannot_install_after_invalidation_or_new_attempt() {
        let mut observations = Observations::default();
        let old = observations.begin("source");
        observations.invalidate(|key| *key == "source");
        let current = observations.begin("source");
        assert!(
            observations
                .settle(&"source", old, 1, Ok(vec!["old"]))
                .is_none()
        );
        let installed = observations
            .settle(&"source", current, 2, Ok(vec!["new"]))
            .unwrap();
        assert_eq!(installed.generation, current);
        assert_eq!(installed.last_good.as_ref().unwrap().value, ["new"]);
        let stale = observations.begin("source");
        let latest = observations.begin("source");
        assert!(
            observations
                .settle(&"source", latest, 3, Ok(vec![]))
                .is_some()
        );
        assert!(
            observations
                .settle(&"source", stale, 4, Ok(vec!["old"]))
                .is_none()
        );
    }
}
