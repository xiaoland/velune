use super::*;
use velune_agent_runtime::{control::Probe, execution::ExecutionTarget};

fn target() -> Target {
    Target {
        execution: ExecutionTarget::Local,
        os_home: None,
        agent_dir: "/synthetic/codex".into(),
        native_id: "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa".into(),
        probe: Probe::Codex,
    }
}

#[test]
fn changed_control_observation_wakes_transcript_delivery() {
    struct WakeOwner(mpsc::Sender<()>);
    impl std::task::Wake for WakeOwner {
        fn wake(self: Arc<Self>) {
            let _ = self.0.send(());
        }
    }
    let (wake, wakes) = mpsc::channel();
    let mut state = State {
        owner_waker: Some(Waker::from(Arc::new(WakeOwner(wake)))),
        ..State::default()
    };
    let now = Instant::now();
    let target = target();
    assert!(state.admit(&target, now));
    let (sender, receiver) = mpsc::sync_channel(QUEUE);
    state.schedule(&sender, now);
    let request = receiver.try_recv().unwrap();
    state.complete(&request, Observation::HeldElsewhere, now);
    assert_eq!(
        state.entries[&target].access(now),
        InputAccess::ExternalController
    );
    assert!(
        wakes.try_recv().is_ok(),
        "publish newly discovered control restriction"
    );

    let now = now + REFRESH;
    state.schedule(&sender, now);
    let request = receiver.try_recv().unwrap();
    state.complete(&request, Observation::HeldElsewhere, now);
    assert!(
        wakes.try_recv().is_err(),
        "identical evidence needs no new publication"
    );

    let now = now + REFRESH;
    state.schedule(&sender, now);
    let request = receiver.try_recv().unwrap();
    state.complete(&request, Observation::Available, now);
    assert_eq!(state.entries[&target].access(now), InputAccess::Editable);
    assert!(
        wakes.try_recv().is_ok(),
        "publish released control without another client read"
    );
}

#[test]
fn aliases_share_single_flight_but_physical_sources_do_not() {
    let now = Instant::now();
    let mut state = State::default();
    let first = target();
    let mut other = first.clone();
    other.agent_dir = "/synthetic/other-codex".into();
    assert!(state.admit(&first, now));
    assert!(state.admit(&first.clone(), now));
    assert!(state.admit(&other, now));
    assert_eq!(state.entries.len(), 2);
    let (sender, receiver) = mpsc::sync_channel(QUEUE);
    state.schedule(&sender, now);
    state.schedule(&sender, now);
    assert_eq!(receiver.try_iter().count(), 2);
    assert!(state.entries.values().all(|entry| entry.flight.is_some()));
}

#[test]
fn invalidation_keeps_slot_and_rejects_late_results_even_after_native_rejection() {
    let now = Instant::now();
    let target = target();
    let mut state = State::default();
    state.admit(&target, now);
    let (sender, receiver) = mpsc::sync_channel(QUEUE);
    state.schedule(&sender, now);
    let old = receiver.try_recv().unwrap();
    state.invalidate(&target, now);
    state
        .entries
        .get_mut(&target)
        .unwrap()
        .install(Observation::HeldElsewhere, now);
    state.schedule(&sender, now + REFRESH);
    assert!(
        receiver.try_recv().is_err(),
        "cancelled work still owns its slot"
    );
    state.complete(&old, Observation::Available, now);
    assert_eq!(
        state.entries[&target].access(now),
        InputAccess::ExternalController
    );
    assert!(state.entries[&target].flight.is_none());

    state.invalidate(&target, now);
    state.schedule(&sender, now);
    let new = receiver.try_recv().unwrap();
    state.complete(&old, Observation::Available, now);
    assert_eq!(state.entries[&target].flight.as_ref().unwrap().id, new.id);
    assert_eq!(
        state.entries[&target].access(now),
        InputAccess::CheckingControl
    );
    state.complete(&new, Observation::Available, now);
    assert_eq!(state.entries[&target].access(now), InputAccess::Editable);

    state.suspend(&target, now);
    let suspended_generation = state.entries[&target].generation;
    state.suspend(&target, now + Duration::from_millis(1));
    assert_eq!(state.entries[&target].generation, suspended_generation);
    state.schedule(&sender, now + RETRY);
    assert!(receiver.try_recv().is_err(), "local ownership stops demand");
    assert!(state.entries[&target].cached.is_none());
    let service = ControlObservations {
        shared: Arc::new(Shared {
            state: Mutex::new(state),
            wake: Condvar::new(),
        }),
        scheduler: None,
    };
    assert_eq!(service.access(target.clone()), InputAccess::CheckingControl);
    assert!(!service.shared.state.lock().unwrap().entries[&target].suspended);
}

