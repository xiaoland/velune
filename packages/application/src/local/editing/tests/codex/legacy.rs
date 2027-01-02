use super::*;
use crate::local::conversation_history::ConversationRead;

fn turn(text: &str) -> crate::ComposedTurn {
    crate::ComposedTurn {
        text: text.into(),
        attachments: vec![],
        effort: None,
        permission_mode: None,
        ignore_daily_limit: false,
    }
}

fn fixture(root: &TempRoot, mode: &str) -> (crate::Application, String) {
    let native = "aaaaaaaa-0000-4000-8000-000000000001";
    let id = format!("codex:{native}");
    let binary = root.executable("codex", include_str!("resend.py"));
    root.write(
        format!("{native}.json"),
        json!({
            "id":native,"cwd":root.path(),"historyMode":mode,"modelProvider":"openai",
            "model":"synthetic","status":{"type":"idle"},"turns":[]
        })
        .to_string(),
    );
    let mut app = application(root);
    let core = &mut app.runtime;
    core.runtime_instances[0].settings = serde_json::from_value(json!({
        "binary":binary,"agentDir":root.dir("native")
    }))
    .unwrap();
    let history = core.read_history("codex", &id).unwrap();
    core.present_history(history, None);
    (app, id)
}

fn wait_for_state(core: &mut CoreRuntime, state: RunState) -> ConversationSnapshot {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        core.drain_sessions().unwrap();
        let view = core.current_snapshot().unwrap();
        if view.run_state == state
            && (state == RunState::Running || !core.session.work_pending())
            && view.messages.iter().any(|m| m.role == MessageRole::User)
        {
            return view;
        }
        assert!(std::time::Instant::now() < deadline, "{view:?}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn edit(
    core: &mut CoreRuntime,
    id: &str,
    view: &ConversationSnapshot,
    text: &str,
) -> Result<crate::SnapshotResult, RuntimeError> {
    let target = view
        .messages
        .iter()
        .rev()
        .find(|m| m.role == MessageRole::User)
        .unwrap();
    let choice = view
        .follow_up
        .editable
        .iter()
        .find(|e| e.message_id == target.id)
        .unwrap();
    assert!(choice.in_place);
    assert_eq!(
        core.mcp_editing_runtime(view, &target.id, EditPlacement::InPlace)
            .unwrap(),
        "codex"
    );
    let revision = choice.revision.as_deref();
    let loaded = core
        .prepare_edit_read(
            "codex",
            id,
            &target.id,
            EditPlacement::InPlace,
            None,
            revision,
        )?
        .map(|read| read.load())
        .transpose()?;
    core.set_edit_read(loaded);
    let (admitted, ticket) = core.dispatch_internal_execution(
        crate::local::execution_workers::ExecutionCommandKind::Edit,
        |core| {
            core.edit_message_with_revision(
                "codex",
                id,
                &target.id,
                EditPlacement::InPlace,
                None,
                revision,
                None,
                turn(text),
                None,
            )
        },
    );
    core.set_edit_read(None);
    let response = admitted?;
    if let Some(ticket) = ticket {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            core.drain_sessions()?;
            if let Some(result) = core.drain_execution_results().remove(&ticket) {
                result?;
                return core.snapshot_result();
            }
            assert!(
                std::time::Instant::now() < deadline,
                "edit receipt did not settle"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    Ok(response)
}

fn stopped_legacy(root: &TempRoot) -> (crate::Application, String, ConversationSnapshot) {
    root.write("legacy-live", "");
    let (mut app, id) = fixture(root, "legacy");
    let core = &mut app.runtime;
    core.send_current_turn("codex".into(), id.clone(), turn("original"), None)
        .unwrap();
    wait_for_state(core, RunState::Running);
    core.cancel("codex").unwrap();
    wait_for_state(core, RunState::Idle);
    // The legacy retained presentation can lack execution records even when
    // the user item already carries its native turn boundary.
    core.invalidate_execution().unwrap();
    core.session.history_mut().unwrap().executions = Default::default();
    let shown = settled_edit_snapshot(core);
    assert_eq!(
        shown
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .count(),
        1
    );
    (app, id, shown)
}

#[test]
fn legacy_codex_stopped_input_can_be_edited_without_refresh() {
    let root = TempRoot::new("legacy-edit-stopped");
    let (mut app, id, shown) = stopped_legacy(&root);
    let core = &mut app.runtime;
    let ConversationRead::Load(read) = core.prepare_conversation_refresh("codex", &id).unwrap()
    else {
        panic!("load legacy history before replacement");
    };
    let late = read.load();
    edit(core, &id, &shown, "replacement").unwrap();
    wait_for_state(core, RunState::Idle);
    core.invalidate_execution().unwrap();
    let replaced = settled_edit_snapshot(core);
    assert!(
        core.link_of(&id)
            .is_some_and(|link| link.segments.len() == 2)
    );
    assert!(core.finish_conversation_refresh(late).is_err());
    assert_eq!(settled_edit_snapshot(core).messages, replaced.messages);
    assert_eq!(
        replaced
            .messages
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .count(),
        1
    );
    assert!(replaced.messages.iter().any(|m| m.role == MessageRole::User
        && m.blocks
            == vec![MessageBlock::Text {
                text: "replacement".into()
            }]));
    edit(core, &id, &replaced, "second replacement").unwrap();
    wait_for_state(core, RunState::Idle);
    app.close_stopping_work().unwrap();
}

#[test]
fn legacy_codex_refresh_confirms_existing_revision_with_native_id() {
    let root = TempRoot::new("legacy-edit-refresh-identity");
    let (mut app, id, shown) = stopped_legacy(&root);
    let core = &mut app.runtime;
    let original = shown
        .messages
        .iter()
        .find(|message| message.role == MessageRole::User)
        .unwrap();
    let native_id = format!("history-user-{}", original.branch_point.as_deref().unwrap());
    assert_ne!(original.id, native_id);
    let ConversationRead::Load(read) = core.prepare_conversation_refresh("codex", &id).unwrap()
    else {
        panic!("read confirmed native history");
    };
    core.finish_conversation_refresh(read.load()).unwrap();
    let refreshed = settled_edit_snapshot(core);
    let users: Vec<_> = refreshed
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
        .collect();
    assert_eq!(users.len(), 1);
    assert_eq!(users[0].id, native_id);
    assert_eq!(
        crate::conversation::confirmed_message_id(
            &original.id,
            &refreshed.message_identity_confirmations
        ),
        native_id
    );
    edit(core, &id, &shown, "replacement after refresh").unwrap();
    wait_for_state(core, RunState::Idle);
    app.close_stopping_work().unwrap();
}

#[test]
fn legacy_codex_external_input_change_is_rejected() {
    let root = TempRoot::new("legacy-edit-external");
    let (mut app, id, shown) = stopped_legacy(&root);
    let path = root.join(format!("{}.json", id.strip_prefix("codex:").unwrap()));
    let mut native: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    native["turns"][0]["items"][0]["content"][0]["text"] = json!("external replacement");
    std::fs::write(path, native.to_string()).unwrap();
    let error = edit(&mut app.runtime, &id, &shown, "my replacement").unwrap_err();
    assert_eq!(crate::Failure::from(error).code, "edit_history_changed");
    app.close_stopping_work().unwrap();
}

#[test]
fn codex_late_submission_window_cannot_replace_rebuilt_history() {
    let root = TempRoot::new("legacy-edit-late-window");
    root.write("reject-revert", "");
    let (mut app, id) = fixture(&root, "paginated");
    let core = &mut app.runtime;
    core.send_current_turn("codex".into(), id.clone(), turn("original"), None)
        .unwrap();
    wait_for_state(core, RunState::Idle);
    core.invalidate_execution().unwrap();
    let ConversationRead::Load(read) = core
        .prepare_conversation_history_page("codex", &id, None, true)
        .unwrap()
    else {
        panic!("load native history window");
    };
    core.finish_conversation_history_page(read.load(), None, true)
        .unwrap()
        .unwrap();
    let ConversationRead::Load(read) = core.prepare_conversation_refresh("codex", &id).unwrap()
    else {
        panic!("load submission window before editing");
    };
    let late = read.load();
    let shown = settled_edit_snapshot(core);
    edit(core, &id, &shown, "replacement one").unwrap();
    wait_for_state(core, RunState::Idle);
    core.invalidate_execution().unwrap();
    assert!(core.link_of(&id).is_some());
    let new = settled_edit_snapshot(core);
    let outcome = core.finish_conversation_refresh(late);
    let after = settled_edit_snapshot(core);
    assert_eq!(after.messages, new.messages);
    assert!(outcome.is_err());
    edit(core, &id, &after, "replacement two").unwrap();
    wait_for_state(core, RunState::Idle);
    app.close_stopping_work().unwrap();
}
