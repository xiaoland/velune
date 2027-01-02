use super::*;
use std::net::Shutdown;
use velune_application_api::{FirstTurn, FirstTurnOutcome};

#[track_caller]
pub(super) fn pending(result: &Reply) {
    match result.try_recv() {
        Err(TryRecvError::Empty) => {}
        Ok(Err(error)) => panic!("command failed before its receipt: {error:?}"),
        _ => panic!("command settled without its receipt"),
    }
}

fn first(peer: &Peer) -> Reply {
    let runtime = peer.runtime;
    peer.begin(Command::CreateConversationWithTurn {
        runtime_id: RUNTIME_ID.into(),
        cwd: Some(peer.root.path().display().to_string()),
        temporary: false,
        project: None,
        selection: (runtime.selection)(),
        first_turn: FirstTurn {
            submission_id: Some("first".into()),
            target_runtime_id: RUNTIME_ID.into(),
            turn: input("first"),
            composer: None,
        },
    })
}

pub(super) fn first_identity(runtime: &Runtime, lost: bool) {
    first_identity_with_close(runtime, lost, |peer| {
        if lost && runtime.kind != velune_application::conversation::RuntimeKind::Codex166 {
            // Peer EOF can precede the application settling the disconnected turn.
            assert!(
                velune_test_support::wait_until(LIMIT, || {
                    peer.app.shutdown_impact().unwrap().stopping_work_count == 0
                }),
                "lost first receipt left work blocking a normal close"
            );
        }
        peer.app.close(false).unwrap();
    });
}

fn first_identity_with_close(runtime: &Runtime, lost: bool, close: impl FnOnce(&Peer)) {
    let mut peer = Peer::registered(runtime);
    let result = first(&peer);
    let request = peer.prompt("first");
    let native = (runtime.identity)(&peer, &request);
    peer.id = format!("{RUNTIME_ID}:{native}");
    let created_id = format!("{RUNTIME_ID}:{}", runtime.draft.unwrap_or(&native));
    peer.foreign_receipt(&request);
    pending(&result);
    if lost {
        peer.wire
            .as_ref()
            .unwrap()
            .get_ref()
            .shutdown(Shutdown::Write)
            .unwrap();
    } else {
        peer.signal(Signal::Accepted, &request);
    }
    let Response::CreateConversationWithTurn(first) = response(result).unwrap() else {
        panic!("first response")
    };
    assert_eq!(first.created.snapshot.unwrap().conversation.id, created_id);
    if lost {
        assert!(
            matches!(first.turn, FirstTurnOutcome::Unknown { .. }),
            "C01 lost ACK: {:?}",
            first.turn
        );
        peer.expect_eof();
        (runtime.finish)(&mut peer);
    } else {
        let FirstTurnOutcome::Sent { result: sent } = first.turn else {
            panic!("unexpected {:?}", first.turn)
        };
        assert_eq!(sent.submission_receipt, Some(SubmissionReceipt::Sending));
        assert_eq!(sent.snapshot.unwrap().conversation.id, peer.id);
        peer.signal(Signal::Echo, &request);
        peer.signal(Signal::Completed, &request);
        let ended = peer.snapshot_when("first completed", first_turn_ended);
        peer.done_retained();
        peer.app = Peer::open(&peer.root);
        let Response::OpenConversation(opened) = peer
            .execute(Command::OpenConversation {
                runtime_id: RUNTIME_ID.into(),
                conversation_id: peer.id.clone(),
            })
            .unwrap()
        else {
            panic!("open response")
        };
        let reopened = opened.snapshot.unwrap();
        assert_eq!(history::texts(&reopened), ["first"]);
        assert_eq!(reopened.conversation.id, peer.id);
        assert_eq!(
            reopened.transcript_turns[0].user_message_id,
            ended.transcript_turns[0].user_message_id
        );
    }
    close(&peer);
    assert_eq!(
        peer.writes()
            .into_iter()
            .filter(|method| method == runtime.creation || method == runtime.prompt)
            .collect::<Vec<_>>(),
        [runtime.creation, runtime.prompt],
        "C01 must create before sending, once each"
    );
}

