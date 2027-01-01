use super::*;

#[cfg(feature = "server")]
pub(super) fn check_inputs(tool: &rmcp::model::Tool) {
    let schema = serde_json::to_value(&tool.input_schema).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    for (input, valid) in [
        (json!({"action":"list_rules","unexpected":true}), false),
        (json!({"action":"catalog","device":"d"}), true),
        (
            json!({"action":"apply_template","device":"d","template_id":"t","targets":[{"runtime_id":"r"}]}),
            true,
        ),
        (
            json!({"action":"apply_template","template_id":"t","targets":[]}),
            false,
        ),
        (
            json!({"action":"apply_template","template_id":"t","targets":[{"runtime_id":"r","overwite":true}]}),
            false,
        ),
        (
            json!({"action":"resolve_binding","runtime_id":"r","template_id":"t","resolution":"unmanage"}),
            true,
        ),
        (
            json!({"action":"resolve_binding","runtime_id":"r","template_id":"t","resolution":"delete"}),
            false,
        ),
        (
            json!({"action":"set_override","conversation_ref":"velune://devices/d/conversations/c","template_id":"t","mode":"inherit"}),
            true,
        ),
    ] {
        // Empty targets are checked by the application after decoding.
        if input["targets"] != json!([]) {
            assert_eq!(
                serde_json::from_value::<Request>(json!({"type":"library","arguments":input}))
                    .is_ok(),
                valid,
                "{input}"
            );
        }
        assert_eq!(validator.is_valid(&input), valid, "{input}");
    }
}

#[test]
fn mcp_library_aliases_preserve_the_device_wire_names() {
    use velune_application_api::{AssemblyContext, AssemblyOverride, AssemblyRule, CommandHook};

    fn round_trip<T: serde::de::DeserializeOwned + serde::Serialize>(
        input: serde_json::Value,
    ) -> serde_json::Value {
        let encoded = serde_json::to_value(serde_json::from_value::<T>(input).unwrap()).unwrap();
        let decoded = serde_json::from_value::<T>(encoded.clone()).unwrap();
        assert_eq!(encoded, serde_json::to_value(decoded).unwrap());
        encoded
    }

    let scope = json!({"agent_kind":"codex", "runtime_id":"local"});
    let rule = round_trip::<AssemblyRule>(json!({
        "id":"r","name":"Rule","condition":scope,"effect":"enable","template_ids":["t"]
    }));
    assert_eq!(rule["templateIds"], json!(["t"]));
    for value in [&rule["condition"], &round_trip::<AssemblyContext>(scope)] {
        assert_eq!(value["agentKind"], "codex");
        assert_eq!(value["runtimeId"], "local");
    }
    let manual = round_trip::<AssemblyOverride>(json!({"template_id":"t","enabled":true}));
    assert_eq!(manual["templateId"], "t");
    let hook = round_trip::<CommandHook>(json!({
        "event":"Stop","command":"echo","timeout_seconds":15
    }));
    assert_eq!(hook["timeoutSeconds"], 15);
}

#[test]
fn library_routes_devices_and_classifies_native_writes() {
    for (args, write) in [
        (
            json!({"device":"d","action":"sync_status","runtime_id":"r"}),
            false,
        ),
        (
            json!({"device":"d","action":"apply_template","template_id":"t","targets":[{"runtime_id":"r"}]}),
            true,
        ),
        (
            json!({"device":"d","action":"delete_template","template_id":"t"}),
            true,
        ),
        (
            json!({"conversation_ref":"velune://devices/d/conversations/c","action":"loaded_resources"}),
            false,
        ),
    ] {
        let request: Request =
            serde_json::from_value(json!({"type":"library","arguments":args})).unwrap();
        assert_eq!(request.device().unwrap().as_deref(), Some("d"));
        assert_eq!(request.mutates(), write);
        let wire = serde_json::to_value(&request).unwrap();
        let back: Request = serde_json::from_value(wire).unwrap();
        assert_eq!(back.device().unwrap(), request.device().unwrap());
    }
    let conflicting:Request=serde_json::from_value(json!({"type":"library","arguments":{
        "device":"other","conversation_ref":"velune://devices/d/conversations/c","action":"loaded_resources"
    }})).unwrap();
    assert_eq!(
        conflicting.device().unwrap_err().code,
        Code::InvalidArgument
    );
}
