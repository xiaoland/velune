use super::*;
use std::sync::{Arc, Mutex, OnceLock};
use tracing::{Event, Metadata, Subscriber, field, span};
use velune_application::DeliveredBlock;

#[derive(Clone, Default)]
struct CloseWarnings {
    events: Arc<Mutex<Vec<CloseWarning>>>,
    include_sessions: bool,
}

struct CloseWarning {
    phase: &'static str,
    elapsed_ms: u64,
    ended: Instant,
}

impl CloseWarning {
    fn covers_hold(&self, (entered, minimum_hold): (Instant, Duration)) -> bool {
        let warned_since = self.ended - Duration::from_millis(self.elapsed_ms);
        !minimum_hold.is_zero()
            && warned_since <= entered
            && self.ended.saturating_duration_since(entered) >= minimum_hold
    }
}

impl Subscriber for CloseWarnings {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_event() && metadata.level() == &tracing::Level::WARN
    }

    fn event(&self, event: &Event<'_>) {
        #[derive(Default)]
        struct Step {
            slow: bool,
            closes_runtime: bool,
            sessions: bool,
            phase: Option<&'static str>,
            ms: u64,
        }
        impl field::Visit for Step {
            fn record_debug(&mut self, field: &field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "command" && format!("{value:?}") == "Some(DeleteRuntime)" {
                    self.closes_runtime = true;
                }
                if field.name() == "owner_event" && format!("{value:?}") == "Some(Sessions)" {
                    self.sessions = true;
                }
            }
            fn record_str(&mut self, field: &field::Field, value: &str) {
                match (field.name(), value) {
                    ("event", "slow_owner_step") => self.slow = true,
                    ("phase", "owner_execute") => self.phase = Some("owner_execute"),
                    ("phase", "owner_event") => self.phase = Some("owner_event"),
                    _ => {}
                }
            }
            fn record_u64(&mut self, field: &field::Field, value: u64) {
                if field.name() == "elapsed_ms" {
                    self.ms = value;
                }
            }
        }
        let mut step = Step::default();
        event.record(&mut step);
        if step.slow
            && (step.closes_runtime || (step.sessions && self.include_sessions))
            && let Some(phase) = step.phase
        {
            self.events.lock().unwrap().push(CloseWarning {
                phase,
                elapsed_ms: step.ms,
                ended: Instant::now(),
            });
        }
    }

    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }
    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn enter(&self, _: &span::Id) {}
    fn exit(&self, _: &span::Id) {}
}

#[derive(Clone, Copy)]
enum CloseCase {
    Delete,
    FinishTurn,
}