#[test]
#[ignore = "compare closing after peer EOF with closing after owner cleanup"]
fn codex_lost_receipt_close_eval() {
    const SAMPLES: usize = 100;
    for wait_for_cleanup in [false, true] {
        let mut latencies = Vec::with_capacity(SAMPLES);
        let mut busy = 0;
        let mut pending_after_busy = 0;
        for _ in 0..SAMPLES {
            first_identity_with_close(&CODEX, true, |peer| {
                let started = Instant::now();
                let cleanup_finished =
                    || peer.app.shutdown_impact().unwrap().stopping_work_count == 0;
                if wait_for_cleanup {
                    assert!(velune_test_support::wait_until(LIMIT, cleanup_finished));
                }
                let close = peer.app.close(false);
                latencies.push(started.elapsed());
                if let Err(failure) = close {
                    assert_eq!(failure.code, "busy");
                    busy += 1;
                    pending_after_busy += usize::from(!cleanup_finished());
                    assert!(velune_test_support::wait_until(LIMIT, cleanup_finished));
                    peer.app.close(false).unwrap();
                }
            });
        }
        latencies.sort_unstable();
        eprintln!(
            "codex_close_eval wait_for_cleanup={wait_for_cleanup} samples={SAMPLES} busy={busy} pending_after_busy={pending_after_busy} p50_ms={:.3} p95_ms={:.3}",
            latencies[49].as_secs_f64() * 1000.0,
            latencies[94].as_secs_f64() * 1000.0,
        );
        if wait_for_cleanup {
            assert_eq!(busy, 0);
        }
    }
}

impl Peer<'_> {
    pub(super) fn edit_queue(&self, operation: SendQueueOperation) -> Command {
        Command::EditSendQueue {
            submission_id: None,
            runtime_id: RUNTIME_ID.into(),
            conversation_id: self.id.clone(),
            operation,
        }
    }

    pub(super) fn insert(&self, text: &str) -> Command {
        Command::SteerTurn {
            submission_id: None,
            runtime_id: RUNTIME_ID.into(),
            conversation_id: self.id.clone(),
            target_runtime_id: None,
            turn: ComposedTurn {
                ignore_daily_limit: false,
                effort: Some("low".into()),
                ..input(text)
            },
        }
    }

    pub(super) fn enqueue_configured(
        &self,
        text: &str,
        effort: Option<&str>,
        permission: Option<&str>,
    ) -> Command {
        self.add_input(
            ComposedTurn {
                ignore_daily_limit: false,
                effort: effort.map(str::to_owned),
                permission_mode: permission.map(str::to_owned),
                ..input(text)
            },
            text,
            Some((self.runtime.next)()),
        )
    }
}

