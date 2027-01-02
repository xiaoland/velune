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

fn wait_for_close_ready(peer: &Peer) {
    // ShutdownImpact excludes metadata settling. With this Pi fixture, initial
    // discovery reports no background bridge; its receipt makes the list live.
    // After a turn, complete_pi_background_refresh fences the snapshot receipt.
    assert!(
        velune_test_support::wait_until(LIMIT, || {
            (peer.runtime.kind != velune_application::conversation::RuntimeKind::Pi
                || peer.tasks(false).live)
                && peer.app.shutdown_impact().unwrap().stopping_work_count == 0
        }),
        "the fixture did not settle its execution work"
    );
}

fn complete_pi_background_refresh(peer: &mut Peer) {
    let request = peer.read("background-work");
    assert_eq!(request["method"], "background-work");
    peer.native(json!({"type":"extension_ui_request","method":"setStatus",
        "statusKey":"velune.background-work-v1",
        "statusText":json!({"version":1,"kind":"unsupported","tasks":[]}).to_string()}));
    peer.native(
        json!({"type":"response","command":"prompt","id":request["id"],
        "success":true,"data":{"disposition":"handled"}}),
    );
    // The list can become live on the status frame before the request receipt.
    // The dialog fence follows both frames on this same native control stream.
    peer.fence();
    wait_for_close_ready(peer);
}

struct Closing<T> {
    reply: Receiver<Result<T, Failure>>,
    completed: Option<T>,
}

impl<T> Closing<T> {
    fn enter(reply: Receiver<Result<T, Failure>>, mut entered: impl FnMut() -> bool) -> Self {
        let mut completed = None;
        assert!(
            velune_test_support::wait_until(LIMIT, || {
                match reply.try_recv() {
                    Ok(Ok(result)) => completed = Some(result),
                    Ok(Err(error)) => {
                        panic!("close failed while awaiting process entry: {error:?}")
                    }
                    Err(TryRecvError::Disconnected) => panic!("close reply disconnected"),
                    Err(TryRecvError::Empty) => {}
                }
                let observed = entered();
                assert!(
                    observed || completed.is_none(),
                    "close completed without entering the process"
                );
                observed
            }),
            "process did not enter close"
        );
        Self { reply, completed }
    }

    fn finish(self) -> T {
        self.completed.unwrap_or_else(|| {
            self.reply
                .recv_timeout(LIMIT)
                .expect("close reply timed out")
                .unwrap()
        })
    }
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
                wait_for_close_ready(&peer);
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
            let observed = || match &entered {
                Some(entered) => match entered.try_recv() {
                    Ok(()) => true,
                    Err(TryRecvError::Empty) => false,
                    Err(TryRecvError::Disconnected) => panic!("process reap marker disconnected"),
                },
                None => peer.root.exists("close-entered"),
            };
            let close = if let Some(close) = close {
                Some(Closing::enter(close, observed))
            } else {
                assert!(
                    velune_test_support::wait_until(LIMIT, observed),
                    "process did not enter close"
                );
                None
            };
            let started = Instant::now();
            holds.push((started, minimum_hold));
            assert!(matches!(
                response(peer.begin_as("reader", Command::ReadComposerOwner)).unwrap(),
                Response::ReadComposerOwner(_)
            ));
            samples.push(started.elapsed());
            if let Some(close) = close {
                close.finish();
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
    wait_for_close_ready(&peer);
    let app = peer.app.clone();
    let (send, reply) = mpsc::channel();
    thread::spawn(move || send.send(app.close(false)).unwrap());
    let close = Closing::enter(reply, || peer.root.exists("close-entered"));
    assert!(!peer.root.exists("close-flushed"));
    close.finish();
    assert_eq!(peer.root.read("close-flushed"), "confirmed history\n");
}

#[test]
fn quitting_waits_for_an_already_accepted_close() {
    let mut peer = Peer::registered_with(&PI, |config| {
        config["closeDelayMs"] = json!(600);
    });
    peer.create();
    wait_for_close_ready(&peer);
    let close = peer.begin(Command::DeleteRuntime {
        id: RUNTIME_ID.into(),
    });
    let close = Closing::enter(close, || peer.root.exists("close-entered"));
    peer.app.close(false).unwrap();
    close.finish();
    assert_eq!(peer.root.read("close-flushed"), "confirmed history\n");
}

#[test]
fn deleting_pi_requires_background_discovery_to_settle() {
    let mut peer = Peer::registered_with(&PI, |config| {
        config["gate"]
            .as_array_mut()
            .unwrap()
            .push(json!("get_commands"));
        config["closeDelayMs"] = json!(600);
    });
    peer.create();
    let discovery = peer.read("get_commands");
    assert_eq!(discovery["method"], "get_commands");
    assert_eq!(peer.app.shutdown_impact().unwrap().stopping_work_count, 0);
    assert!(!peer.tasks(false).live);
    let failure = peer
        .execute(Command::DeleteRuntime {
            id: RUNTIME_ID.into(),
        })
        .err()
        .expect("DeleteRuntime accepted while Pi background discovery was pending");
    assert!(
        failure
            .message
            .contains("此运行时仍有会话或后台任务正在运行"),
        "{failure:?}"
    );
    assert!(!peer.root.exists("close-entered"));
    peer.native(
        json!({"type":"response","command":"get_commands","id":discovery["id"],
        "success":true,"data":{"commands":[]}}),
    );
    wait_for_close_ready(&peer);
    let close = peer.begin(Command::DeleteRuntime {
        id: RUNTIME_ID.into(),
    });
    Closing::enter(close, || peer.root.exists("close-entered")).finish();
    assert_eq!(peer.root.read("close-flushed"), "confirmed history\n");
    peer.app.close(false).unwrap();
}

#[test]
fn reopening_pi_reads_the_history_flushed_during_close() {
    let mut peer = Peer::registered_with(&PI, |config| {
        config["closeDelayMs"] = json!(600);
        config["flushPiHistory"] = json!(true);
        config["gateBackgroundSnapshot"] = json!(true);
    });
    peer.create();
    wait_for_close_ready(&peer);
    let turn = peer.start_turn("before close");
    peer.signal(Signal::Completed, &turn);
    peer.snapshot_when("original turn finished", first_turn_ended);
    complete_pi_background_refresh(&mut peer);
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
    let close = Closing::enter(close, || peer.root.exists("close-entered"));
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
    close.finish();
    let next = peer.start_turn("after close");
    assert_ne!(next["pid"], turn["pid"]);
    peer.signal(Signal::Completed, &next);
    peer.snapshot_when("second writer settled", |snapshot| {
        snapshot.transcript_turns.len() >= 2 && snapshot.run_state == RunState::Idle
    });
    complete_pi_background_refresh(&mut peer);
    peer.app.close(false).unwrap();
}
