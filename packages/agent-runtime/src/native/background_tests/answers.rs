use super::*;
use crate::conversation::ReplyPhase;
use crate::transcript::{TranscriptEvent, TranscriptProjection};

fn visible_replies(projection: &TranscriptProjection) -> Vec<String> {
    projection
        .turns()
        .iter()
        .flat_map(|turn| &turn.segments)
        .filter_map(|segment| segment.reply.as_ref().map(|reply| reply.message_id.clone()))
        .collect()
}

#[test]
fn claude_answer_phases_follow_the_complete_native_response_live_and_cold() {
    let mut f = Fixture::new();
    let native_id = "00000000-0000-4000-8000-000000000007";
    f.session.native_id = Some(native_id.into());
    let projects = f.root.join("projects");
    std::fs::create_dir(&projects).unwrap();
    let user = json!({"type":"user","uuid":"u","parentUuid":null,"message":{"content":"question"}});
    f.session
        .snapshot
        .as_mut()
        .unwrap()
        .executions
        .begin(ExecutionKind::UserTurn, false);
    f.session.message(serde_json::from_value(json!({"id":"u","role":"user","completed":true,"blocks":[{"kind":"text","text":"question"}]})).unwrap());
    let mut records = vec![user];
    let mut projection = TranscriptProjection::default();
    let refresh = |projection: &mut TranscriptProjection, f: &Fixture| {
        projection.apply(TranscriptEvent::ReplaceSnapshot(
            f.session.snapshot.as_ref().unwrap(),
        ));
        projection.apply(TranscriptEvent::ExecutionState(RunState::Running));
    };
    f.event(
        json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"first"}}}),
    );
    f.event(json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"first answer"}}}));
    refresh(&mut projection, &f);
    assert!(visible_replies(&projection).is_empty());
    assert!(projection.turns()[0].segments[0].work_steps.is_empty());
    f.event(json!({"type":"stream_event","event":{"type":"message_delta","delta":{"stop_reason":"end_turn"}}}));
    refresh(&mut projection, &f);
    assert_eq!(visible_replies(&projection), ["first"]);
    for record in [
        json!({"type":"assistant","uuid":"first","parentUuid":"u","message":{"id":"first","model":"fixture","stop_reason":"end_turn","content":[{"type":"text","text":"first answer"}]}}),
        json!({"type":"user","uuid":"notice","parentUuid":"first","origin":{"kind":"task-notification"},"message":{"content":"<task-notification><task-id>job</task-id><status>completed</status><summary>done</summary></task-notification>"}}),
        json!({"type":"assistant","uuid":"progress","parentUuid":"notice","message":{"id":"progress","model":"fixture","stop_reason":"stop_sequence","content":[{"type":"text","text":"checking"}]}}),
        json!({"type":"assistant","uuid":"tool","parentUuid":"progress","message":{"id":"progress","model":"fixture","stop_reason":"stop_sequence","content":[{"type":"tool_use","id":"call","name":"Read","input":{"path":"fixture"}}]}}),
        json!({"type":"assistant","uuid":"second-thinking","parentUuid":"tool","message":{"id":"second","model":"fixture","stop_reason":null,"content":[{"type":"thinking","thinking":"thinking"}]}}),
        json!({"type":"assistant","uuid":"second","parentUuid":"second-thinking","message":{"id":"second","model":"fixture","stop_reason":"end_turn","content":[{"type":"text","text":"second answer"}]}}),
    ] {
        // The detached journal preserves each UUID; the SDK path groups by API ID.
        f.event(record.clone());
        refresh(&mut projection, &f);
        if record["uuid"] == "progress" || record["uuid"] == "tool" {
            assert_eq!(visible_replies(&projection), ["first"]);
        }
        records.push(record);
    }
    f.event(
        json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"next"}}}),
    );
    refresh(&mut projection, &f);
    assert_eq!(visible_replies(&projection), ["first", "second"]);
    let live = projection.turns();
    assert_eq!(live[0].segments.len(), 2);
    assert!(
        live[0].segments[1]
            .work_message_ids
            .contains(&"notice".into())
    );
    assert_eq!(
        f.session
            .snapshot
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .find(|m| m.id == "progress")
            .unwrap()
            .phase,
        Some(ReplyPhase::Commentary)
    );
    std::fs::write(
        projects.join(format!("{native_id}.jsonl")),
        records.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
    let history = crate::history::read(
        &crate::history::HistoryConfig {
            kind: crate::version::RuntimeKind::ClaudeCode,
            execution: f.session.config.execution.clone(),
            environment_settings: Default::default(),
            os_home: Some(f.root.to_path_buf()),
            binary: f.session.config.binary.clone(),
            node_binary: PathBuf::new(),
            resources_directory: f.root.to_path_buf(),
            root: projects,
            home: f.root.to_path_buf(),
        },
        "runtime",
        native_id,
    )
    .unwrap();
    let mut cold = TranscriptProjection::default();
    cold.apply(TranscriptEvent::Replace {
        messages: &history.messages,
        executions: &history.executions,
    });
    assert_eq!(visible_replies(&cold), ["first", "second"]);
    let turn = &cold.turns()[0];
    assert_eq!(turn.segments.len(), 2);
    assert!(turn.segments[1].work_message_ids.contains(&"notice".into()));
    assert!(
        turn.segments[1]
            .work_message_ids
            .contains(&"progress".into())
    );
    assert!(turn.segments[1].work_message_ids.contains(&"tool".into()));
}
