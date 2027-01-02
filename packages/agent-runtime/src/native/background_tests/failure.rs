use super::*;

#[test]
fn claude_safety_refusal_survives_success_result_and_native_idle() {
    let mut f = Fixture::new();
    f.session.turn_id = Some("turn".into());
    f.event(
        json!({"type":"user","isSynthetic":true,"refused_message_id":"msg_refused",
        "message":{"content":"Synthetic reason: response stopped by safety classifier"}}),
    );
    f.event(json!({"type":"result","subtype":"success","is_error":false,"result":""}));
    assert_eq!(
        f.session.claude.result.as_ref().unwrap().0,
        TurnOutcome::Failed
    );
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    let snapshot = f.session.snapshot.as_ref().unwrap();
    assert_eq!(snapshot.run_state, RunState::Failed);
    assert!(
        snapshot
            .messages
            .iter()
            .flat_map(|m| &m.blocks)
            .any(|b| matches!(b, MessageBlock::RuntimeFailure {detail: text, ..} if text.contains("Synthetic reason")))
    );
    assert!(
        snapshot
            .messages
            .iter()
            .all(|m| m.role != MessageRole::User)
    );
}

#[test]
fn claude_result_refusal_cannot_be_reported_as_success_or_retry() {
    let mut f = Fixture::new();
    f.session.turn_id = Some("turn".into());
    f.event(json!({"type":"result","subtype":"success","is_error":false,"stop_reason":"refusal","result":""}));
    assert_eq!(
        f.session.claude.result.as_ref().unwrap().0,
        TurnOutcome::Failed
    );
    assert!(
        f.session
            .snapshot
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .flat_map(|m| &m.blocks)
            .any(|b| matches!(b, MessageBlock::RuntimeFailure {detail: text, ..} if text.contains("refusal")))
    );
}

#[test]
fn claude_native_safe_answer_can_recover_after_a_refused_response() {
    let mut f = Fixture::new();
    f.session.turn_id = Some("turn".into());
    f.event(json!({"type":"user","isSynthetic":true,"refused_message_id":"msg_refused","message":{"content":"safety stop"}}));
    f.event(json!({"type":"assistant","message":{"id":"safe-answer","stop_reason":"end_turn","content":[{"type":"text","text":"safe answer"}]}}));
    f.event(json!({"type":"result","subtype":"success","is_error":false,"stop_reason":"end_turn","result":"safe answer"}));
    assert_eq!(
        f.session.claude.result.as_ref().unwrap().0,
        TurnOutcome::Completed
    );
}

#[test]
fn claude_safety_marker_then_native_idle_needs_no_success_result() {
    let mut f = Fixture::new();
    f.session.turn_id = Some("turn".into());
    f.event(json!({"type":"user","isSynthetic":true,"refused_message_id":"msg_refused","message":{"content":"safety stop"}}));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    assert_eq!(
        f.session.snapshot.as_ref().unwrap().run_state,
        RunState::Failed
    );
}

#[test]
fn claude_api_failure_preserves_reason_and_settles_on_native_idle() {
    for marker in ["isApiErrorMessage", "is_api_error_message"] {
        let mut f = Fixture::new();
        f.session.turn_id = Some("turn".into());
        let mut error = json!({"type":"assistant","error":"authentication_failed",
            "message":{"id":"failure","stop_reason":"stop_sequence",
                "content":[{"type":"text","text":"Login expired · Please run /login"}]}});
        error[marker] = json!(true);
        f.event(error.clone());
        f.event(error);
        f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
        let snapshot = f.session.snapshot.as_ref().unwrap();
        assert_eq!(snapshot.run_state, RunState::Failed);
        assert_eq!(
            snapshot.messages.last().unwrap().blocks,
            vec![MessageBlock::RuntimeFailure {
                failure: RuntimeFailureKind::Unauthorized,
                detail:
                    "Login expired · Please run /login\nClaude Code 错误类型：authentication_failed"
                        .into(),
                retry: None,
            }]
        );
    }
}

#[test]
fn claude_api_failure_marker_without_detail_is_not_a_success() {
    let mut f = Fixture::new();
    f.session.turn_id = Some("turn".into());
    f.event(json!({"type":"assistant","isApiErrorMessage":true,
        "message":{"id":"failure","stop_reason":"stop_sequence","content":[]}}));
    f.event(json!({"type":"result","subtype":"success","is_error":false}));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    let snapshot = f.session.snapshot.as_ref().unwrap();
    assert_eq!(snapshot.run_state, RunState::Failed);
    assert!(snapshot.messages.iter().flat_map(|m| &m.blocks).any(|b| matches!(b,
        MessageBlock::RuntimeFailure {detail: text, ..} if text == "Claude Code 执行失败（上游未提供错误详情）。")));
}

