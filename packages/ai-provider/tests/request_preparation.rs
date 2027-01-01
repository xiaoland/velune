use serde_json::json;
use velune_ai::Protocol;
use velune_ai_provider::{
    NativeHttp,
    acp_cli::AcpProvider,
    claude_code::ClaudeCode,
    translation::{IncomingRequest, PrepareError},
};

#[test]
fn messages_tool_policy_depends_on_the_adapter_even_without_translation() {
    let local = json!({"name":"web_search","input_schema":{"type":"object"}});
    let input = || IncomingRequest {
        from: Protocol::Messages,
        body: json!({"tools":[local, {"name":"web_search","type":"web_search_20250305"}]}),
        target_output_limit: None,
    };
    let http = NativeHttp::prepare_request(input(), Protocol::Messages).unwrap();
    assert_eq!(http.body, input().body);
    assert!(http.notes.is_empty());
    for prepare in [AcpProvider::prepare_request, ClaudeCode::prepare_request] {
        let request = prepare(input()).unwrap();
        assert_eq!(request.body["tools"], json!([local]));
        assert_eq!(request.notes.len(), 1);
        assert_eq!(request.notes[0].code, "optional_web_search_omitted");
        assert!(request.translation.is_none());
    }
}

#[test]
fn forced_search_is_checked_before_translation_can_discard_it() {
    let input = || IncomingRequest {
        from: Protocol::Responses,
        body: json!({"model":"fixture","input":"hi","tools":[{"type":"web_search"}],
            "tool_choice":{"type":"web_search"}}),
        target_output_limit: None,
    };
    for prepare in [AcpProvider::prepare_request, ClaudeCode::prepare_request] {
        assert!(
            matches!(prepare(input()), Err(PrepareError::Unsupported{message,..}) if message.contains("search"))
        );
    }
    let http = NativeHttp::prepare_request(input(), Protocol::Responses).unwrap();
    assert_eq!(http.body, input().body);
}

#[test]
fn translated_codex_request_reports_the_omission_only_during_preparation() {
    for prepare in [AcpProvider::prepare_request, ClaudeCode::prepare_request] {
        let request = prepare(IncomingRequest {
            from: Protocol::Responses,
            body: json!({
                "model":"fixture", "input":[{"role":"user","content":"hi"}],
                "tools":[{"type":"web_search"}, {"type":"function","name":"echo",
                    "parameters":{"type":"object","properties":{}}}],
                "tool_choice":"auto","reasoning":{"effort":"high"}
            }),
            target_output_limit: None,
        })
        .unwrap();
        let tools = request.body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "echo");
        assert_eq!(request.body["output_config"]["effort"], "high");
        assert!(
            request
                .notes
                .iter()
                .any(|note| note.code == "optional_web_search_omitted")
        );
        assert!(request.translation.unwrap().notes().is_empty());
    }
}
