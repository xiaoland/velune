use super::*;
#[test]
fn returned_claude_input_goes_to_the_queue_head_with_its_attachments_and_pauses_it() {
    let request = |text: &str, attachments: Vec<String>| TurnRequest {
        question_id: None,
        submission_id: None,
        cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
        source_runtime_id: "claude".into(),
        conversation_id: "claude:one".into(),
        runtime_id: "claude".into(),
        selection: None,
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: text.into(),
            attachments,
            effort: Some("high".into()),
            permission_mode: Some("plan".into()),
        },
    };
    let mut queue = SendQueue::default();
    queue.return_to_front(request("already waiting", vec![]), None);
    queue.return_to_front(request("returned", vec!["/tmp/shot.png".into()]), None);
    let head = &queue.turns[0];
    assert_eq!(head.request.turn.text, "returned");
    assert_eq!(head.request.turn.attachments, ["/tmp/shot.png"]);
    assert_eq!(head.request.turn.effort.as_deref(), Some("high"));
    assert_eq!(queue.turns[1].request.turn.text, "already waiting");
    queue.pause_after_stop();
    assert!(queue.paused.is_some());
}