#[test]
fn claude_api_failure_can_recover_only_after_a_successful_assistant_response() {
    let mut f = Fixture::new();
    f.session.turn_id = Some("turn".into());
    f.event(json!({"type":"assistant","error":"authentication_failed",
        "message":{"id":"failure","stop_reason":"stop_sequence","content":[]}}));
    f.event(
        json!({"type":"assistant","message":{"id":"answer","stop_reason":"end_turn",
        "content":[{"type":"text","text":"recovered answer"}]}}),
    );
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    let snapshot = f.session.snapshot.as_ref().unwrap();
    assert_eq!(snapshot.run_state, RunState::Idle);
    assert!(
        snapshot
            .messages
            .iter()
            .flat_map(|message| &message.blocks)
            .any(|block| matches!(
                block,
                MessageBlock::RuntimeFailure {
                    retry: Some(RuntimeRetry::Recovered),
                    ..
                }
            ))
    );
}

#[test]
fn claude_api_failure_after_model_progress_is_a_new_occurrence() {
    let mut f = Fixture::new();
    f.session.turn_id = Some("turn".into());
    let failure = |detail| {
        json!({"type":"assistant","isApiErrorMessage":true,
        "message":{"model":"<synthetic>","content":detail}})
    };
    f.event(failure("first failure"));
    f.event(
        json!({"type":"assistant","message":{"id":"progress","model":"claude-fixture",
        "content":[{"type":"thinking","thinking":"progress beyond the failure"}]}}),
    );
    f.event(failure("new failure"));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    let view = f.session.snapshot().unwrap();
    assert_eq!(view.run_state, RunState::Failed);
    let failures: Vec<_> = view
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| match block {
            MessageBlock::RuntimeFailure { detail, retry, .. } => {
                Some((detail.as_str(), retry.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        failures,
        [
            ("first failure", Some(RuntimeRetry::Recovered)),
            ("new failure", None),
        ]
    );
}

#[test]
fn claude_resume_recovers_limit_on_model_progress_in_live_and_cold_transcripts() {
    use crate::transcript::{TranscriptEvent, TranscriptProjection};

    const RATE_LIMIT: &str = "You've hit your 5-hour limit";
    let failure = json!({"type":"assistant","uuid":"limit","parentUuid":"u","isApiErrorMessage":true,
        "message":{"id":"limit","model":"<synthetic>","stop_reason":"stop_sequence","content":RATE_LIMIT}});
    let synthetic = json!({"type":"assistant","uuid":"synthetic","parentUuid":"limit","isSynthetic":true,
        "message":{"id":"synthetic","model":"<synthetic>","stop_reason":"end_turn","content":"Local status"}});
    let progress = json!({"type":"assistant","uuid":"progress","parentUuid":"synthetic",
    "message":{"id":"progress","model":"claude-fixture","stop_reason":"tool_use","content":[
        {"type":"thinking","thinking":"Resumed reasoning"},{"type":"tool_use","id":"tool","name":"Read"}
    ]}});
    let answer = json!({"type":"assistant","uuid":"answer","parentUuid":"progress",
        "message":{"id":"answer","model":"claude-fixture","stop_reason":"end_turn","content":"Final answer"}});
    let interrupted = json!({"type":"user","uuid":"interruption","parentUuid":"progress","promptId":"prompt",
        "message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}});

    let check = |messages: &[Message], executions: &Executions, outcome, recovered| {
        let error = messages
            .iter()
            .find(|message| {
                message.blocks.iter().any(|block|
            matches!(block, MessageBlock::RuntimeFailure { detail, .. } if detail == RATE_LIMIT)
        )
            })
            .expect("the historical rate limit remains available");
        assert!(
            matches!(error.blocks.as_slice(), [MessageBlock::RuntimeFailure {retry, ..}]
            if *retry == recovered)
        );
        let mut projection = TranscriptProjection::default();
        projection.apply(TranscriptEvent::Replace {
            messages,
            executions,
        });
        let turns = projection.turns();
        assert_eq!(turns.len(), 1);
        let turn = &turns[0];
        assert_eq!(turn.outcome, outcome);
        assert!(turn.segments[0].work_message_ids.contains(&error.id));
        assert!(!projection.items().iter().any(|item| matches!(item,
            TranscriptItem::Message { message_id, .. } if message_id == &error.id)));
        if recovered.is_some() {
            assert!(
                turn.segments[0]
                    .work_message_ids
                    .iter()
                    .any(|id| id == "progress")
            );
            assert_eq!(
                turn.last_reply().map(|reply| reply.message_id.as_str()),
                (outcome == Some(TurnOutcome::Completed)).then_some("answer")
            );
        }
    };

    for (last, outcome) in [
        (interrupted.clone(), TurnOutcome::Cancelled),
        (answer.clone(), TurnOutcome::Completed),
    ] {
        let mut f = Fixture::new();
        f.session.settle(RunState::Idle);
        f.session
            .claude_replay_user_input("u", &json!("original question"), None);
        f.event(failure.clone());
        f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
        let view = f.session.snapshot().unwrap();
        check(
            &view.messages,
            &view.executions,
            Some(TurnOutcome::Failed),
            None,
        );

        f.session.resume(None, None).unwrap();
        f.event(synthetic.clone());
        let view = f.session.snapshot().unwrap();
        assert_eq!(view.executions.records.len(), 1);
        check(&view.messages, &view.executions, None, None);
        f.event(
            json!({"type":"stream_event","event":{"type":"message_start",
            "message":{"id":"progress","model":"claude-fixture"}}}),
        );
        f.event(
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,
            "delta":{"type":"thinking_delta","thinking":"Resumed reasoning"}}}),
        );
        let view = f.session.snapshot().unwrap();
        check(
            &view.messages,
            &view.executions,
            None,
            Some(RuntimeRetry::Recovered),
        );
        assert_eq!(view.run_state, RunState::Running);
        f.event(progress.clone());
        let result = if outcome == TurnOutcome::Completed {
            f.event(answer.clone());
            json!({"type":"result","subtype":"success","is_error":false})
        } else {
            json!({"type":"result","subtype":"error_during_execution","is_error":true,"terminal_reason":"aborted_tools"})
        };
        f.event(result);
        f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
        let view = f.session.snapshot().unwrap();
        check(
            &view.messages,
            &view.executions,
            Some(outcome),
            Some(RuntimeRetry::Recovered),
        );

        let native_id = "00000000-0000-4000-8000-000000000004";
        let projects = f.root.join("projects");
        std::fs::create_dir(&projects).unwrap();
        let path = projects.join(format!("{native_id}.jsonl"));
        let config = crate::history::HistoryConfig {
            kind: crate::version::RuntimeKind::ClaudeCode,
            execution: f.session.config.execution.clone(),
            environment_settings: f.session.config.environment_settings.clone(),
            os_home: Some(f.root.to_path_buf()),
            binary: f.session.config.binary.clone(),
            node_binary: PathBuf::new(),
            resources_directory: f.root.to_path_buf(),
            root: projects,
            home: f.root.to_path_buf(),
        };
        let records = [
            json!({"type":"user","uuid":"u","promptId":"prompt","message":{"content":"original question"}}),
            failure.clone(),
            synthetic.clone(),
            progress.clone(),
            last,
        ];
        for (count, expected, recovered) in [
            (3, Some(TurnOutcome::Failed), None),
            (4, None, Some(RuntimeRetry::Recovered)),
            (5, Some(outcome), Some(RuntimeRetry::Recovered)),
        ] {
            std::fs::write(
                &path,
                records[..count]
                    .iter()
                    .map(|r| format!("{r}\n"))
                    .collect::<String>(),
            )
            .unwrap();
            let history = crate::history::read(&config, "runtime", native_id).unwrap();
            check(&history.messages, &history.executions, expected, recovered);
        }
    }
}

#[test]
fn claude_api_failure_cold_history_deserializes_and_stays_in_failed_work() {
    use crate::transcript::{TranscriptEvent, TranscriptProjection};
    let f = Fixture::new();
    let native_id = "00000000-0000-4000-8000-000000000003";
    let projects = f.root.join("projects");
    std::fs::create_dir(&projects).unwrap();
    let records = [
        json!({"type":"user","uuid":"u","parentUuid":null,"message":{"content":"question"}}),
        json!({"type":"assistant","uuid":"a","parentUuid":"u","message":{"content":"answer","stop_reason":"end_turn"}}),
        json!({"type":"user","uuid":"notification","parentUuid":"a","origin":{"kind":"task-notification"},"promptSource":"system","message":{"content":"<task-notification><task-id>job</task-id><status>completed</status><summary>done</summary></task-notification>"}}),
        json!({"type":"assistant","uuid":"error","parentUuid":"notification","isApiErrorMessage":true,"error":"authentication_failed","message":{"stop_reason":"stop_sequence","content":[{"type":"text","text":"Login expired · Please run /login"}]}}),
        json!({"type":"system","uuid":"duration","parentUuid":"error","subtype":"turn_duration","durationMs":2356}),
    ];
    std::fs::write(
        projects.join(format!("{native_id}.jsonl")),
        records.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
    let history = crate::history::read(
        &crate::history::HistoryConfig {
            kind: crate::version::RuntimeKind::ClaudeCode,
            execution: f.session.config.execution.clone(),
            environment_settings: f.session.config.environment_settings.clone(),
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
    let error = history.messages.last().unwrap();
    assert_eq!(error.role, MessageRole::System);
    assert_eq!(
        error.blocks,
        vec![MessageBlock::RuntimeFailure {
            failure: RuntimeFailureKind::Unauthorized,
            detail:
                "Login expired · Please run /login\nClaude Code 错误类型：authentication_failed"
                    .into(),
            retry: None,
        }]
    );
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent::Replace {
        messages: &history.messages,
        executions: &history.executions,
    });
    let turns = projection.turns();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].outcome, Some(TurnOutcome::Failed));
    assert_eq!(turns[0].segments.len(), 2);
    assert_eq!(turns[0].segments[0].reply.as_ref().unwrap().message_id, "a");
    assert!(
        turns[0].segments[1]
            .work_message_ids
            .contains(&"error".to_owned())
    );
}

#[test]
fn claude_settlement_replay_and_cold_history_use_the_same_response_usage() {
    let mut f = Fixture::new();
    let native_id = "00000000-0000-4000-8000-000000000004";
    f.session.settle(RunState::Idle);
    f.session
        .replace_snapshot(native_id, Some(f.root.path()), "runtime", vec![]);
    f.session.send(&composed_input()).unwrap();
    let prompt_id = f.session.snapshot().unwrap().messages[0].id.clone();

    let projects = f.root.dir("projects");
    let journal = projects.join(format!("{native_id}.jsonl"));
    let records = [
        json!({"type":"user","uuid":prompt_id,"parentUuid":null,"message":{"content":"composed prompt"}}),
        json!({"type":"assistant","uuid":"first-part","parentUuid":prompt_id,"message":{
            "id":"reply-1","model":"synthetic-model","content":"first part","usage":{
                "input_tokens":10,"output_tokens":1,"cache_read_input_tokens":100,"cache_creation_input_tokens":0}}}),
        json!({"type":"assistant","uuid":"first-full","parentUuid":"first-part","message":{
            "id":"reply-1","model":"synthetic-model","content":"first reply","usage":{
                "input_tokens":10,"output_tokens":8,"cache_read_input_tokens":100,"cache_creation_input_tokens":0}}}),
        json!({"type":"assistant","uuid":"second-full","parentUuid":"first-full","message":{
            "id":"reply-2","model":"synthetic-model","content":"second reply","stop_reason":"end_turn","usage":{
                "input_tokens":14,"output_tokens":7,"cache_creation_input_tokens":0}}}),
    ];
    std::fs::write(
        journal,
        records.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
    f.event(json!({"type":"result","subtype":"success","user_message_uuid":prompt_id,"usage":{
        "input_tokens":24,"output_tokens":15,"cache_read_input_tokens":100,"cache_creation_input_tokens":0}}));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));

    super::super::compaction_tests::wait_for_turn_usage(&mut f.session);
    let usage = f.session.snapshot().unwrap().messages[0]
        .turn_usage
        .clone()
        .unwrap();
    assert_eq!(usage.output_tokens, Some(15));
    assert_eq!(usage.input_tokens, None);
    assert_eq!(usage.cache_read_tokens, None);
    assert_eq!(usage.cache_write_tokens, Some(0));
    let cold =
        crate::history::read(&f.session.history_configuration(), "runtime", native_id).unwrap();
    assert_eq!(cold.messages[0].turn_usage.as_ref(), Some(&usage));

    f.session.replace_snapshot(
        native_id,
        Some(f.root.path()),
        "runtime",
        cold.messages.clone(),
    );
    f.session.detached.replaying = true;
    f.session
        .claude_detached_input(
            json!({"type":"user","uuid":prompt_id,"session_id":native_id,
        "message":{"content":[{"type":"text","text":"composed prompt"}]}}),
        )
        .unwrap();
    f.event(json!({"type":"result","subtype":"success","user_message_uuid":prompt_id}));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    f.session.detached.replaying = false;
    assert!(!f.session.turn_running());
    assert_eq!(
        f.session.snapshot().unwrap().messages[0]
            .turn_usage
            .as_ref(),
        Some(&usage)
    );
}
