use super::*;
use crate::activity::{CodexTurnBoundary, codex_turn_boundary};
use std::{collections::VecDeque, sync::Mutex};

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(super) struct Sample {
    tail: String,
    truncated: bool,
    pending: u32,
    fingerprint: String,
    stamp: String,
}

type Samples = BTreeMap<String, Sample>;

// Reuse compact evidence only while the helper confirms the exact same file
// metadata. Bound the cache across holders and never retain rollout content.
struct CachedSamples {
    target: Target,
    owner: Owner,
    samples: Samples,
}

static SAMPLE_CACHE: Mutex<VecDeque<CachedSamples>> = Mutex::new(VecDeque::new());

fn cached_samples(target: &Target, owner: &Owner) -> Samples {
    let cache = SAMPLE_CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cache
        .iter()
        .find(|entry| &entry.target == target && &entry.owner == owner)
        .map(|entry| entry.samples.clone())
        .unwrap_or_default()
}

fn remember_samples(target: &Target, owner: &Owner, samples: &Samples) {
    let mut cache = SAMPLE_CACHE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    cache.retain(|entry| &entry.target != target);
    cache.push_front(CachedSamples {
        target: target.clone(),
        owner: owner.clone(),
        samples: samples.clone(),
    });
    cache.truncate(16);
}

#[derive(Default)]
pub(super) struct DiskReport {
    pub running: usize,
    pub pending: usize,
    pub unknown: usize,
    pub boundaries: BTreeMap<String, CodexTurnBoundary>,
    pub fingerprints: BTreeMap<String, String>,
    pub samples: Samples,
}

impl DiskReport {
    pub fn history_stamp(&self, native_id: &str) -> Option<String> {
        self.samples
            .get(native_id)
            .map(|sample| sample.stamp.clone())
    }

    pub fn reason(&self) -> Option<String> {
        (self.running + self.pending + self.unknown > 0).then(|| {
            format!(
                "持有进程有 {} 个会话正在运行、{} 个有待执行消息、{} 个无法确认空闲",
                self.running, self.pending, self.unknown
            )
        })
    }

    pub fn require_idle(&self) -> Result<()> {
        match self.reason() {
            Some(reason) => Err(Error::new(reason)),
            None => Ok(()),
        }
    }

    pub fn recheck(&self, latest: &Self) -> Result<()> {
        latest.require_idle()?;
        if latest.fingerprints != self.fingerprints {
            return Err(Error::new("终止前会话轮次或队列已变化，请重新确认"));
        }
        Ok(())
    }

    pub fn after_release(&self, latest: &Self) -> Result<()> {
        if latest
            .boundaries
            .iter()
            .any(|(id, turn)| self.boundaries.get(id) != Some(turn))
        {
            return Err(Error::new(
                "终止持有进程期间检测到新轮次或轮次状态变化，可能已中断，请核对历史",
            ));
        }
        if latest.boundaries.len() != self.boundaries.len() || latest.unknown > 0 {
            return Err(Error::new(
                "持有进程已结束，但无法确认终止期间是否出现新轮次，请核对历史",
            ));
        }
        Ok(())
    }
}

pub(super) fn lock_ids(target: &Target, owner: &Owner) -> Option<BTreeSet<String>> {
    let root = target.lock_path()?.parent()?.to_owned();
    let mut ids = BTreeSet::new();
    for lock in &owner.locks {
        let id = lock.file_stem()?.to_str()?;
        if lock.parent()? != root
            || lock.extension()?.to_str()? != "lock"
            || id.is_empty()
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
            || !ids.insert(id.to_owned())
        {
            return None;
        }
    }
    ids.contains(&target.native_id).then_some(ids)
}

pub(super) fn report(target: &Target, owner: &Owner, budget: &ProbeBudget) -> DiskReport {
    let Some(ids) = lock_ids(target, owner) else {
        return DiskReport {
            unknown: owner.locks.len().max(1),
            ..Default::default()
        };
    };
    let command = target.execution.python_helper(
        "control_owner.py",
        include_str!("../../../../resources/control_owner.py"),
    );
    let cached = cached_samples(target, owner);
    let samples = target
        .execution
        .probe_output(
            command,
            serde_json::to_vec(&json!({"disk":owner,"cache":cached})).ok(),
            target.os_home.as_deref(),
            budget,
        )
        .ok()
        .and_then(|bytes| serde_json::from_slice::<BTreeMap<String, Sample>>(&bytes).ok())
        .unwrap_or_default();
    remember_samples(target, owner, &samples);
    classify(ids, owner.start_unix_ms, samples)
}

#[derive(Default, serde::Deserialize)]
struct Snapshot {
    samples: Samples,
    watch: Option<crate::control::FileWatch>,
    disk_ms: u64,
    timed_out: bool,
}

pub(super) struct ObservationEvidence {
    pub report: DiskReport,
    pub watch: Option<crate::control::FileWatch>,
    pub timed_out: bool,
}