pub(super) fn steer(runtime: &Runtime) {
    let mut peer = Peer::new(runtime);
    let first = peer.start_input(ComposedTurn {
        ignore_daily_limit: false,
        effort: runtime
            .steer
            .as_ref()
            .and_then(|s| s.effort)
            .map(str::to_owned),
        ..input("foreground")
    });
    peer.fence();
    let foreground = peer.snapshot().unwrap();
    let active = &foreground.transcript_turns[0];
    let prompt_count = if let Some(server) = runtime.server_queue {
        (server.steers)(&mut peer);
        2
    } else if let Some(steer) = &runtime.steer {
        assert!(foreground.follow_up.can_steer);
        if let Some(effort) = steer.effort {
            assert_eq!(
                active.settings.as_ref().unwrap().effort.as_deref(),
                Some(effort)
            );
        }
        (steer.prepare)(&mut peer);
        let approvals = peer.snapshot().unwrap().pending_interactions;
        let head = peer.queue("keep");
        let selected = Peer::queued(
            "insert",
            peer.execute(peer.enqueue_configured("insert", Some("low"), steer.permission))
                .unwrap(),
        );
        let insert = || SendQueueOperation::Steer {
            id: selected.clone(),
            expected_revision: None,
        };
        for accept in [false, true] {
            let result = peer.begin(peer.edit_queue(insert()));
            let request = peer.read(steer.method);
            assert_eq!(request["method"], steer.method);
            assert_eq!(request["pid"], first["pid"]);
            (steer.check)(&first, &request);
            if steer.permission.is_some() {
                pending(&result);
                (steer.reply)(&mut peer, &request, accept);
                if accept {
                    response(result).unwrap();
                } else {
                    let failure = response(result).err().expect("permission rejected");
                    assert!(failure.message.contains("拒绝切换权限"), "{failure:?}");
                }
            } else {
                let Response::EditSendQueue(waiting) = response(result).unwrap() else {
                    panic!("queue response")
                };
                let waiting = waiting.snapshot.unwrap();
                assert_eq!(
                    waiting.follow_up.waiting,
                    Some(QueueWait::DeliveryConfirmation)
                );
                assert_eq!(queue_ids(&waiting), [&head, &selected]);
                assert!(waiting.follow_up.queue[1].edit_context.is_none());
                (steer.reply)(&mut peer, &request, accept);
            }
            if !accept {
                let paused = peer.snapshot_when("steer rejected", |s| {
                    s.follow_up
                        .queue
                        .get(1)
                        .is_some_and(|slot| slot.edit_context.is_some())
                });
                assert_eq!(queue_ids(&paused), [&head, &selected]);
                assert_eq!(paused.follow_up.queue[0].text, "keep");
                assert_eq!(peer.requests(steer.method).len(), 1);
                if runtime.kind == velune_application::conversation::RuntimeKind::Pi {
                    assert_eq!(paused.follow_up.paused, Some(QueuePause::SendFailed));
                }
                let slot = &paused.follow_up.queue[1];
                assert_eq!(slot.text, "insert");
                let context = slot.edit_context.as_ref().unwrap();
                assert_eq!(context.selection, Some((runtime.next)()));
                assert_eq!(context.effort.as_deref(), Some("low"));
            }
        }
        let after = peer.snapshot_when("accepted steer removed only its slot", |s| {
            queue_ids(s) == [head.as_str()]
        });
        assert_eq!(after.pending_interactions, approvals);
        assert_eq!(peer.requests(steer.method).len(), 2);
        steer.prompts
    } else {
        assert!(!foreground.follow_up.can_steer);
        peer.retain("insert");
        let id = peer.queue("insert");
        let command = peer.edit_queue(SendQueueOperation::Steer {
            id: id.clone(),
            expected_revision: None,
        });
        for action in [peer.insert("insert"), command] {
            let failure = peer.execute(action).err().expect("unsupported steer");
            assert!(failure.message.contains("不支持插入"), "{failure:?}");
        }
        peer.check_retained("insert");
        let snapshot = peer.snapshot().unwrap();
        let slot = &snapshot.follow_up.queue[0];
        assert!(!slot.actions.steer.enabled);
        assert_eq!(
            slot.actions.steer.disabled_reason.as_deref(),
            Some("此运行时不支持插入消息")
        );
        assert_eq!((&slot.id, slot.text.as_str()), (&id, "insert"));
        assert!(slot.edit_context.is_some());
        1
    };
    peer.fence();
    let after = peer.snapshot().unwrap();
    let current = after
        .transcript_turns
        .iter()
        .find(|t| t.user_message_id == active.user_message_id)
        .unwrap();
    assert_eq!(after.run_state, RunState::Running);
    assert_eq!(current.settings, active.settings);
    if runtime.kind == velune_application::conversation::RuntimeKind::Codex166 {
        assert_eq!(after.transcript_turns.len(), 2);
        assert!(!current.can_fork && current.last_reply().is_none());
        let last = after.transcript_turns.last().unwrap();
        assert!(last.is_running && !last.can_fork);
    }
    let last_input = &after.transcript_turns.last().unwrap().user_message_id;
    peer.signal(Signal::Cancelled, &first);
    peer.snapshot_when("foreground ended after insertion", |snapshot| {
        snapshot
            .transcript_turns
            .iter()
            .any(|turn| &turn.user_message_id == last_input && !turn.is_running)
    });
    peer.done();
    assert_eq!(peer.requests(runtime.prompt).len(), prompt_count);
}