#[test]
fn stalled_work_never_requeues_and_saturation_cannot_keep_checking_forever() {
    let now = Instant::now();
    let target = target();
    let mut state = State::default();
    state.admit(&target, now);
    let (sender, receiver) = mpsc::sync_channel(QUEUE);
    state.schedule(&sender, now);
    let request = receiver.try_recv().unwrap();
    request.budget.cancel();
    for _ in 0..10 {
        state.schedule(&sender, now + RETRY + PROBE_TIMEOUT);
    }
    assert!(receiver.try_recv().is_err());
    assert!(state.entries[&target].flight.is_some());
    assert_eq!(
        state.entries[&target].access(now + PROBE_TIMEOUT),
        InputAccess::ControlUnavailable
    );

    let (full_sender, _full_receiver) = mpsc::sync_channel(0);
    let mut saturated = State::default();
    saturated.admit(&target, now);
    saturated.schedule(&full_sender, now);
    assert_eq!(
        saturated.entries[&target].access(now),
        InputAccess::CheckingControl
    );
    assert_eq!(
        saturated.entries[&target].access(now + PROBE_TIMEOUT),
        InputAccess::ControlUnavailable
    );
    saturated
        .entries
        .get_mut(&target)
        .unwrap()
        .install(Observation::Available, now);
    assert_eq!(
        saturated.entries[&target].access(now + REFRESH + PROBE_TIMEOUT),
        InputAccess::ControlUnavailable
    );
}

#[test]
fn cache_and_worker_admission_are_bounded_without_evicting_in_flight_work() {
    let now = Instant::now();
    let mut state = State::default();
    for index in 0..CACHE {
        let mut target = target();
        target.native_id = format!("{index:x}");
        assert!(state.admit(&target, now));
    }
    let (sender, _receiver) = mpsc::sync_channel(QUEUE);
    state.schedule(&sender, now);
    assert_eq!(
        state
            .entries
            .values()
            .filter(|entry| entry.flight.is_some())
            .count(),
        QUEUE
    );
    let pinned: Vec<_> = state
        .entries
        .iter()
        .filter(|(_, entry)| entry.flight.is_some())
        .map(|(target, _)| target.clone())
        .collect();
    assert!(state.admit(&target(), now + Duration::from_millis(1)));
    assert_eq!(state.entries.len(), CACHE);
    assert!(
        pinned
            .iter()
            .all(|target| state.entries.contains_key(target))
    );
}

