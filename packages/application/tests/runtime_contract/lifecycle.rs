use super::*;

pub(super) const LEDGER: &str = "app/restart-resume-turns.json";
const ORIGINAL: &str = "original turn";
const HEAD: &str = "queue one";
const TAIL: &str = "queue two";

pub(super) enum Restart {
    Native {
        handler: &'static str,
        continue_text: &'static str,
        setup: fn(&TempRoot),
    },
    Detached(fn()),
    Unsupported,
}

fn native_peer(runtime: &Runtime) -> (Peer<'_>, &'static str) {
    let Restart::Native {
        handler,
        continue_text,
        setup,
    } = runtime.restart
    else {
        panic!("runtime must describe native recovery");
    };
    let peer = Peer::registered_with(runtime, |config| {
        config["gate"] = json!([]);
        config["fixture"] = json!({"handler": handler, "resumeText": continue_text});
    });
    setup(&peer.root);
    (peer, continue_text)
}

fn running_original(peer: &mut Peer) -> Value {
    peer.create();
    let mut turn = input(ORIGINAL);
    if peer.runtime.kind == velune_application::conversation::RuntimeKind::Codex166 {
        turn.effort = Some("high".into());
        turn.permission_mode = Some("workspace".into());
    }
    let sent = peer.send_input(turn);
    let original = peer.read(ORIGINAL);
    peer.disconnect();
    response(sent).unwrap();
    peer.snapshot_when("accepted user turn", |s| {
        s.run_state == RunState::Running && s.transcript_turns.iter().any(|turn| turn.is_running)
    });
    original
}

fn native(runtime: &Runtime, outcome: &str) {
    let (mut peer, continue_text) = native_peer(runtime);
    let original = running_original(&mut peer);
    peer.queue(HEAD);
    peer.queue(TAIL);
    peer.app.close_stopping_work_for_restart().unwrap();

    let ledger: Value = serde_json::from_str(&peer.root.read(LEDGER)).unwrap();
    let saved = ledger["turns"].as_array().unwrap();
    assert_eq!(saved.len(), 1, "one interrupted user turn is eligible");
    assert_eq!(saved[0]["publicId"], peer.id);
    assert_eq!(saved[0]["queue"].as_array().unwrap().len(), 2);
    peer.app = Peer::open(&peer.root);

    let restored = peer.read("automatic native recovery");
    assert_eq!(restored["text"], continue_text);
    assert_eq!(restored["identity"], original["identity"]);
    assert_eq!(
        restored["ledgerPresent"], true,
        "the original round's resume must keep both queued inputs durable"
    );
    let in_recovery: Value = serde_json::from_str(&peer.root.read(LEDGER)).unwrap();
    assert_eq!(in_recovery["turns"][0]["resumePending"], false);
    assert_eq!(
        in_recovery["turns"][0]["queue"].as_array().unwrap().len(),
        2
    );
    let wire = format!("{}-wire", runtime.name);
    if runtime.kind == velune_application::conversation::RuntimeKind::Codex166 {
        assert!(
            peer.root.read(&wire).lines().any(|line| {
                let frame: Value = serde_json::from_str(line).unwrap();
                frame["kind"] == "turn"
                    && frame["text"] == continue_text
                    && frame["effort"] == "high"
            }),
            "restart must reuse the saved effort in the native request"
        );
    }
    assert_eq!(
        turn_texts(&peer.root, &wire),
        [ORIGINAL, continue_text],
        "queued input must wait for successful recovery"
    );
    peer.native(json!({"outcome": outcome}));
    peer.disconnect();

    let expected = if outcome == "completed" {
        for text in [HEAD, TAIL] {
            let queued = peer.read(text);
            assert_eq!(queued["text"], text);
            assert_eq!(queued["identity"], original["identity"]);
            assert_eq!(queued["ledgerPresent"], true);
            peer.disconnect();
        }
        peer.snapshot_when("restored queue drained", |s| {
            s.follow_up.queue.is_empty() && s.run_state == RunState::Idle
        });
        vec![ORIGINAL, continue_text, HEAD, TAIL]
    } else {
        let snapshot =
            peer.snapshot_when("failed recovery leaves the restored queue paused", |s| {
                s.follow_up.paused.is_some()
                    && matches!(s.run_state, RunState::Idle | RunState::Failed)
            });
        assert_eq!(
            snapshot
                .follow_up
                .queue
                .iter()
                .map(|item| item.text.as_str())
                .collect::<Vec<_>>(),
            [HEAD, TAIL]
        );
        vec![ORIGINAL, continue_text]
    };
    peer.done();
    peer.app = Peer::open(&peer.root);
    peer.app.shutdown_impact().unwrap();
    if outcome == "completed" {
        assert!(!peer.root.exists(LEDGER));
    } else {
        assert!(
            velune_test_support::wait_until(LIMIT, || {
                let response = peer.execute(Command::ReadConversation {
                    runtime_id: RUNTIME_ID.into(),
                    conversation_id: peer.id.clone(),
                });
                let Ok(Response::ReadConversation(response)) = response else {
                    return false;
                };
                response.snapshot.is_some_and(|snapshot| {
                    snapshot.follow_up.paused.is_some()
                        && snapshot
                            .follow_up
                            .queue
                            .iter()
                            .map(|item| item.text.as_str())
                            .eq([HEAD, TAIL])
                })
            }),
            "an unsuccessful resume must leave a paused, recoverable queue after reopening"
        );
        assert!(peer.root.exists(LEDGER));
        assert_eq!(
            peer.app
                .shutdown_impact()
                .unwrap()
                .non_restorable_stopping_queued_message_count,
            0,
            "the paused queue is already saved in the restart ledger"
        );
    }
    peer.app.close(false).unwrap();
    assert_eq!(
        turn_texts(&peer.root, &wire),
        expected,
        "reopening again must not replay a turn"
    );
}

