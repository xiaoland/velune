use super::window_read::LoadedWindowRead;
use super::*;
use crate::local::browsing::summary_diagnostics;
use velune_application_api::{ExecutableFailure, ExecutableField, HarnessExecutableHealth};
use velune_test_support::TempRoot;

#[cfg(unix)]
fn codex_history_problem(
    version: &str,
) -> (crate::HistoryFailure, String, HarnessExecutableHealth) {
    use std::{fs, os::unix::fs::PermissionsExt};

    let root = TempRoot::new("codex-history-diagnostics");
    let binary = root.join("codex");
    let script = r#"#!/usr/bin/python3
import json, sys
if sys.argv[1:] == ["--version"]:
    print("codex-cli TEST_VERSION")
    sys.exit(0)
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    method = request["method"]
    assert method in ("initialize", "project/list"), method
    result = {} if method == "initialize" else {"data": ["damaged project record"]}
    print(json.dumps({"id": request["id"], "result": result}), flush=True)
"#;
    fs::write(&binary, script.replace("TEST_VERSION", version)).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let node = root.join("node");
    fs::write(&node, "#!/bin/sh\nprintf 'v24.0.0\\n'\n").unwrap();
    fs::set_permissions(&node, fs::Permissions::from_mode(0o700)).unwrap();
    let agent_home = root.join("agent-home");
    fs::create_dir(&agent_home).unwrap();
    let binary = binary.to_string_lossy().into_owned();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let runtime = RuntimeInstance {
        enabled: true,
        id: "codex-fixture".into(),
        name: "Codex Fixture".into(),
        type_id: RuntimeKind::Codex166,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), binary.clone()),
            ("nodeBinary".into(), node.to_string_lossy().into_owned()),
            ("agentDir".into(), agent_home.to_string_lossy().into_owned()),
        ]),
    };
    app.runtime.runtime_instances = vec![runtime.clone()];
    let core = &app.runtime;
    let loaded = core
        .prepare_history_index(&runtime)
        .load(None, &BTreeSet::new());
    core.install_list_source(loaded).unwrap();
    let problem = {
        let failures = core.history_failures.borrow();
        assert_eq!(failures.len(), 1);
        failures[0].clone()
    };
    let entry = core
        .executable_probe(&runtime)
        .background_check(&Default::default(), std::time::Instant::now())
        .health();
    app.close().unwrap();
    (problem, binary, entry)
}

#[cfg(unix)]
#[test]
fn codex_history_classifies_unsupported_version() {
    let (problem, path, entry) = codex_history_problem("0.100.0");
    let supported = velune_agent_runtime::version::variant(RuntimeKind::Codex166)
        .versions
        .describe();
    assert_eq!(problem.stage, HistoryReadStage::Index);
    let Some(HarnessExecutableHealth::Unavailable { reason, .. }) = &problem.health else {
        panic!(
            "expected unavailable executable health, got {:?}",
            problem.health
        );
    };
    assert_eq!(
        reason,
        &ExecutableFailure::VersionOutOfRange {
            field: ExecutableField::Binary,
            path,
            detected: "0.100.0".into(),
            supported: supported.clone(),
        },
    );
    let HarnessExecutableHealth::Unavailable { reason: probe, .. } = entry else {
        panic!("expected unavailable health from the entry probe, got {entry:?}");
    };
    assert_eq!(reason, &probe);
    assert_eq!(
        Some(reason.observation_key().unwrap()),
        probe.observation_key()
    );
    let copy = problem.user_facing.unwrap();
    assert_eq!(copy.title.template, "读取会话列表");
    assert_eq!(
        copy.explanation.template,
        "检测到版本 {0}，需要 {1}。请安装受支持的版本。"
    );
    assert_eq!(copy.explanation.args, ["0.100.0", supported.as_str()]);
    assert!(
        copy.recovery
            .contains(&velune_application_api::RecoveryAction::OpenSettings {
                target: "codex-fixture".into(),
            })
    );
}