fn evaluate(runtime: &Runtime, injected: bool, case: CloseCase, delays: &[u64]) {
    static SILENT: OnceLock<tracing::Dispatch> = OnceLock::new();
    SILENT.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default()));
    let warnings = CloseWarnings {
        include_sessions: matches!(case, CloseCase::FinishTurn),
        ..Default::default()
    };
    let _tracing = tracing::subscriber::set_default(warnings.clone());
    let mode = if injected { "injected" } else { "natural" };
    let mut latencies = Vec::new();
    let mut holds = Vec::new();
    for &delay_ms in delays {
        // Natural EOF can be cut short by an adapter's one-second grace.
        let expected_hold = if injected {
            delay_ms
        } else {
            delay_ms.min(1000)
        };
        let minimum_hold = Duration::from_millis(expected_hold * 4 / 5);
        let mut samples = Vec::new();
        for _ in 0..10 {
            let mut peer = Peer::registered_with(runtime, |config| {
                config["trackCloseChild"] = json!(true);
                if !injected {
                    config["closeDelayMs"] = json!(delay_ms);
                }
            });
            peer.create();
            let turn = if matches!(case, CloseCase::FinishTurn)
                || runtime.kind == velune_application::conversation::RuntimeKind::Cohub
            {
                let send = peer.send("synthetic close evaluation");
                let turn = peer.prompt("synthetic close evaluation");
                peer.signal(Signal::Accepted, &turn);
                response(send).unwrap();
                peer.signal(Signal::Echo, &turn);
                Some(turn)
            } else {
                None
            };
            if matches!(case, CloseCase::Delete)
                && let Some(turn) = &turn
            {
                peer.signal(Signal::Completed, turn);
                peer.snapshot_when("eval turn finished", first_turn_ended);
            }
            if matches!(case, CloseCase::Delete) {
                assert!(
                    velune_test_support::wait_until(LIMIT, || {
                        peer.app.shutdown_impact().unwrap().stopping_work_count == 0
                    }),
                    "the fixture still owns active work"
                );
            }
            let pid = turn
                .as_ref()
                .and_then(|turn| turn["pid"].as_u64())
                .unwrap_or_else(|| peer.requests(runtime.creation)[0]["pid"].as_u64().unwrap())
                as u32;
            let entered = (injected || delay_ms == 0).then(|| {
                velune_agent_runtime::hold_process_reap_for_test(
                    pid,
                    Duration::from_millis(delay_ms),
                )
            });
            let close = match case {
                CloseCase::Delete => Some(peer.begin(Command::DeleteRuntime {
                    id: RUNTIME_ID.into(),
                })),
                CloseCase::FinishTurn => {
                    peer.signal(Signal::Completed, &turn.unwrap());
                    peer.native(
                        json!({"type":"system","subtype":"session_state_changed","state":"idle"}),
                    );
                    None
                }
            };
            if let Some(entered) = entered {
                entered
                    .recv_timeout(LIMIT)
                    .expect("process did not enter reap");
            } else {
                assert!(peer.root.wait_for("close-entered", LIMIT));
            }
            let started = Instant::now();
            holds.push((started, minimum_hold));
            assert!(matches!(
                response(peer.begin_as("reader", Command::ReadComposerOwner)).unwrap(),
                Response::ReadComposerOwner(_)
            ));
            samples.push(started.elapsed());
            if let Some(close) = close {
                response(close).unwrap();
            }
            peer.app.close(false).unwrap();
            let child = peer.root.read(format!("close-child-{pid}"));
            assert!(
                velune_test_support::wait_until(Duration::from_secs(3), || {
                    [pid.to_string().as_str(), child.trim()]
                        .into_iter()
                        .all(|pid| {
                            !velune_process::command("/bin/kill")
                                .args(["-0", pid])
                                .output()
                                .unwrap()
                                .status
                                .success()
                        })
                }),
                "test runtime left its process group running"
            );
        }
        samples.sort_unstable();
        eprintln!(
            "owner_close_eval runtime={} mode={mode} delay_ms={delay_ms} samples={} p50_ms={:.3} p95_ms={:.3}",
            runtime.name,
            samples.len(),
            samples[4].as_secs_f64() * 1000.,
            samples[9].as_secs_f64() * 1000.,
        );
        latencies.push(samples[9]);
    }
    let warnings = warnings.events.lock().unwrap();
    let matched: Vec<_> = warnings
        .iter()
        .filter(|warning| holds.iter().any(|hold| warning.covers_hold(*hold)))
        .collect();
    for warning in &matched {
        eprintln!(
            "owner_close_eval runtime={} mode={mode} warn_phase={} elapsed_ms={}",
            runtime.name, warning.phase, warning.elapsed_ms
        );
    }
    assert!(latencies.iter().all(|p95| *p95 < Duration::from_millis(50)));
    assert!(
        matched.is_empty(),
        "a close-related owner warning covered the fixture's shutdown hold"
    );
}

#[test]
#[ignore = "Eval 对比 50 ms 的独立读取预算"]
fn pi_close_does_not_delay_another_view() {
    evaluate(&PI, false, CloseCase::Delete, &[1000, 3000]);
}

#[test]
#[ignore = "Eval 对比 50 ms 的独立读取预算"]
fn pi_close_injected() {
    evaluate(&PI, true, CloseCase::Delete, &[1000, 3000]);
}

#[test]
#[ignore = "Eval 对比 50 ms 的独立读取预算"]
fn cohub_close_natural() {
    evaluate(&cohub::COHUB, false, CloseCase::Delete, &[1000, 3000]);
}

#[test]
#[ignore = "Eval 对比 50 ms 的独立读取预算"]
fn cohub_close_injected() {
    evaluate(&cohub::COHUB, true, CloseCase::Delete, &[1000, 3000]);
}

#[test]
#[ignore = "Eval 对比 50 ms 的独立读取预算"]
fn acp_close_injected() {
    evaluate(&ACP, true, CloseCase::Delete, &[1000, 3000]);
}

#[test]
#[ignore = "Eval 对比 50 ms 的独立读取预算"]
fn codex_close_natural() {
    evaluate(&CODEX, false, CloseCase::Delete, &[0]);
}

#[test]
#[ignore = "Eval 对比 50 ms 的独立读取预算"]
fn codex_close_injected() {
    evaluate(&CODEX, true, CloseCase::Delete, &[1000, 3000]);
}