fn turn_texts(root: &TempRoot, wire: &str) -> Vec<String> {
    root.read(wire)
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|frame| frame["kind"] == "turn")
        .map(|frame| frame["text"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn codex_c13_resumes_once() {
    native(&CODEX, "completed");
}

#[test]
fn claude_c13_resumes_once() {
    native(&CLAUDE, "completed");
}

#[test]
fn pi_c13_resumes_once() {
    native(&PI, "completed");
}

#[test]
fn codex_c13_rejection_pauses_queue() {
    native(&CODEX, "reject");
}

#[test]
fn claude_c13_foreign_acceptance_pauses_queue() {
    native(&CLAUDE, "foreign");
}

#[test]
fn acp_c13_never_enters_the_ledger() {
    let mut peer = Peer::new(&ACP);
    assert!(matches!(peer.runtime.restart, Restart::Unsupported));
    peer.start_turn(ORIGINAL);
    let impact = peer.app.shutdown_impact().unwrap();
    assert_eq!(
        (
            impact.stopping_work_count,
            impact.resumable_stopping_work_count
        ),
        (1, 0)
    );
    peer.app.close_stopping_work_for_restart().unwrap();
    peer.expect_eof();
    for _ in 0..2 {
        peer.app = Peer::open(&peer.root);
        peer.app.shutdown_impact().unwrap();
        assert!(!peer.root.exists(LEDGER));
        peer.app.close(false).unwrap();
    }
    assert_eq!(peer.requests(peer.runtime.prompt).len(), 1);
}

#[test]
fn codex_c13_expired_ledger_is_consumed_without_dispatch() {
    let codex = CODEX;
    let (mut peer, _) = native_peer(&codex);
    running_original(&mut peer);
    peer.app.close_stopping_work_for_restart().unwrap();
    let mut ledger: Value = serde_json::from_str(&peer.root.read(LEDGER)).unwrap();
    ledger["createdAtUnixMs"] = json!(ledger["createdAtUnixMs"].as_i64().unwrap() - 900_001);
    peer.root.write(LEDGER, ledger.to_string());
    peer.app = Peer::open(&peer.root);
    peer.app.shutdown_impact().unwrap();
    // The first command may enqueue while the owner is still scheduling its
    // startup work. A second reply follows those already-enqueued events.
    peer.app.shutdown_impact().unwrap();
    assert!(
        !peer.root.exists(LEDGER),
        "expired ledger must be consumed on open"
    );
    peer.app.close(false).unwrap();
    assert_eq!(turn_texts(&peer.root, "codex-wire"), [ORIGINAL]);
}

#[test]
fn codex_c13_rechecks_terminal_history_and_source() {
    let codex = CODEX;
    let (mut peer, continue_text) = native_peer(&codex);
    let natural = running_original(&mut peer);
    let natural = natural["identity"].as_str().unwrap();
    let edited = running_original(&mut peer);
    let wrong_source = running_original(&mut peer);
    let valid = running_original(&mut peer);
    peer.root.write(format!("cancel-{natural}"), "natural");
    peer.app.close_stopping_work_for_restart().unwrap();

    let mut ledger: Value = serde_json::from_str(&peer.root.read(LEDGER)).unwrap();
    let turns = ledger["turns"].as_array_mut().unwrap();
    assert_eq!(turns.len(), 3);
    assert!(
        turns
            .iter()
            .all(|turn| turn["publicId"] != format!("{RUNTIME_ID}:{natural}"))
    );
    let changed_history = format!("{}-turns", edited["identity"].as_str().unwrap());
    let before = peer.root.read(&changed_history);
    peer.root
        .write(&changed_history, before.replace(ORIGINAL, "modified turn"));
    let changed_source = format!(
        "{RUNTIME_ID}:{}",
        wrong_source["identity"].as_str().unwrap()
    );
    let wrong_source = turns
        .iter_mut()
        .find(|turn| turn["publicId"] == changed_source)
        .expect("the changed-source control must start with a valid entry");
    wrong_source["source"]["agentDir"] = json!(peer.root.dir("different-source"));
    // Startup checks ledger entries in order. A valid submission proves that
    // both preceding checks finished, even when they produced no native write.
    turns.sort_by_key(|turn| turn["publicId"] == peer.id);
    peer.root.write(LEDGER, ledger.to_string());
    peer.app = Peer::open(&peer.root);
    let resumed = peer.read("only the valid ledger entry is submitted");
    assert_eq!(resumed["text"], continue_text);
    assert_eq!(resumed["identity"], valid["identity"]);
    peer.native(json!({"outcome":"completed"}));
    peer.disconnect();
    peer.snapshot_when("valid recovery ended", |s| {
        s.transcript_turns.iter().any(|turn| !turn.is_running) && s.run_state == RunState::Idle
    });
    peer.app.close(true).unwrap();
    assert_eq!(
        turn_texts(&peer.root, "codex-wire"),
        [ORIGINAL, ORIGINAL, ORIGINAL, ORIGINAL, continue_text]
    );
}

#[test]
fn cohub_c13_detaches_and_observes_the_same_cloud_turn() {
    let Restart::Detached(detach) = cohub::COHUB.restart else {
        panic!("cloud runtime must describe detachment");
    };
    detach();
}
