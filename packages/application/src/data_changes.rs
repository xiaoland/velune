use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    task::Waker,
    time::{SystemTime, UNIX_EPOCH},
};
use velune_application_api::{DataCursor, DataTopic};

#[derive(Clone)]
pub(crate) struct DataChanges(Arc<Mutex<State>>);

struct State {
    epoch: u64,
    versions: BTreeMap<DataTopic, u64>,
    owner: Option<Waker>,
    refresh: Option<Waker>,
}

impl Default for DataChanges {
    fn default() -> Self {
        let epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |now| now.as_nanos() as u64);
        Self(Arc::new(Mutex::new(State {
            epoch,
            versions: BTreeMap::new(),
            owner: None,
            refresh: None,
        })))
    }
}

impl DataChanges {
    pub(crate) fn attach(&self, owner: Option<Waker>, refresh: Option<Waker>) {
        let mut state = self.0.lock().unwrap();
        state.owner = owner;
        state.refresh = refresh;
    }

    pub(crate) fn refresh_pending(&self) {
        if let Some(waker) = &self.0.lock().unwrap().refresh {
            waker.wake_by_ref();
        }
    }

    pub(crate) fn publish(&self, topic: DataTopic) {
        let owner = {
            let mut state = self.0.lock().unwrap();
            let epoch = state.epoch;
            let version = state.versions.entry(topic).or_insert(epoch);
            *version = version.wrapping_add(1);
            state.owner.clone()
        };
        if let Some(owner) = owner {
            owner.wake();
        }
    }

    pub(crate) fn changes_since(&self, watches: &[DataCursor]) -> Vec<DataCursor> {
        let state = self.0.lock().unwrap();
        watches
            .iter()
            .filter_map(|watch| {
                let cursor = state
                    .versions
                    .get(&watch.topic)
                    .copied()
                    .unwrap_or(state.epoch);
                (cursor != watch.cursor).then_some(DataCursor {
                    topic: watch.topic,
                    cursor,
                })
            })
            .collect()
    }
}