fn retry_first(runtime: &Runtime) {
    let mut peer = Peer::registered(runtime);
    let result = first(&peer);
    let request = peer.prompt("first");
    let native = (runtime.identity)(&peer, &request);
    peer.signal(Signal::Rejected, &request);
    let Response::CreateConversationWithTurn(created) = response(result).unwrap() else {
        panic!("first response")
    };
    assert!(
        matches!(created.turn, FirstTurnOutcome::NotSent { .. }),
        "{:?}",
        created.turn
    );
    peer.id = created.created.snapshot.unwrap().conversation.id;
    assert_eq!(peer.id, format!("{RUNTIME_ID}:{native}"));
    assert_eq!(peer.requests(runtime.prompt).len(), 1);
    let retry = peer.start_turn("first");
    assert_eq!(retry["pid"], request["pid"]);
    peer.signal(Signal::Completed, &retry);
    peer.snapshot_when("retry completed", |s| {
        s.run_state == RunState::Idle
            && s.transcript_turns
                .last()
                .is_some_and(|t| t.outcome == Some(TurnOutcome::Completed))
    });
    peer.done();
    assert_eq!(peer.requests(runtime.creation).len(), 1);
    assert_eq!(peer.requests(runtime.prompt).len(), 2);
}
#[test]
fn codex_c01_retry() {
    retry_first(&CODEX);
}
#[test]
fn acp_c01_retry() {
    retry_first(&ACP);
}
#[test]
fn pi_c01_retry() {
    retry_first(&PI);
}