#[test]
fn service_uses_all_fixed_workers_and_shuts_down_without_waiting_for_blocked_probe() {
    let (started_tx, started_rx) = mpsc::channel();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let worker_gate = gate.clone();
    let service = ControlObservations::start(Arc::new(move |_, budget| {
        started_tx.send(()).unwrap();
        let (lock, wake) = &*worker_gate;
        let mut released = lock.lock().unwrap();
        while !*released && !budget.finished() {
            released = wake
                .wait_timeout(released, Duration::from_millis(10))
                .unwrap()
                .0;
        }
        Observation::Available
    }))
    .unwrap();
    for index in 0..WORKERS {
        let mut target = target();
        target.native_id = format!("{index:x}");
        assert_eq!(service.access(target), InputAccess::CheckingControl);
    }
    let mut all_started = true;
    for _ in 0..WORKERS {
        all_started &= started_rx.recv_timeout(Duration::from_secs(2)).is_ok();
    }
    let started = Instant::now();
    drop(service);
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    assert!(
        all_started,
        "receiver lock must be released before probe IO"
    );
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn detailed_holder_refresh_is_slow_and_stops_after_view_closes() {
    let now = Instant::now();
    let mut target = target();
    target.probe = Probe::CodexQueue;
    let mut state = State::default();
    state.admit(&target, now);
    let (sender, receiver) = mpsc::sync_channel(QUEUE);
    state.schedule(&sender, now);
    let request = receiver.try_recv().unwrap();
    state.complete(&request, Observation::HeldElsewhere, now);
    state.schedule(&sender, now + REFRESH);
    assert!(receiver.try_recv().is_err());
    state.schedule(&sender, now + DETAIL_REFRESH);
    let request = receiver.try_recv().unwrap();
    state.complete(&request, Observation::HeldElsewhere, now + DETAIL_REFRESH);
    let service = ControlObservations {
        shared: Arc::new(Shared {
            state: Mutex::new(state),
            wake: Condvar::new(),
        }),
        scheduler: None,
    };
    service.retain_detail_targets(&Default::default());
    let mut state = service.shared.state.lock().unwrap();
    state.schedule(&sender, now + DETAIL_REFRESH * 2);
    assert!(receiver.try_recv().is_err());
}

#[test]
fn timed_out_takeover_probe_preserves_confirmed_holder_and_queue() {
    use crate::conversation::TakeoverAvailability;
    use velune_agent_runtime::control::Owner;
    let now = Instant::now();
    let mut target = target();
    target.probe = Probe::CodexQueue;
    let mut state = State::default();
    state.admit(&target, now);
    let (sender, receiver) = mpsc::sync_channel(QUEUE);
    state.schedule(&sender, now);
    let mut request = receiver.try_recv().unwrap();
    request.budget = ProbeBudget::new(Duration::ZERO);
    state
        .entries
        .get_mut(&target)
        .unwrap()
        .flight
        .as_mut()
        .unwrap()
        .budget = request.budget.clone();
    state.schedule(&sender, now);
    let result = Observation::ExternalControl {
        owner: Box::new(Owner {
            pid: 42,
            uid: 501,
            start: "1".into(),
            start_unix_ms: None,
            binary: "/synthetic/codex".into(),
            name: "Codex".into(),
            sockets: vec![],
            locks: vec![],
            state_db: None,
            queue_db: None,
        }),
        queue: Some(vec![crate::conversation::QueuedMessage {
            id: "native-q".into(),
            submission_id: Some("submission".into()),
            text: "queued input".into(),
            attachments: vec![],
            edit_context: None,
            operation_id: None,
            steer_availability: None,
            pending_steer: false,
            delivery_locked: false,
            actions: Default::default(),
        }]),
        takeover: Box::new(TakeoverAvailability {
            owner_token: "owner".into(),
            method: None,
            unavailable_reason: Some("核对持有方状态超时，请稍后重试。".into()),
            confirmation: None,
        }),
        history_stamp: None,
    };
    state.complete(&request, result.clone(), Instant::now());
    assert_eq!(
        state.entries[&target].cached.as_ref().unwrap().observation,
        result,
        "a failed takeover substep must not discard the known controller or queue"
    );
    assert_eq!(
        state.entries[&target].access(Instant::now()),
        InputAccess::ExternalQueue
    );
}

#[test]
fn external_queue_completion_refreshes_history_even_after_queue_is_already_empty() {
    use crate::conversation::{TakeoverAvailability, TakeoverMethod};
    use velune_agent_runtime::control::Owner;

    struct WakeOwner(mpsc::Sender<()>);
    impl std::task::Wake for WakeOwner {
        fn wake(self: Arc<Self>) {
            let _ = self.0.send(());
        }
    }
    let (wake, wakes) = mpsc::channel();
    let mut state = State {
        owner_waker: Some(Waker::from(Arc::new(WakeOwner(wake)))),
        ..Default::default()
    };
    let mut target = target();
    target.probe = Probe::CodexQueue;
    let now = Instant::now();
    state.admit(&target, now);
    let (sender, receiver) = mpsc::sync_channel(QUEUE);
    let observe = |stamp: &str, running: bool| Observation::ExternalControl {
        owner: Box::new(Owner {
            pid: 42,
            uid: 501,
            start: "1".into(),
            start_unix_ms: None,
            binary: "/synthetic/codex".into(),
            name: "Codex".into(),
            sockets: vec![],
            locks: vec![],
            state_db: None,
            queue_db: None,
        }),
        queue: Some(vec![]),
        takeover: Box::new(TakeoverAvailability {
            owner_token: "owner".into(),
            method: (!running).then_some(TakeoverMethod::Session),
            unavailable_reason: running.then(|| "running".into()),
            confirmation: None,
        }),
        history_stamp: Some(stamp.into()),
    };
    state.schedule(&sender, now);
    state.complete(&receiver.try_recv().unwrap(), observe("first", true), now);
    assert!(wakes.try_recv().is_ok());
    assert!(state.history_changes.remove(&target));

    // The native queue was already dequeued when the turn started. A missing
    // file notification must not leave the retained transcript at that turn.
    let later = now + REFRESH;
    state.schedule(&sender, later);
    state.complete(
        &receiver.try_recv().unwrap(),
        observe("reply-written", true),
        later,
    );
    assert!(
        wakes.try_recv().is_ok(),
        "wake the watched transcript when rollout changes"
    );
    assert!(
        state.history_changes.remove(&target),
        "schedule the shared history refresh"
    );

    let later = later + REFRESH;
    state.schedule(&sender, later);
    state.complete(
        &receiver.try_recv().unwrap(),
        observe("reply-written", false),
        later,
    );
    assert!(wakes.try_recv().is_ok(), "publish newly available takeover");
    assert!(
        state.history_changes.is_empty(),
        "unchanged rollout does not need another read"
    );
}
