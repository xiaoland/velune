use super::*;

#[test]
fn digest_covers_tool_state_message_order_and_input_free_turns() {
    let mut tool = Message {
        id: "tool-result".into(),
        completed: true,
        role: MessageRole::Tool,
        timestamp_unix_ms: None,
        timestamp_is_observed: false,
        blocks: vec![MessageBlock::Tool {
            tool_id: Some("tool".into()),
            title: "Synthetic tool".into(),
            state: ToolState::Completed,
            interrupted: false,
            activity: None,
            output: Some("result".into()),
            conversation_id: None,
        }],
        turn_settings: None,
        turn_usage: None,
        branch_point: None,
        agent_source: None,
        phase: None,
        delivery: Default::default(),
    };
    let mut user = tool.clone();
    user.id = "user".into();
    user.role = MessageRole::User;
    user.blocks = vec![MessageBlock::Text {
        text: "input".into(),
    }];
    let executions = Executions::default();
    let turns = [("turn-1".into(), Some(TurnOutcome::Cancelled))];
    let digest = |messages: &[Message], turns: &[(String, Option<TurnOutcome>)]| {
        restart_resume_digest(Some("/workspace"), messages, &executions, turns).unwrap()
    };
    let baseline = digest(&[user.clone(), tool.clone()], &turns);
    assert_ne!(baseline, digest(&[tool.clone(), user.clone()], &turns));
    let mut note = tool.clone();
    note.phase = Some(ReplyPhase::Commentary);
    assert_ne!(baseline, digest(&[user.clone(), note], &turns));
    let mut input = user.clone();
    input.agent_source = Some(AgentMessageSource {
        author: "/root/worker".into(),
        recipient: "/root".into(),
    });
    assert_ne!(baseline, digest(&[input, tool.clone()], &turns));
    assert_ne!(
        baseline,
        digest(
            &[user.clone(), tool.clone()],
            &[
                turns[0].clone(),
                ("input-free-turn".into(), Some(TurnOutcome::Cancelled)),
            ]
        )
    );
    let MessageBlock::Tool { state, .. } = &mut tool.blocks[0] else {
        unreachable!()
    };
    *state = ToolState::Failed;
    assert_ne!(baseline, digest(&[user, tool], &turns));
}