// Send the same text twice. The receipt acknowledges delivery. Only the
// runtime can tell us whether the second input shared the first result.
fn start_with_steer(runtime: &Runtime) -> (Peer<'_>, Value, Value) {
    let mut peer = Peer::new(runtime);
    let first = peer.start_turn("insert");
    peer.fence();
    let receipt = peer.begin(Command::SteerTurn {
        submission_id: None,
        runtime_id: RUNTIME_ID.into(),
        conversation_id: peer.id.clone(),
        target_runtime_id: None,
        turn: input("insert"),
    });
    let second = if runtime.kind == velune_conversation::RuntimeKind::ClaudeCode {
        peer.prompt("insert")
    } else {
        let steer = runtime.steer.as_ref().unwrap();
        let request = peer.read(steer.method);
        assert_eq!(request["method"], steer.method);
        (steer.check)(&first, &request);
        (steer.reply)(&mut peer, &request, true);
        request
    };
    response(receipt).unwrap();
    peer.fence();
    let waiting = peer.snapshot().unwrap();
    assert_eq!(waiting.run_state, RunState::Running);
    assert!(waiting.transcript_turns.iter().any(|turn| turn.is_running));
    for turn in waiting.transcript_turns {
        assert_eq!(turn.outcome, None);
        assert!(!turn.can_fork);
    }
    (peer, first, second)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SteerResult {
    SharedAnswer,
    LaterFailure,
}

#[track_caller]
fn check_input_results(mut peer: Peer, expected: SteerResult) {
    let snapshot = peer.snapshot_when("both inputs settled", |s| {
        s.transcript_turns.len() == 2 && s.transcript_turns[1].outcome.is_some()
    });
    let first = &snapshot.transcript_turns[0];
    let second = &snapshot.transcript_turns[1];
    assert_ne!(first.user_message_id, second.user_message_id);
    assert!(!first.is_running && !second.is_running);
    // A missing native endpoint does not hide forking. The plan asks for a
    // fresh read, which verifies the execution before copying or rebuilding.
    match expected {
        SteerResult::SharedAnswer => {
            assert_eq!(first.outcome, None);
            assert!(!first.can_fork && first.last_reply().is_none());
            assert_eq!(second.outcome, Some(TurnOutcome::Completed));
            assert!(second.last_reply().is_some());
        }
        SteerResult::LaterFailure => {
            assert_eq!(first.outcome, Some(TurnOutcome::Completed));
            assert!(first.can_fork);
            assert!(first.last_reply().is_some());
            assert_eq!(second.outcome, Some(TurnOutcome::Failed));
            assert!(second.last_reply().is_none());
        }
    }
    assert!(second.can_fork);
    if expected == SteerResult::SharedAnswer {
        peer.done_retained();
    } else {
        peer.done();
    }
}

#[test]
fn c08_codex_consumes_the_steer_in_the_target_turn() {
    let codex = CODEX;
    let (mut peer, first, second) = start_with_steer(&codex);
    peer.native(json!({"method":"item/completed","params":{
        "threadId":second["params"]["threadId"],"turnId":second["params"]["expectedTurnId"],
        "item":{"id":"answer","type":"agentMessage","phase":"final_answer","text":"answer"}
    }}));
    peer.signal(Signal::Completed, &first);
    check_input_results(peer, SteerResult::SharedAnswer);
}

#[test]
fn c08_claude_identifies_which_inputs_the_result_answers() {
    for expected in [SteerResult::SharedAnswer, SteerResult::LaterFailure] {
        let (mut peer, first, second) = start_with_steer(&CLAUDE);
        let (a, b) = (&first["uuid"], &second["uuid"]);
        let session = &first["session_id"];
        peer.native(json!({"type":"assistant","session_id":session, "message":{
            "id":"answer","content":[{"type":"text","text":"answer"}],"stop_reason":"end_turn"}}));
        let answered = if expected == SteerResult::LaterFailure {
            vec![a]
        } else {
            vec![a, b]
        };
        peer.native(
            json!({"type":"result","subtype":"success","session_id":session,
            "user_message_uuids":answered}),
        );
        if expected == SteerResult::LaterFailure {
            peer.native(json!({"type":"command_lifecycle","state":"started","command_uuid":b,"session_id":session}));
            peer.native(
                json!({"type":"result","subtype":"error_during_execution","is_error":true,
                "session_id":session,"user_message_uuids":[b]}),
            );
        }
        peer.native(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
        check_input_results(peer, expected);
    }
}

#[test]
fn c08_pi_can_consume_the_steer_before_or_after_a_final_answer() {
    for expected in [SteerResult::SharedAnswer, SteerResult::LaterFailure] {
        let (mut peer, _, second) = start_with_steer(&PI);
        let message = |peer: &mut Peer, message: Value| {
            for event in ["message_start", "message_end"] {
                peer.native(json!({"type":event,"message":message}));
            }
        };
        let answer =
            json!({"id":"answer","role":"assistant","stopReason":"stop","content":"answer"});
        if expected == SteerResult::LaterFailure {
            message(&mut peer, answer.clone());
        }
        message(
            &mut peer,
            json!({"id":"steer","role":"user","content":second["message"]}),
        );
        if expected == SteerResult::LaterFailure {
            message(
                &mut peer,
                json!({"id":"failure","role":"assistant","stopReason":"error",
                "errorMessage":"failed","content":[]}),
            );
        } else {
            message(&mut peer, answer);
        }
        peer.native(json!({"type":"agent_settled"}));
        check_input_results(peer, expected);
    }
}