#[cfg(unix)]
#[test]
fn codex_history_damaged_record_is_not_executable_health() {
    let (problem, _, entry) = codex_history_problem("0.166.0");
    assert_eq!(problem.stage, HistoryReadStage::Index);
    assert!(
        problem.failure.message.contains("Codex 项目格式无效"),
        "{:?}",
        problem.failure
    );
    assert_eq!(problem.health, None);
    assert!(
        matches!(entry, HarnessExecutableHealth::Available { .. }),
        "{entry:?}"
    );
}

#[test]
fn history_window_failure_preserves_failed_enumeration() {
    let root = TempRoot::new("history-diagnostics");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let runtime = RuntimeInstance {
        enabled: true,
        id: "synthetic".into(),
        name: "Synthetic Claude".into(),
        type_id: RuntimeKind::ClaudeCode,
        gateway_id: "default".into(),
        settings: BTreeMap::from([("agentDir".into(), root.join("claude").display().to_string())]),
    };
    app.runtime.runtime_instances = vec![runtime.clone()];
    let core = &app.runtime;
    let source = core.list_source_key(&runtime).unwrap();
    core.install_list_source(LoadedHistoryIndex {
        runtime: runtime.clone(),
        archived: false,
        source: Some(source.clone()),
        prepared_resources: None,
        acp_capabilities: None,
        index: Err(RuntimeError::invalid("测试用目录枚举故障")),
    })
    .unwrap();
    let ids = vec!["synthetic:session".into()];
    let summary = RuntimeError::invalid("测试用摘要读取故障");
    core.install_list_window(LoadedListWindow(vec![LoadedWindowRead {
        runtime: runtime.clone(),
        source,
        stage: HistoryReadStage::Summary,
        diagnostics: summary_diagnostics(&runtime, HistoryReadStage::Summary, &ids, Err(&summary)),
        ids: ids.clone(),
        prepared_resources: None,
        read: Err(summary),
    }]));
    let archive = RuntimeError::invalid("测试用归档读取故障");
    core.observe_history_read(&runtime, HistoryReadStage::Archive, Some(&archive));
    let linked = RuntimeError::invalid("测试用关联段读取故障");
    core.observe_summary_read(
        &runtime,
        HistoryReadStage::LinkedSegment,
        &ids,
        Err(&linked),
    );
    let observations = || {
        core.history_failures
            .borrow()
            .iter()
            .map(|issue| {
                (
                    issue.stage,
                    issue.failure.code.clone(),
                    issue.failure.phase.clone(),
                )
            })
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(
        observations(),
        [
            HistoryReadStage::Index,
            HistoryReadStage::Summary,
            HistoryReadStage::Archive,
            HistoryReadStage::LinkedSegment
        ]
        .into_iter()
        .map(|stage| (stage, "invalid".into(), stage.phase().into()))
        .collect(),
    );
    core.install_list_source(LoadedHistoryIndex {
        runtime: runtime.clone(),
        archived: false,
        source: Some(core.list_source_key(&runtime).unwrap()),
        prepared_resources: None,
        acp_capabilities: None,
        index: Ok(NativeIndex::Entries(vec![IndexedConversation {
            id: ids[0].clone(),
            hint: ConversationHint::default(),
            state: EntryState::Unread,
            identity: "unchanged".into(),
        }])),
    })
    .unwrap();
    assert_eq!(
        observations()
            .into_iter()
            .map(|(stage, _, _)| stage)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([
            HistoryReadStage::Summary,
            HistoryReadStage::Archive,
            HistoryReadStage::LinkedSegment
        ]),
    );
    core.observe_history_read(&runtime, HistoryReadStage::Archive, None);
    assert_eq!(
        observations()
            .into_iter()
            .map(|(stage, _, _)| stage)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([HistoryReadStage::Summary, HistoryReadStage::LinkedSegment]),
    );
    app.close().unwrap();
}

#[test]
fn cage_probe_timeout_uses_human_diagnostic() {
    let error = RuntimeError::executable(HarnessExecutableHealth::unavailable(
        ExecutableFailure::ProbeTimeout {
            field: ExecutableField::Binary,
            path: Some("/synthetic/cage/bin/claude".into()),
        },
    ));
    let detail = error.to_string();
    assert!(detail.contains("探测程序超时"), "{detail}");
    assert!(detail.contains("/synthetic/cage/bin/claude"), "{detail}");
    assert!(!detail.contains("ProbeTimeout"), "{detail}");
}
