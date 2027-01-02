use super::*;

#[cfg(unix)]
#[test]
fn read_state_notification_after_history_write_confirms_the_current_native_receipt() {
    use std::os::unix::fs::PermissionsExt;
    let root = velune_test_support::TempRoot::new("codex-read-state-notification");
    let binary = root.join("codex");
    std::fs::write(
        &binary,
        include_str!("../../../../test-support/fixtures/codex/read_state_rpc.py"),
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut session = NativeSession::connect(NativeConfig {
        execution: crate::execution::ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: Some(root.to_path_buf()),
        kind: NativeKind::Codex166,
        binary,
        node_binary: None,
        agent_dir: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
        projection_directory: root.to_path_buf(),
        gateway: None,
        auto_compaction: None,
        mcp_servers: vec![],
        session_agents: vec![],
        session_resources: Default::default(),
    })
    .unwrap();
    session.replace_snapshot("thread-0", Some(root.path()), "synthetic", vec![]);
    // Present a notification queued before another connection committed the read state.
    std::fs::write(
        root.join("synthetic-read-state.json"),
        r#"{"thread-0":[1,false]}"#,
    )
    .unwrap();
    session.set_read_state(Retained::from_parts(
        NativeReadState {
            conversation_id: "synthetic:thread-0".into(),
            revision: "0001".into(),
            unread: false,
        },
        DataRetention::default(),
    ));
    session.codex_handle_record(json!({"method":"thread/readState/changed", "params":{
        "threadId":"thread-0", "readState":{"revision":"0000","firstUnread":{"type":"threadStart"}}
    }})).unwrap();
    let snapshot = session.snapshot().unwrap();
    assert_eq!(
        snapshot
            .conversation
            .native_read_state
            .as_ref()
            .unwrap()
            .revision,
        "0001"
    );
    assert!(
        !snapshot
            .conversation
            .native_read_state
            .as_ref()
            .unwrap()
            .unread
    );
}

#[cfg(unix)]
#[test]
fn fork_rejection_is_distinct_from_unknown_or_already_created_results() {
    use std::os::unix::fs::PermissionsExt;
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!(
        "velune-fork-result-{:x}",
        u64::from_le_bytes(nonce)
    ));
    std::fs::create_dir(&root).unwrap();
    let binary = root.join("codex");
    std::fs::write(&binary, r#"#!/usr/bin/python3
import json, pathlib, sys
root = pathlib.Path(__file__).parent
if '--version' in sys.argv:
    print('codex-cli 0.166.0')
    sys.exit(0)
for line in sys.stdin:
    request = json.loads(line)
    if 'id' not in request:
        continue
    method = request['method']
    with (root / 'calls').open('a') as log:
        log.write(method + '\t' + request.get('params', {}).get('threadId', '') + '\n')
    response = {'jsonrpc':'2.0','id':request['id'],'result':{}}
    if method == 'thread/fork':
        mode = (root / 'mode').read_text()
        if mode.startswith('rejected'):
            response = {'jsonrpc':'2.0','id':request['id'],'error':{'code':int(mode.split(':')[1]),'message':'fork unsupported'}}
        elif mode == 'created':
            response['result'] = {'thread':{'id':'copy'}}
    elif method == 'thread/resume':
        response = {'jsonrpc':'2.0','id':request['id'],'error':{'code':-1,'message':'cannot open copy'}}
    print(json.dumps(response), flush=True)
"#).unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    for (mode, code) in [
        ("rejected:-32600", "fork_rejected"),
        ("rejected:-32601", "fork_rejected"),
        ("rejected:-32602", "fork_rejected"),
        ("rejected:-32000", "fork_outcome_unknown"),
        ("unknown", "fork_outcome_unknown"),
        ("created", "fork_created"),
    ] {
        std::fs::write(root.join("mode"), mode).unwrap();
        let mut session = NativeSession::connect(NativeConfig {
            execution: crate::execution::ExecutionTarget::Local,
            environment_settings: Default::default(),
            os_home: Some(root.clone()),
            kind: NativeKind::Codex166,
            binary: binary.clone(),
            node_binary: None,
            agent_dir: root.clone(),
            resources_directory: root.clone(),
            projection_directory: root.clone(),
            gateway: None,
            auto_compaction: None,
            mcp_servers: Vec::new(),
            session_agents: Vec::new(),
            session_resources: Default::default(),
        })
        .unwrap();
        let error = session
            .fork_codex_from("source", Some(&root), "codex", "turn")
            .unwrap_err();
        assert_eq!(error.code(), code, "{mode}: {error}");
        session.shutdown().unwrap();
    }
    let calls = std::fs::read_to_string(root.join("calls")).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|method| method.starts_with("thread/fork\t"))
            .count(),
        6
    );
    assert!(!calls.contains("turn/start") && !calls.contains("thread/revert"));
    assert!(
        !calls.contains("thread/resume\tsource"),
        "fork must not acquire the source writer"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn error_projection_preserves_details_and_distinguishes_retry() {
    let error = json!({"message":"Selected model is at capacity. Please try a different model.",
            "codexErrorInfo":"serverOverloaded","additionalDetails":"synthetic request detail"});
    let retry = project_error("turn", &error, true, None).unwrap();
    let failed = project_turn_error(&json!({"id":"turn","status":"failed",
            "error":error,"completedAt":123}))
    .unwrap()
    .unwrap();
    assert_eq!(retry.id, failed.id);
    assert!(retry.completed);
    assert!(failed.completed);
    assert_eq!(failed.timestamp_unix_ms, Some(123_000));
    let MessageBlock::RuntimeFailure {
        detail: text,
        failure: RuntimeFailureKind::ServerOverloaded,
        ..
    } = &failed.blocks[0]
    else {
        panic!()
    };
    assert_eq!(
        text,
        "Selected model is at capacity. Please try a different model.\nsynthetic request detail\nCodex 错误类型：serverOverloaded"
    );
    let MessageBlock::RuntimeFailure {
        detail: text,
        retry: Some(RuntimeRetry::Native),
        ..
    } = &retry.blocks[0]
    else {
        panic!()
    };
    assert!(text.ends_with("Codex 正在自动重试。"));
    assert!(project_error("turn", &json!({"message":42}), false, None).is_err());
}

#[test]
fn error_projection_redacts_credentials_without_erasing_the_upstream_reason() {
    let error = json!({
        "message":"daily quota exhausted",
        "codexErrorInfo":"usageLimitExceeded",
        "additionalDetails":"Authorization: Bearer codex-secret"
    });
    let message = project_error("turn", &error, false, None).unwrap();
    let MessageBlock::RuntimeFailure {
        failure, detail, ..
    } = &message.blocks[0]
    else {
        panic!()
    };
    assert_eq!(*failure, RuntimeFailureKind::QuotaExceeded);
    assert!(detail.contains("daily quota exhausted"), "{detail}");
    assert!(
        detail.contains("Authorization: Bearer [redacted]"),
        "{detail}"
    );
    assert!(!detail.contains("codex-secret"), "{detail}");
}

#[test]
fn error_projection_classifies_account_and_request_failures_with_self_explaining_detail() {
    let cases = [
        (
            json!("unauthorized"),
            RuntimeFailureKind::Unauthorized,
            "重新登录",
        ),
        (
            json!({"httpConnectionFailed":{"httpStatusCode":401}}),
            RuntimeFailureKind::Unauthorized,
            "重新登录",
        ),
        (
            json!("usageLimitExceeded"),
            RuntimeFailureKind::QuotaExceeded,
            "额度",
        ),
        (
            json!("modelNotFound"),
            RuntimeFailureKind::ModelUnavailable,
            "换一个模型",
        ),
        (
            json!({"httpConnectionFailed":{"httpStatusCode":404}}),
            RuntimeFailureKind::ModelUnavailable,
            "换一个模型",
        ),
        (
            json!("contextWindowExceeded"),
            RuntimeFailureKind::InputTooLarge,
            "压缩上下文",
        ),
    ];
    for (info, kind, hint) in cases {
        let error = json!({"message":"native text","codexErrorInfo":info});
        let message = project_error("turn", &error, false, None).unwrap();
        let MessageBlock::RuntimeFailure {
            failure, detail, ..
        } = &message.blocks[0]
        else {
            panic!()
        };
        assert_eq!(*failure, kind, "{info}");
        assert!(detail.contains(hint), "{info}: {detail}");
    }
    // 反例：普通内部错误仍是 Other，且不追加行动提示。
    let other = project_error(
        "turn",
        &json!({"message":"boom","codexErrorInfo":"internalServerError"}),
        false,
        None,
    )
    .unwrap();
    let MessageBlock::RuntimeFailure {
        failure, detail, ..
    } = &other.blocks[0]
    else {
        panic!()
    };
    assert_eq!(*failure, RuntimeFailureKind::Other);
    assert!(!detail.contains("请"));
    // message 字段缺失不使整条记录失败。
    assert!(
        project_error(
            "turn",
            &json!({"codexErrorInfo":"unauthorized"}),
            false,
            None
        )
        .is_ok()
    );
}

#[test]
fn turn_outcome_treats_unknown_status_as_failure_but_not_in_progress() {
    assert_eq!(
        turn_outcome(Some("somethingNew")),
        Some(TurnOutcome::Failed)
    );
    assert_eq!(turn_outcome(Some("inProgress")), None);
    assert_eq!(
        turn_outcome(Some("interrupted")),
        Some(TurnOutcome::Cancelled)
    );
}
