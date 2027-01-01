use super::*;

#[test]
fn claude_parallel_tools_keep_work_in_tool_phase_until_the_final_result() {
    use crate::conversation::TranscriptLive;
    use crate::transcript::{TranscriptEvent, TranscriptProjection};
    let mut fixture = Fixture::new("parallel");
    fixture.poll_until(|session| session.has_pending_requests());
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent::ReplaceSnapshot(
        &fixture.session.snapshot().unwrap(),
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
    projection.apply(TranscriptEvent::ReplaceSnapshot(&snapshot));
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
        &fixture.session.snapshot().unwrap(),
    ));
    assert_ne!(
        projection.turns().pop().unwrap().segments[0].live.clone(),
        Some(TranscriptLive::ToolCalls)
    );
}
