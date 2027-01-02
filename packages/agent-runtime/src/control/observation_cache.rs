use super::{FileWatch, Observation, Target};
use crate::probe::ProbeBudget;
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

// File changes are a prompt to re-read evidence, never proof of takeover
// eligibility. Periodically re-identify the holder even if all files are quiet.
const MAX_AGE: Duration = Duration::from_secs(30);
const CAPACITY: usize = 32;

struct Entry {
    target: Target,
    watch: FileWatch,
    observation: Observation,
    checked: Instant,
}

static CACHE: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

pub(super) fn unchanged(target: &Target, budget: &ProbeBudget) -> Option<Observation> {
    let entry = {
        let mut cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
        let position = cache.iter().position(|entry| &entry.target == target)?;
        cache.remove(position)?
    };
    if entry.checked.elapsed() >= MAX_AGE || !watch_matches(target, &entry.watch, budget) {
        return None;
    }
    let observation = entry.observation.clone();
    let mut cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
    if !cache.iter().any(|other| other.target == entry.target) {
        cache.push_front(entry);
        cache.truncate(CAPACITY);
    }
    Some(observation)
}

pub(super) fn forget(target: &Target) {
    CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .retain(|entry| &entry.target != target);
}

pub(super) fn remember(target: &Target, watch: FileWatch, observation: &Observation) {
    if watch.is_empty() || (cfg!(unix) && target.execution.is_local() && !matches(&watch)) {
        return;
    }
    let mut cache = CACHE.lock().unwrap_or_else(|error| error.into_inner());
    cache.retain(|entry| &entry.target != target);
    cache.push_front(Entry {
        target: target.clone(),
        watch,
        observation: observation.clone(),
        checked: Instant::now(),
    });
    cache.truncate(CAPACITY);
}

fn watch_matches(target: &Target, watch: &FileWatch, budget: &ProbeBudget) -> bool {
    if cfg!(unix) && target.execution.is_local() {
        return matches(watch);
    }
    let helper = target.execution.python_helper(
        "control_owner.py",
        include_str!("../../resources/control_owner.py"),
    );
    target
        .execution
        .probe_output(
            helper,
            serde_json::to_vec(&serde_json::json!({"watch": watch})).ok(),
            target.os_home.as_deref(),
            budget,
        )
        .ok()
        .and_then(|bytes| serde_json::from_slice::<bool>(&bytes).ok())
        == Some(true)
}

#[cfg(unix)]
fn signature(info: &std::fs::Metadata) -> Vec<String> {
    use std::os::unix::fs::MetadataExt;
    vec![
        info.dev().to_string(),
        info.ino().to_string(),
        info.size().to_string(),
        (i128::from(info.mtime()) * 1_000_000_000 + i128::from(info.mtime_nsec())).to_string(),
        (i128::from(info.ctime()) * 1_000_000_000 + i128::from(info.ctime_nsec())).to_string(),
    ]
}

#[cfg(unix)]
fn matches(watch: &FileWatch) -> bool {
    !watch.is_empty()
        && watch
            .iter()
            .all(|(path, expected)| match std::fs::metadata(path) {
                Ok(info) => expected.as_ref() == Some(&signature(&info)),
                Err(error) => error.kind() == std::io::ErrorKind::NotFound && expected.is_none(),
            })
}

#[cfg(not(unix))]
fn matches(_: &FileWatch) -> bool {
    false
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn unchanged_rollout_reuses_evidence_and_wal_creation_invalidates_it() {
        let temp = velune_test_support::TempRoot::new("control-observation-watch");
        let rollout = temp.path().join("rollout.jsonl");
        let wal = temp.path().join("queue_1.sqlite-wal");
        std::fs::write(&rollout, "running").unwrap();
        let target = Target {
            execution: crate::execution::ExecutionTarget::Local,
            os_home: None,
            agent_dir: temp.path().into(),
            native_id: "a".into(),
            probe: super::super::Probe::CodexQueue,
        };
        let watch = FileWatch::from([
            (
                rollout.clone(),
                Some(signature(&rollout.metadata().unwrap())),
            ),
            (wal.clone(), None),
        ]);
        remember(&target, watch.clone(), &Observation::HeldElsewhere);
        let budget = ProbeBudget::new(Duration::from_secs(5));
        assert_eq!(
            unchanged(&target, &budget),
            Some(Observation::HeldElsewhere)
        );
        std::fs::write(&wal, "new queue entry").unwrap();
        assert_eq!(unchanged(&target, &budget), None);
        std::fs::remove_file(wal).unwrap();
        remember(&target, watch, &Observation::HeldElsewhere);
        std::fs::write(&rollout, "completed turn").unwrap();
        assert_eq!(unchanged(&target, &budget), None);
    }
}