#[test]
#[ignore = "Eval 对比 50 ms 的独立读取预算"]
fn claude_close_natural() {
    evaluate(&CLAUDE, false, CloseCase::FinishTurn, &[1000, 3000]);
}

#[test]
#[ignore = "Eval 对比 50 ms 的独立读取预算"]
fn claude_close_injected() {
    evaluate(&CLAUDE, true, CloseCase::FinishTurn, &[1000, 3000]);
}

#[test]
fn quitting_waits_for_pi_to_flush_its_history() {
    let mut peer = Peer::registered_with(&PI, |config| {
        config["closeDelayMs"] = json!(600);
    });
    peer.create();
    assert!(velune_test_support::wait_until(LIMIT, || {
        peer.app.shutdown_impact().unwrap().stopping_work_count == 0
    }));
    let app = peer.app.clone();
    let (send, reply) = mpsc::channel();
    thread::spawn(move || send.send(app.close(false)).unwrap());
    assert!(peer.root.wait_for("close-entered", LIMIT));
    assert!(!peer.root.exists("close-flushed"));
    reply.recv_timeout(LIMIT).unwrap().unwrap();
    assert_eq!(peer.root.read("close-flushed"), "confirmed history\n");
}

#[test]
fn quitting_waits_for_an_already_accepted_close() {
    let mut peer = Peer::registered_with(&PI, |config| {
        config["closeDelayMs"] = json!(600);
    });
    peer.create();
    assert!(velune_test_support::wait_until(LIMIT, || {
        peer.app.shutdown_impact().unwrap().stopping_work_count == 0
    }));
    let close = peer.begin(Command::DeleteRuntime {
        id: RUNTIME_ID.into(),
    });
    assert!(peer.root.wait_for("close-entered", LIMIT));
    peer.app.close(false).unwrap();
    response(close).unwrap();
    assert_eq!(peer.root.read("close-flushed"), "confirmed history\n");
}

#[test]
fn reopening_pi_reads_the_history_flushed_during_close() {
    let mut peer = Peer::registered_with(&PI, |config| {
        config["closeDelayMs"] = json!(600);
        config["flushPiHistory"] = json!(true);
    });
    peer.create();
    let turn = peer.start_turn("before close");
    peer.signal(Signal::Completed, &turn);
    peer.snapshot_when("original turn finished", first_turn_ended);
    let _old_wire = peer.wire.take();
    let Response::ReadConfiguration(configuration) =
        peer.execute(Command::ReadConfiguration).unwrap()
    else {
        panic!("expected configuration");
    };
    let runtime = configuration
        .runtime_instances
        .into_iter()
        .find(|runtime| runtime.id == RUNTIME_ID)
        .unwrap();
    let Response::ReadRuntimeExecution(execution) = peer
        .execute(Command::ReadRuntimeExecution {
            runtime_id: RUNTIME_ID.into(),
        })
        .unwrap()
    else {
        panic!("expected execution target");
    };
    let close = peer.begin(Command::DeleteRuntime {
        id: RUNTIME_ID.into(),
    });
    assert!(peer.root.wait_for("close-entered", LIMIT));
    peer.execute(Command::UpsertRuntimeWithExecution { runtime, execution })
        .unwrap();
    let reopened = peer.begin_as(
        "reopen",
        Command::OpenConversation {
            runtime_id: RUNTIME_ID.into(),
            conversation_id: peer.id.clone(),
        },
    );
    let Response::OpenConversation(reopened) = response(reopened).unwrap() else {
        panic!("expected reopened conversation");
    };
    assert_eq!(
        reopened
            .snapshot
            .unwrap()
            .messages
            .iter()
            .flat_map(|message| &message.blocks)
            .filter(
                |block| matches!(block, DeliveredBlock::Text { text } if text == "flushed at close")
            )
            .count(),
        1
    );
    response(close).unwrap();
    let next = peer.start_turn("after close");
    assert_ne!(next["pid"], turn["pid"]);
    peer.signal(Signal::Completed, &next);
    peer.snapshot_when("second writer settled", |snapshot| {
        snapshot.transcript_turns.len() >= 2 && snapshot.run_state == RunState::Idle
    });
    assert!(velune_test_support::wait_until(LIMIT, || {
        peer.app.shutdown_impact().unwrap().stopping_work_count == 0
    }));
    peer.app.close(false).unwrap();
}
