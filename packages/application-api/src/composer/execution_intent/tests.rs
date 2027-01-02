use super::*;

#[test]
fn a_route_edit_keeps_its_order_while_waiting_for_the_matching_plan() {
    let edits = ComposerExecutionEdits::new();
    let turn = |runtime_id: &str| NextTurn {
        runtime_id: runtime_id.into(),
        runtime_type: Some(crate::RuntimeKind::Pi),
        choice: TurnChoice::default(),
        has_current: false,
        same_account_model_keys: Vec::new(),
        models: vec![],
        model: None,
        current_model: None,
        model_name: None,
        chosen_model_unavailable: false,
        can_start: true,
        efforts: vec![],
        effort_observation: None,
        effective_effort: None,
        effort_ready: true,
        permission_options: None,
        permission_modes: vec![],
        permission_mode: None,
        current_permission_mode: None,
        chosen_permission_unavailable: false,
        chosen_effort_unavailable: false,
        previous_effort_unavailable: None,
        continues_existing_conversation: false,
        delivery_model: None,
        delivery_choice: None,
        default_model_override: None,
        model_unavailable_reason: None,
        model_unavailable: None,
    };
    let window = ComposerExecutionOrder::new();
    let application = ComposerExecutionOrder::new();
    let earlier = capture_composer_execution(Some("peer".into()), turn("selected")).unwrap();
    edits.request(
        Some("peer".into()),
        "selected".into(),
        Some(window.clone()),
        Some(application.clone()),
    );
    assert!(edits.resolve(turn("previous")).is_none());
    assert!(!window.accept_window(earlier.event.clone()));
    assert!(!application.accept_application(earlier.event));
    let later = capture_composer_execution(Some("peer".into()), turn("selected")).unwrap();
    let delayed = edits.resolve(turn("selected")).unwrap();
    assert_eq!(delayed.choice, later.choice);
    assert!(delayed.event.order < later.event.order);
    assert!(window.accept_window(delayed.event.clone()));
    assert!(application.accept_application(delayed.event));
    assert!(edits.resolve(turn("selected")).is_none());
}

#[test]
fn a_late_first_turn_cannot_replace_a_later_edit_for_its_target() {
    let window = ComposerExecutionOrder::new();
    let application = ComposerExecutionOrder::new();
    let submitted = begin_composer_execution_event(Some("peer".into()), "agent".into());
    let edited = begin_composer_execution_event(Some("peer".into()), "agent".into());
    let other_peer = begin_composer_execution_event(Some("other".into()), "agent".into());
    let other_agent = begin_composer_execution_event(Some("peer".into()), "other".into());
    assert!(window.accept_window(edited.clone()));
    assert!(application.accept_application(edited.clone()));
    assert!(!window.accept_window(submitted.clone()));
    assert!(!application.accept_application(submitted));
    assert!(!application.accept_application(edited));
    assert!(application.accept_application(other_peer));
    assert!(application.accept_application(other_agent));
}

#[test]
fn direct_and_catalog_confirmation_can_only_settle_the_initiating_submission_once() {
    let ticket = || {
        ComposerExecutionSubmission::new(
            "send".into(),
            "input".into(),
            "owner".into(),
            "agent".into(),
        )
    };
    let record = ComposerCreation {
        input_id: "input".into(),
        owner_id: "owner".into(),
        runtime_id: "agent".into(),
        conversation_id: "real".into(),
        revision: 8,
        submission_id: Some("send".into()),
    };
    let recovered = ticket();
    assert!(!recovered.recover(ComposerCreation {
        submission_id: Some("another send".into()),
        ..record.clone()
    }));
    assert!(!recovered.recover(ComposerCreation {
        input_id: "another input".into(),
        ..record.clone()
    }));
    assert!(!recovered.recover(ComposerCreation {
        owner_id: "another owner".into(),
        ..record.clone()
    }));
    assert!(recovered.recover(record.clone()));
    assert!(!recovered.confirm("real".into(), "agent".into()));
    let direct = ticket();
    assert!(!direct.confirm(String::new(), "agent".into()));
    assert!(direct.confirm("real".into(), "agent".into()));
    assert!(!direct.recover(record));
}

#[test]
fn list_edit_merges_fields_and_fork_like_group_toggles_without_copying_stale_values() {
    use crate::{
        ConversationBrowserGrouping, ConversationBrowserPreferences, ConversationGroupKey,
        merge_conversation_browser_edit,
    };
    let a = ConversationGroupKey::Runtime {
        runtime_id: "a".into(),
    };
    let b = ConversationGroupKey::Runtime {
        runtime_id: "b".into(),
    };
    let base = ConversationBrowserPreferences {
        collapsed: vec![a.clone()],
        ..Default::default()
    };
    let group_edit = ConversationBrowserPreferences {
        grouping: ConversationBrowserGrouping::Project,
        collapsed: vec![],
        ..base.clone()
    };
    let order_edit = ConversationBrowserPreferences {
        attention_first: true,
        collapsed: vec![a, b.clone()],
        ..base.clone()
    };
    let recent = merge_conversation_browser_edit(base.clone(), order_edit, group_edit);
    assert_eq!(recent.grouping, ConversationBrowserGrouping::Project);
    assert!(recent.attention_first);
    assert_eq!(recent.collapsed, vec![b]);
}

#[test]
fn legacy_browser_sort_fields_do_not_break_preference_reads() {
    use crate::ConversationBrowserPreferences;
    let raw = serde_json::json!({
        "grouping": "none",
        "sort": "updated",
        "oldestFirst": true,
        "runtimeId": null,
        "project": "all",
        "collapsed": [],
        "groupSort": "activity",
        "groupOrder": [],
        "initiator": null,
        "attentionFirst": false
    });
    let preferences: ConversationBrowserPreferences = serde_json::from_value(raw).unwrap();
    assert_eq!(preferences, ConversationBrowserPreferences::default());
}
