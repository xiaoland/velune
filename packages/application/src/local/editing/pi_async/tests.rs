use super::*;
use crate::local::execution::gateway_execution_tests::{
    pi_execution_fixture, provider, save, snapshot,
};

#[test]
fn cold_pi_edit_installs_the_backend_pool_captured_before_worker_launch() {
    let (root, mut app) = pi_execution_fixture("idle");
    let core = &mut app.runtime;
    save(core, provider("edit", "http://127.0.0.1:1/v1"), "test-key");
    let conversation_id = format!("pi:{}", root.join("session.jsonl").display());
    let mut source = snapshot(&conversation_id);
    let message_id = "pi:session:entry:0";
    source.actions.input_access = crate::conversation::InputAccess::Editable;
    source.messages.push(
        serde_json::from_value(json!({
            "id": message_id, "role": "user", "completed": true,
            "blocks": [{"kind": "text", "text": "edit me"}]
        }))
        .unwrap(),
    );
    let HistoryOperationPlan::Native(point) =
        core.history_edit_plan(&source, message_id, EditPlacement::InPlace, None)
    else {
        panic!("fixture must have a native point");
    };
    core.session.set_history(source.clone());
    let revision = core.edit_revision(&source).unwrap();
    core.begin_execution_command(ExecutionCommandKind::Edit)
        .unwrap();
    let application = core
        .serve_live_control(Focus::None, |core| {
            core.execution_control_ticket(ExecutionCommandKind::Edit)
        })
        .unwrap()
        .unwrap();
    core.finish_execution_command();
    let mut edit = PiEdit {
        application,
        session: core.session.key,
        runtime: core
            .resolve_runtime_address("pi")
            .configured_instance()
            .unwrap()
            .clone(),
        gateway: Some(core.gateways[0].clone()),
        sources: Vec::new(),
        link: None,
        revision: revision.parse().unwrap(),
        conversation_id: conversation_id.clone(),
        message_id: message_id.into(),
        native_id: conversation_id,
        point,
        selection: Some(crate::ModelSelection::Managed {
            model_record_key: "edit".into(),
        }),
        input: None,
        source_version: None,
        authorized_source_digest: None,
        prefix: None,
        recovery_target: None,
        fallback_install: None,
        fallback_committed: false,
        fallback_closed: false,
        delete_install_error: None,
        source_to_prepare: None,
        phase: Phase::PrepareSource,
        branched: false,
        cancelled: ProbeCancellation::default(),
        preparation_deadline: Instant::now() + Duration::from_secs(10),
    };
    let captured = core.execution_backends.clone();
    let launch = core.capture_pi_edit_launch(&edit, source).unwrap();
    core.execution_backends = core.execution_backends.fork();
    edit.phase = Phase::Io(core.pi_edit_io(edit.application, launch).unwrap());
    while matches!(edit.phase, Phase::Io(_)) {
        assert!(
            Instant::now() < edit.preparation_deadline,
            "Pi launch timed out"
        );
        assert_eq!(
            core.advance_pi_edit_phase(&mut edit).unwrap(),
            EditProgress::Waiting
        );
        if matches!(edit.phase, Phase::Io(_)) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    assert!(matches!(edit.phase, Phase::Source(_)));
    let gateway = core.session.gateway().unwrap();
    assert!(gateway.uses_backends(&captured));
    assert!(!gateway.uses_backends(&core.execution_backends));
    core.shutdown_active().unwrap();
    assert!(core.session.execution().is_none());
    drop(app);
    fs::remove_dir_all(root).unwrap();
}
