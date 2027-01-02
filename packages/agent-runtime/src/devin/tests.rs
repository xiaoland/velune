use super::*;
use crate::acp_adapter::Adapter;

#[test]
fn rate_limit_requires_all_native_fields_and_a_valid_next_utc_reset() {
    let now = time::OffsetDateTime::from_unix_timestamp(86_390).unwrap();
    let mut failure = json!({
        "code":-32010, "message":"Unavailable (at 00:12:34 UTC)",
        "data":{"cognition.ai/errorKind":"unavailable","cognition.ai/retryable":true}
    });
    let reset = |v: &Value| rate_limit(v, now).and_then(|limit| limit.resets_at_unix_ms);
    assert_eq!(reset(&failure), Some(87_154_000));
    for path in [
        "/code",
        "/data/cognition.ai~1errorKind",
        "/data/cognition.ai~1retryable",
    ] {
        let mut missing = failure.clone();
        *missing.pointer_mut(path).unwrap() = Value::Null;
        assert_eq!(reset(&missing), None);
    }
    for invalid in [
        "soon",
        "(at 06:45 PST)",
        "(at 24:00 UTC)",
        "(at 19:00:60 UTC)",
        "(at +2:00 UTC)",
    ] {
        failure["message"] = json!(invalid);
        assert_eq!(reset(&failure), None);
    }
    failure["message"] = json!("(at 23:59 UTC)");
    assert_eq!(reset(&failure), Some(172_740_000));
    let generic = Adapter::Generic {
        args: vec![],
        environment: BTreeMap::new(),
    };
    assert!(generic.rate_limit(&failure).is_none());
}

use crate::acp::{Client, Config, PromptOutcome};
use crate::{
    TurnInput,
    send_plan::{LiveChanges, SendPlan},
};

fn configured() -> (velune_test_support::TempRoot, Client) {
    let root = velune_test_support::TempRoot::new("devin-adapter");
    let binary = root.executable("custom-name", include_str!("peer.py"));
    let client = Client::connect(Config {
        binary,
        adapter: Adapter::Devin,
        execution: ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: Some(root.path().to_owned()),
        mcp_servers: vec![],
    })
    .unwrap();
    (root, client)
}

fn send(client: &mut Client, model: &str, effort: Option<&str>) -> PromptOutcome {
    let input = TurnInput {
        text: "message".into(),
        effort: effort.map(str::to_owned),
        images: vec![],
        permission_mode: None,
    };
    let plan = SendPlan::Write {
        live_changes: LiveChanges::Acp {
            model: Some(model.into()),
            auto_compaction: None,
        },
    };
    let mut receipt = client.send_with_confirmation(&input, plan).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        client.poll().unwrap();
        if let Some(outcome) = receipt.take(false) {
            return outcome;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "missing prompt receipt"
        );
        std::thread::yield_now();
    }
}

#[test]
fn discovery_is_ephemeral_and_only_the_current_model_owns_effort_choices() {
    let (root, mut client) = configured();
    let models = client.probe_models(root.path(), "fixture").unwrap();
    assert_eq!(
        models[0].reasoning_efforts.as_ref().unwrap(),
        &["brief", "full"]
    );
    assert!(models[1].reasoning_efforts.is_none());
    assert!(!root.read("wire").contains("persistOnCreate"));
    client.create(root.path(), "fixture").unwrap();
    assert!(root.read("wire").contains("persistOnCreate"));
    assert!(matches!(
        send(&mut client, "opaque-medium", Some("extra")),
        PromptOutcome::Accepted { .. }
    ));
    let wire = root.read("wire");
    let writes = wire
        .lines()
        .filter_map(|line| {
            let record: Value = serde_json::from_str(line).unwrap();
            (record["method"] == "session/set_config_option").then(|| record["params"].clone())
        })
        .collect::<Vec<_>>();
    assert_eq!(
        writes,
        vec![
            json!({"sessionId":"s","configId":"model","value":"opaque-medium"}),
            json!({"sessionId":"s","configId":"thought_level","value":"extra"}),
        ]
    );
    let offered = client.models().unwrap();
    assert!(offered[0].reasoning_efforts.is_none());
    assert_eq!(
        offered[1].reasoning_efforts.as_ref().unwrap(),
        &["brief", "extra"]
    );
    assert!(matches!(
        send(&mut client, "opaque-medium", Some("full")),
        PromptOutcome::Rejected { .. }
    ));
    assert_eq!(root.read("wire").matches("session/prompt").count(), 1);
}

#[test]
fn load_retains_native_effort_and_mode_without_writing_any_config() {
    let (root, mut client) = configured();
    client.load("s", root.path(), "fixture").unwrap();
    assert!(matches!(
        send(&mut client, "opaque-medium", None),
        PromptOutcome::Accepted { .. }
    ));
    assert!(!root.read("wire").contains("session/set_config_option"));
    let options = client.config_options();
    assert!(
        options
            .iter()
            .any(|c| c.id == "thought_level" && c.value == ConfigValue::Select("extra".into()))
    );
}

#[test]
fn only_explicit_devin_pins_are_imported_from_the_session_list() {
    let (_root, mut client) = configured();
    let (rows, pins) = client.list_sessions_with_pins(None, "work").unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        pins,
        std::collections::BTreeSet::from(["work:a".to_owned()])
    );
}
