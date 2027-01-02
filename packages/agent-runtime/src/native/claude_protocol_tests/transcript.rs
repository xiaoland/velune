use super::*;

#[test]
fn claude_parallel_tools_keep_work_in_tool_phase_until_the_final_result() {
    use crate::conversation::TranscriptLive;
    use crate::transcript::{TranscriptEvent, TranscriptProjection};
    let mut fixture = Fixture::new("parallel");
    fixture.poll_until(|session| session.has_pending_requests());
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent::ReplaceSnapshot(
        fixture.session.snapshot().unwrap(),
    ));
    projection.apply(TranscriptEvent::ExecutionState(
        crate::conversation::RunState::Running,
    ));
    assert_eq!(
        projection.turns().pop().unwrap().segments[0].live.clone(),
        Some(TranscriptLive::Approval),
        "the detached shell started by the fixture does not override foreground authorization"
    );
    fixture.fence();
    fixture.emit(json!({"type":"assistant","uuid":"batch","message":{"id":"batch","content":[
        {"type":"tool_use","id":"first","name":"Bash","input":{"command":"fixture-first"}},
        {"type":"tool_use","id":"second","name":"Agent","input":{"description":"fixture-second"}}
    ]}}));
    fixture.emit(
        json!({"type":"user","uuid":"first-result","message":{"content":[
            {"type":"tool_result","tool_use_id":"first","content":"finished"}
        ]}}),
    );
    fixture.emit(
        json!({"type":"assistant","uuid":"later","message":{"id":"later","content":[
            {"type":"text","text":"Waiting for the second fixture."}
        ]}}),
    );
    fixture.fence();
    let snapshot = fixture.session.snapshot().unwrap();
    projection.apply(TranscriptEvent::ReplaceSnapshot(snapshot));
    projection.apply(TranscriptEvent::ExecutionState(
        crate::conversation::RunState::Running,
    ));
    let turn = projection.turns().pop().unwrap();
    assert_eq!(turn.segments[0].live, Some(TranscriptLive::ToolCalls));
    let active: Vec<_> = turn.segments[0]
        .work_steps
        .iter()
        .filter_map(|step| {
            if let crate::conversation::TranscriptWorkStep::ToolGroup { group } = step {
                Some(group.active_call_ids.len())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(active, [1]);
    fixture.emit(
        json!({"type":"user","uuid":"second-result","message":{"content":[
            {"type":"tool_result","tool_use_id":"second","content":"finished"}
        ]}}),
    );
    fixture.fence();
    projection.apply(TranscriptEvent::ReplaceSnapshot(
        fixture.session.snapshot().unwrap(),
    ));
    assert_ne!(
        projection.turns().pop().unwrap().segments[0].live.clone(),
        Some(TranscriptLive::ToolCalls)
    );
}

#[test]
fn claude_context_and_cache_are_available_before_the_first_result() {
    let mut fixture = Fixture::new("parallel");
    fixture.poll_until(|session| session.has_pending_requests());
    fixture.emit(json!({
        "type":"assistant","uuid":"reply","timestamp":"2026-01-01T00:00:00Z",
        "message":{"id":"response","model":"claude-sonnet-4-5-20250929",
        "content":[{"type":"text","text":"synthetic"}],
        "usage":{"input_tokens":10,"cache_creation_input_tokens":20,
          "cache_read_input_tokens":30,"output_tokens":4,
          "cache_creation":{"ephemeral_1h_input_tokens":20,"ephemeral_5m_input_tokens":0}}}
    }));
    fixture.fence();
    let snapshot = fixture.session.snapshot().unwrap();
    let usage = snapshot
        .messages
        .iter()
        .find_map(|message| message.turn_usage.as_ref())
        .unwrap();
    assert_eq!(usage.context_tokens, Some(64));
    assert_eq!(
        usage.context_model.as_deref(),
        Some("claude-sonnet-4-5-20250929")
    );
    assert_eq!(usage.prompt_cache.unwrap().ttl_seconds, 3600);
    assert!(fixture.session.turn_running());
}
