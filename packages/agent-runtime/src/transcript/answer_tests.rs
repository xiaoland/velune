use super::*;

#[test]
fn multiple_explicit_answers_remain_in_chronological_order() {
    let messages: Vec<Message> = serde_json::from_value(serde_json::json!([
        {"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"hello"}]},
        {"id":"comment","role":"assistant","phase":"commentary","completed":true,"blocks":[{"kind":"text","text":"checking"}]},
        {"id":"first","role":"assistant","phase":"finalAnswer","completed":true,"blocks":[{"kind":"text","text":"first answer"}]},
        {"id":"second-comment","role":"assistant","phase":"commentary","completed":true,"blocks":[{"kind":"text","text":"checking again"}]},
        {"id":"second","role":"assistant","phase":"finalAnswer","completed":true,"blocks":[{"kind":"text","text":"second answer"}]},
        {"id":"interrupted","role":"assistant","phase":"commentary","completed":false,"blocks":[{"kind":"text","text":"partial work"}]}
    ])).unwrap();
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent::Replace {
        messages: &messages,
        executions: &Executions::default(),
    });
    let visible: Vec<_> = projection
        .items()
        .into_iter()
        .filter_map(|item| match item {
            TranscriptItem::Message { message_id, .. } => Some(message_id),
            _ => None,
        })
        .collect();
    assert_eq!(visible, ["user", "first", "second"]);
}

#[test]
fn an_interrupted_unlabelled_tail_keeps_earlier_formal_answers() {
    let messages: Vec<Message> = serde_json::from_value(serde_json::json!([
        {"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"hello"}]},
        {"id":"first","role":"assistant","phase":"finalAnswer","completed":true,"blocks":[{"kind":"text","text":"first answer"}]},
        {"id":"reason","role":"assistant","completed":true,"blocks":[{"kind":"reasoning","text":"work"}]},
        {"id":"tail","role":"assistant","phase":"pending","completed":false,"blocks":[{"kind":"text","text":"partial answer"}]}
    ])).unwrap();
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent::Replace {
        messages: &messages,
        executions: &Executions::default(),
    });
    projection.apply(TranscriptEvent::ExecutionState(RunState::Running));
    let running = projection.turns();
    assert_eq!(running[0].segments.len(), 2);
    assert!(running[0].segments[1].reply.is_none());
    let work_id = running[0].segments[1].id.clone();
    projection.apply(TranscriptEvent::ExecutionState(RunState::Idle));
    let settled = projection.turns();
    assert_eq!(settled[0].segments[1].id, work_id);
    assert_eq!(settled[0].last_reply().unwrap().message_id, "tail");
    assert_eq!(
        settled[0].segments[0].reply.as_ref().unwrap().message_id,
        "first"
    );
}

#[test]
fn retained_boundary_uses_the_last_formal_answer_of_the_sealed_turn() {
    let messages: Vec<Message> = serde_json::from_value(serde_json::json!([
        {"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"hello"}]},
        {"id":"first","role":"assistant","phase":"finalAnswer","completed":true,"blocks":[{"kind":"text","text":"first answer"}]},
        {"id":"work","role":"assistant","phase":"commentary","completed":true,"blocks":[{"kind":"text","text":"checking"}]},
        {"id":"second","role":"assistant","phase":"finalAnswer","completed":true,"blocks":[{"kind":"text","text":"second answer"}]},
        {"id":"later","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"later"}]}
    ])).unwrap();
    let mut projection = TranscriptProjection::default();
    projection.retain_reply_boundaries(&["second".into()]);
    projection.apply(TranscriptEvent::Replace {
        messages: &messages,
        executions: &Executions::default(),
    });
    let turns = projection.turns();
    assert_eq!(turns[0].segments.len(), 2);
    assert_eq!(
        turns[0].segments[0].reply.as_ref().unwrap().message_id,
        "first"
    );
    assert_eq!(turns[0].last_reply().unwrap().message_id, "second");
    assert_eq!(turns[0].segments[1].work_message_ids, ["work"]);
}
