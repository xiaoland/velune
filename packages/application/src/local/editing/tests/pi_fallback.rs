use super::mutation_preconditions::prepare_mutation;
use super::*;

#[test]
fn pi_fallback_message_id_rebuilds_instead_of_attempting_native_rewind() {
    let (mut app, root, addressed) = prepare_mutation("fallback", false, None);
    let core = &mut app.runtime;
    let view = settled_edit_snapshot(core);
    let message = view
        .messages
        .iter()
        .find(|m| m.role == MessageRole::User)
        .unwrap();
    assert_eq!(message.id, "message-0");
    let choice = view
        .follow_up
        .editable
        .iter()
        .find(|choice| choice.message_id == message.id)
        .unwrap();
    assert!(choice.in_place);
    assert_eq!(
        core.mcp_editing_runtime(&view, &message.id, EditPlacement::InPlace)
            .unwrap(),
        "pi"
    );
    assert!(matches!(
        core.history_edit_plan(&view, &message.id, EditPlacement::InPlace, None),
        HistoryOperationPlan::Rebuild(_)
    ));
    let before = std::fs::read(root.join("history.json")).unwrap();
    let result = core
        .edit_message_for_test(
            "pi",
            &addressed,
            &message.id,
            EditPlacement::InPlace,
            None,
            choice.revision.as_deref(),
            None,
            crate::ComposedTurn {
                text: "replacement".into(),
                attachments: vec![],
                effort: None,
                permission_mode: None,
                ignore_daily_limit: false,
            },
            None,
        )
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while !root.join("control.log").exists() {
        core.drain_runtime().unwrap();
        assert!(std::time::Instant::now() < deadline, "{result:?}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(std::fs::read(root.join("history.json")).unwrap(), before);
    assert_eq!(
        std::fs::read_to_string(root.join("control.log")).unwrap(),
        "send\n"
    );
    let fresh = loop {
        core.drain_runtime().unwrap();
        let fresh = core.current_snapshot().unwrap();
        if fresh.messages.iter().any(|message| {
            message.role == MessageRole::User && message_text(message) == "replacement"
        }) {
            break fresh;
        }
        assert!(std::time::Instant::now() < deadline, "{result:?}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert_eq!(fresh.conversation.id, addressed);
    assert!(
        fresh
            .messages
            .iter()
            .any(|message| message.role == MessageRole::User
                && message_text(message) == "replacement")
    );
    app.close_stopping_work().unwrap();
    drop(app);
    std::fs::remove_dir_all(root).unwrap();
}