pub(super) fn observe(
    target: &Target,
    owner: &Owner,
    budget: &ProbeBudget,
    before: Option<&crate::control::FileWatch>,
) -> ObservationEvidence {
    if owner.locks.is_empty() || budget.finished() {
        return ObservationEvidence {
            report: DiskReport {
                unknown: owner.locks.len().max(1),
                ..Default::default()
            },
            watch: None,
            timed_out: budget.finished(),
        };
    }
    let started = std::time::Instant::now();
    let command = target.execution.python_helper(
        "control_owner.py",
        include_str!("../../../../resources/control_owner.py"),
    );
    let result = target.execution.probe_output(
        command,
        serde_json::to_vec(&json!({"observe":owner,"before":before,
            "cache":cached_samples(target, owner),"budget_ms":budget.remaining().as_millis() as u64})).ok(),
        target.os_home.as_deref(), budget,
    );
    let snapshot = result
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Snapshot>(&bytes).ok());
    tracing::info!(target: "velune_agent_runtime", event = "external_control_probe", stage = "disk",
        elapsed_ms = started.elapsed().as_millis() as u64, success = snapshot.is_some(),
        disk_ms = snapshot.as_ref().map(|value| value.disk_ms),
        timed_out = budget.finished() || snapshot.as_ref().is_some_and(|value| value.timed_out));
    let snapshot = snapshot.unwrap_or_default();
    let report = if let Some(ids) = lock_ids(target, owner) {
        remember_samples(target, owner, &snapshot.samples);
        classify(ids, owner.start_unix_ms, snapshot.samples)
    } else {
        DiskReport {
            unknown: owner.locks.len().max(1),
            ..Default::default()
        }
    };
    ObservationEvidence {
        report,
        watch: snapshot.watch,
        timed_out: snapshot.timed_out || budget.finished(),
    }
}

fn classify(ids: BTreeSet<String>, start: Option<i64>, samples: Samples) -> DiskReport {
    let mut report = DiskReport::default();
    for id in ids {
        let Some(sample) = samples.get(&id) else {
            report.unknown += 1;
            continue;
        };
        let Some(boundary) = codex_turn_boundary(&sample.tail, sample.truncated) else {
            report.unknown += 1;
            continue;
        };
        let Some(start) = start else {
            report.unknown += 1;
            continue;
        };
        if boundary.running && boundary.unix_ms >= start {
            report.running += 1;
        } else if sample.pending > 0 {
            report.pending += 1;
        }
        report
            .fingerprints
            .insert(id.clone(), sample.fingerprint.clone());
        report.boundaries.insert(id, boundary);
    }
    report.samples = samples;
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(kind: &str, timestamp: i64, pending: u32, key: &str) -> Sample {
        Sample {
            tail: format!(
                "{}\n",
                json!({"type":"event_msg","timestampUnixMs":timestamp,"payload":{"type":kind,"turn_id":key}})
            ),
            truncated: false,
            pending,
            fingerprint: format!("{key}:{kind}:{timestamp}:{pending}"),
            stamp: String::new(),
        }
    }

    fn scan(a: Sample, b: Option<Sample>) -> DiskReport {
        let mut samples = BTreeMap::from([("a".into(), a)]);
        if let Some(b) = b {
            samples.insert("b".into(), b);
        }
        classify(
            BTreeSet::from(["a".into(), "b".into()]),
            Some(1000),
            samples,
        )
    }

    #[test]
    fn takeover_stdio_running_and_missing_are_reported() {
        let active = scan(sample("task_started", 1100, 0, "a"), None);
        assert_eq!((active.running, active.unknown), (1, 1));
        assert!(active.require_idle().is_err());
    }

    #[test]
    fn takeover_stdio_old_unfinished_uses_process_start() {
        let old = scan(
            sample("task_started", 999, 0, "a"),
            Some(sample("task_complete", 1100, 0, "b")),
        );
        assert!(old.require_idle().is_ok());
        let queued = scan(
            sample("task_started", 999, 1, "a"),
            Some(sample("task_complete", 1100, 0, "b")),
        );
        assert_eq!(queued.pending, 1);
        assert!(queued.require_idle().is_err());
    }

    #[test]
    fn takeover_stdio_final_recheck_detects_new_turn_even_if_finished() {
        let before = scan(
            sample("task_complete", 1100, 0, "a"),
            Some(sample("task_complete", 1100, 0, "b")),
        );
        let started = scan(
            sample("task_started", 1200, 0, "new"),
            Some(sample("task_complete", 1100, 0, "b")),
        );
        assert!(before.recheck(&started).is_err());
        assert!(before.after_release(&started).is_err());
        let finished = scan(
            sample("task_complete", 1300, 0, "new"),
            Some(sample("task_complete", 1100, 0, "b")),
        );
        assert!(before.recheck(&finished).is_err());
        assert!(before.after_release(&finished).is_err());
        assert!(before.recheck(&before).is_ok());
        assert!(before.after_release(&before).is_ok());
    }
}
