use super::*;
use velune_application::conversation::RuntimeKind;

const DEVIN: Runtime = Runtime {
    name: "arbitrary display name",
    kind: RuntimeKind::Devin,
    register: |_, mut runtime, execution| {
        runtime.settings.remove("agentDir");
        Command::UpsertRuntimeWithExecution { runtime, execution }
    },
    ..ACP
};

fn agent(runtime: &'static Runtime, name: &str, extensions: Value) -> Peer<'static> {
    let mut peer = Peer::registered_with(runtime, |config| {
        let init = &mut config["fixture"]["bootstrap"]["initialize"];
        init["agentInfo"] = json!({"name":name, "version":"1.2.3"});
        init["agentCapabilities"]["_meta"] = extensions;
    });
    peer.create();
    peer
}

fn steer(peer: &Peer) -> Reply {
    peer.begin(Command::SteerTurn {
        submission_id: None,
        runtime_id: RUNTIME_ID.into(),
        conversation_id: peer.id.clone(),
        target_runtime_id: None,
        turn: input("adjust"),
    })
}

fn advertised() -> Value {
    json!({"cognition.ai/midTurnPrompts":true,"cognition.ai/persistOnCreate":true})
}

#[test]
fn extension_selection_needs_both_adapter_and_explicit_capability() {
    for (runtime, meta) in [
        (&ACP, advertised()),
        (&DEVIN, json!({})),
        (
            &DEVIN,
            json!({"cognition.ai/midTurnPrompts":"true","cognition.ai/persistOnCreate":1}),
        ),
    ] {
        let mut peer = agent(runtime, "devin", meta);
        let first = peer.start_turn("original");
        assert!(
            peer.requests("session/new")
                .iter()
                .all(|r| r["params"].get("_meta").is_none())
        );
        assert!(!peer.snapshot().unwrap().follow_up.can_steer);
        assert!(response(steer(&peer)).is_err());
        peer.signal(Signal::Completed, &first);
        peer.snapshot_when("completed", first_turn_ended);
        assert_eq!(peer.requests("session/prompt").len(), 1);
    }
}

#[test]
fn primary_and_mid_turn_prompt_have_independent_receipts() {
    let mut peer = agent(&DEVIN, "affogato", advertised());
    let first = peer.start_turn("original");
    assert!(
        peer.requests("initialize")
            .iter()
            .all(|r| r["argv"] == json!(["acp"]))
    );
    assert!(
        peer.requests("session/new")
            .iter()
            .any(|r| r["params"]["_meta"] == json!({"cognition.ai/persistOnCreate":true}))
    );
    for signal in [Signal::Rejected, Signal::Completed] {
        peer.snapshot_when("insert available", |s| s.follow_up.can_steer);
        let receipt = steer(&peer);
        let injected = peer.prompt("adjust");
        assert_ne!(first["id"], injected["id"]);
        peer.signal(Signal::Accepted, &first);
        peer.fence();
        input::pending(&receipt);
        peer.signal(signal, &injected);
        assert_eq!(
            response(receipt).is_ok(),
            matches!(signal, Signal::Completed)
        );
        assert_eq!(peer.snapshot().unwrap().run_state, RunState::Running);
    }
    peer.signal(Signal::Completed, &first);
    peer.snapshot_when("primary done", first_turn_ended);
    assert_eq!(peer.requests("session/prompt").len(), 3);
}

#[test]
fn primary_ending_first_waits_for_explicit_steer_ack_without_replay() {
    let mut peer = agent(&DEVIN, "another", advertised());
    let first = peer.start_turn("original");
    peer.snapshot_when("insert available", |s| s.follow_up.can_steer);
    let receipt = steer(&peer);
    let injected = peer.prompt("adjust");
    peer.signal(Signal::Completed, &first);
    peer.fence();
    input::pending(&receipt);
    peer.signal(Signal::Completed, &injected);
    assert!(response(receipt).is_ok());
    peer.snapshot_when("primary done", first_turn_ended);
    let next = peer.start_turn("intentional");
    peer.signal(Signal::Completed, &next);
    assert_eq!(peer.requests("session/prompt").len(), 3);
}

#[test]
fn disconnect_after_completion_only_loses_the_steer_receipt() {
    let mut peer = agent(&DEVIN, "another", advertised());
    let first = peer.start_turn("original");
    peer.snapshot_when("insert available", |s| s.follow_up.can_steer);
    let receipt = steer(&peer);
    peer.prompt("adjust");
    peer.signal(Signal::Completed, &first);
    peer.fence();
    input::pending(&receipt);
    peer.disconnect();
    let failure = response(receipt)
        .err()
        .expect("insert was not acknowledged");
    assert_eq!(failure.code, "runtime_operation_indeterminate");
    let snapshot = peer.snapshot_when("original completed", first_turn_ended);
    assert_eq!(snapshot.run_state, RunState::Idle);
}

#[test]
fn only_a_native_devin_quota_failure_reports_the_reset() {
    for runtime in [&DEVIN, &ACP] {
        let mut peer = agent(runtime, "affogato", advertised());
        let first = peer.start_turn("limited");
        peer.native(json!({"jsonrpc":"2.0","id":first["id"],"error":{
            "code":-32010, "message":"Unavailable (at 04:12 UTC)",
            "data":{"cognition.ai/errorKind":"unavailable","cognition.ai/retryable":true}
        }}));
        let snapshot = peer.snapshot_when("quota rejection", first_turn_ended);
        assert_eq!(snapshot.run_state, RunState::Failed);
        let reset = snapshot
            .transcript_turns
            .iter()
            .filter_map(|turn| turn.usage.as_ref())
            .flat_map(|usage| &usage.rate_limits)
            .find_map(|limit| limit.resets_at_unix_ms);
        assert_eq!(
            reset.map(|ms| ms % 86_400_000),
            (runtime.kind == RuntimeKind::Devin).then_some((4 * 60 + 12) * 60_000)
        );
    }
}

#[test]
fn discovery_offers_a_devin_instance_without_activating_it() {
    let peer = Peer::registered(&ACP);
    let binary = peer.root.join("peer").display().to_string();
    let Response::DiscoverRuntimes(found) = peer
        .execute(Command::DiscoverRuntimes {
            probes: vec![velune_application_api::RuntimeDiscoveryProbe {
                family_id: "devin".into(),
                binary: binary.clone(),
                node_binary: String::new(),
                agent_directory: String::new(),
            }],
        })
        .unwrap()
    else {
        panic!("expected discovery results")
    };
    assert_eq!(found.len(), 1);
    let item = &found[0];
    assert!(item.supported && !item.already_configured);
    assert_eq!(item.runtime.type_id, RuntimeKind::Devin);
    assert_eq!(item.runtime.settings, [("binary".into(), binary)].into());
    assert!(peer.requests("initialize").is_empty());
}

#[test]
fn a_new_model_controls_which_effort_can_be_sent() {
    let mut peer = agent(&DEVIN, "fixture", advertised());
    let mut turn = input("switch model");
    turn.effort = Some("extra".into());
    let receipt = peer.begin(Command::SendTurn {
        submission_id: None,
        source_runtime_id: RUNTIME_ID.into(),
        conversation_id: peer.id.clone(),
        target_runtime_id: RUNTIME_ID.into(),
        selection: Some((DEVIN.next)()),
        turn,
    });
    let mut options = json!([
        {"type":"select","id":"opaque/model-id","name":"Model","category":"model",
            "currentValue":"next-model","options":[{"value":"next-model","name":"Next"}]},
        {"type":"select","id":"thought_level","name":"Level","currentValue":"brief",
            "options":[{"value":"brief","name":"Brief"},{"value":"extra","name":"Extra"}]}
    ]);
    for (key, value) in [
        ("opaque/model-id", "next-model"),
        ("thought_level", "extra"),
    ] {
        let request = peer.read(key);
        assert_eq!(request["method"], "session/set_config_option");
        assert_eq!(request["params"]["configId"], key);
        assert_eq!(request["params"]["value"], value);
        if key == "thought_level" {
            options[1]["currentValue"] = json!(value);
        }
        peer.native(json!({"id":request["id"], "result":{"configOptions": options}}));
    }
    let first = peer.prompt("switch model");
    peer.signal(Signal::Completed, &first);
    response(receipt).unwrap();
    peer.snapshot_when("completed", first_turn_ended);
    let next = peer.start_turn("continue unchanged");
    peer.signal(Signal::Completed, &next);
    assert_eq!(peer.requests("session/set_config_option").len(), 2);
}
