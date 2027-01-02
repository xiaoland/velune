use super::*;
use crate::{
    ConversationBrowserGrouping, ConversationBrowserPreferences, ConversationBrowserProject,
    ConversationGroup, ConversationGroupKey, ConversationStatusGroup,
};
use std::cmp::Ordering;
use velune_conversation::ConversationInitiator;

fn row(
    id: &str,
    title: &str,
    project: Option<&str>,
    search_context: &[&str],
) -> LoadedConversationFacts {
    LoadedConversationFacts {
        id: id.to_owned(),
        runtime_id: "runtime".into(),
        title: title.to_owned(),
        created_at_unix_ms: None,
        project: project.map(str::to_owned),
        initiator: Some(ConversationInitiator::Human),
        pinned: false,
        archived: false,
        child: false,
        activity: None,
        failed: false,
        unread: false,
        positions: None,
        source_groups: vec![],
        search_context: search_context
            .iter()
            .map(|text| (*text).to_owned())
            .collect(),
    }
}

#[test]
fn query_checks_title_project_name_directory_and_agent() {
    let window = LoadedConversationWindow::new(vec![
        row("title", "ReLeAsE Notes", None, &[]),
        row(
            "project",
            "History",
            Some("/work/docs"),
            &["Release planning"],
        ),
        row("cwd", "History", None, &["/work/Release"]),
        row("agent", "History", None, &["Release Agent"]),
        row("path", "History", Some("/release"), &["docs"]),
        row("other", "History", None, &[]),
    ]);
    let preferences = ConversationBrowserPreferences {
        grouping: ConversationBrowserGrouping::None,
        collapsed: vec![ConversationGroupKey::All],
        ..Default::default()
    };
    let groups = window.project(
        vec![],
        preferences.clone(),
        false,
        LoadedConversationSearch::Query {
            text: "  RELEASE  ".into(),
        },
        true,
    );
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].group.total, 5);
    assert!(!groups[0].group.collapsed);
    assert!((0..5).all(|index| groups[0].indices.contains(&index)));
}

#[test]
fn outside_device_scope_only_active_top_level_pins_can_match_a_query() {
    let mut pin = row("pin", "Release", Some("/outside"), &[]);
    pin.pinned = true;
    let ordinary = row("ordinary", "Release", None, &[]);
    let child = LoadedConversationFacts {
        child: true,
        ..pin.clone()
    };
    let archived = LoadedConversationFacts {
        archived: true,
        ..pin.clone()
    };
    let other = LoadedConversationFacts {
        title: "Other".into(),
        ..pin.clone()
    };
    let window = LoadedConversationWindow::new(vec![ordinary, child, pin, archived, other]);
    let preferences = ConversationBrowserPreferences {
        project: ConversationBrowserProject::Path {
            path: "/inside".into(),
        },
        ..Default::default()
    };
    let groups = window.project(
        vec![],
        preferences.clone(),
        false,
        LoadedConversationSearch::Query {
            text: "release".into(),
        },
        false,
    );
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].group.key, ConversationGroupKey::Pinned);
    assert_eq!(groups[0].indices, [2]);
    assert!(
        window
            .project(
                vec![],
                preferences,
                true,
                LoadedConversationSearch::None,
                false
            )
            .is_empty()
    );
}

#[test]
fn host_match_total_survives_partial_loading_and_impossible_totals_are_rebuilt() {
    let window = LoadedConversationWindow::new(vec![row(
        "host-match",
        "Host matched another field",
        None,
        &[],
    )]);
    let preferences = ConversationBrowserPreferences {
        grouping: ConversationBrowserGrouping::None,
        ..Default::default()
    };
    let page = ConversationGroup {
        key: ConversationGroupKey::All,
        name: None,
        total: 3,
        loaded: 1,
        latest_activity_unix_ms: None,
        collapsed: true,
        signals: None,
    };
    let groups = window.project(
        vec![page.clone()],
        preferences.clone(),
        false,
        LoadedConversationSearch::Matched,
        true,
    );
    assert_eq!(groups[0].indices, [0]);
    assert_eq!(groups[0].group.total, 3);
    assert!(!groups[0].group.collapsed);
    assert_eq!(groups[0].signals_loaded_only, Some(1));
    let complete_signals = crate::ConversationGroupSignals {
        unread: 2,
        ..Default::default()
    };
    let complete = window.project(
        vec![ConversationGroup {
            signals: Some(complete_signals),
            ..page.clone()
        }],
        preferences.clone(),
        false,
        LoadedConversationSearch::None,
        true,
    );
    assert_eq!(complete[0].group.signals, Some(complete_signals));
    assert_eq!(complete[0].signals_loaded_only, None);
    let unloaded = LoadedConversationWindow::new(vec![]).project(
        vec![page.clone()],
        preferences.clone(),
        false,
        LoadedConversationSearch::None,
        true,
    );
    assert_eq!(unloaded[0].signals_loaded_only, Some(0));
    let local = window.project(
        vec![page.clone()],
        preferences.clone(),
        false,
        LoadedConversationSearch::Query {
            text: "absent".into(),
        },
        true,
    );
    assert!(local.is_empty());
    let stale = ConversationGroup {
        total: 0,
        loaded: 0,
        ..page
    };
    let rebuilt = window.project(
        vec![stale],
        preferences,
        false,
        LoadedConversationSearch::Matched,
        true,
    );
    assert_eq!(rebuilt[0].indices, [0]);
    assert_eq!(rebuilt[0].group.total, 1);
    assert!(rebuilt[0].group.signals.is_some());
    assert_eq!(rebuilt[0].signals_loaded_only, Some(1));
}

#[test]
fn status_attention_membership_is_additive_even_when_attention_is_first() {
    let mut attention_running = row("attention-running", "Waiting", None, &[]);
    attention_running.activity = Some(crate::ConversationActivityFact {
        context_runtime_id: "runtime".into(),
        conversation_id: attention_running.id.clone(),
        run_state: velune_conversation::RunState::Running,
        parent_conversation_id: None,
        needs_attention: true,
        attention_count: 1,
        native_only_attention_count: 0,
        running: true,
        own_running: true,
        background_running: false,
        background_tasks_running: false,
        subagents_running: false,
        background_kind_unknown: false,
        blocks_idle_submission: true,
        stop_target: None,
        can_stop_background: false,
        resumable: false,
    });
    attention_running.created_at_unix_ms = Some(10);
    let mut unread = row("unread", "Unread", None, &[]);
    unread.unread = true;
    unread.created_at_unix_ms = Some(20);
    let window = LoadedConversationWindow::new(vec![attention_running, unread]);
    let groups = window.project(
        vec![],
        ConversationBrowserPreferences {
            grouping: ConversationBrowserGrouping::Status,
            attention_first: true,
            ..Default::default()
        },
        false,
        LoadedConversationSearch::None,
        true,
    );
    let membership: Vec<_> = groups
        .iter()
        .map(|group| (group.group.key.clone(), group.indices.len()))
        .collect();
    assert_eq!(
        membership,
        vec![
            (
                ConversationGroupKey::Status {
                    status: ConversationStatusGroup::Attention
                },
                1
            ),
            (
                ConversationGroupKey::Status {
                    status: ConversationStatusGroup::Running
                },
                1
            ),
            (
                ConversationGroupKey::Status {
                    status: ConversationStatusGroup::Review
                },
                1
            )
        ]
    );
    assert_eq!(
        groups
            .iter()
            .flat_map(|group| group.indices.iter().copied())
            .collect::<std::collections::BTreeSet<_>>(),
        [0, 1].into_iter().collect()
    );
}

#[test]
fn created_sort_ignores_updates_titles_and_read_state() {
    let mut first = row("b-id", "Alpha", None, &[]);
    first.created_at_unix_ms = Some(1);
    first.unread = true;
    let mut second = row("a-id", "Zulu", None, &[]);
    second.created_at_unix_ms = Some(2);
    assert_eq!(
        ListRow::from(&first).compare(&ListRow::from(&second), None),
        Ordering::Greater,
        "the newer creation time comes first even when the older row was updated later"
    );
    first.unread = false;
    assert_eq!(
        ListRow::from(&first).compare(&ListRow::from(&second), None),
        Ordering::Greater,
        "new content, read state and title do not reorder rows"
    );
    first.created_at_unix_ms = None;
    assert_eq!(
        ListRow::from(&first).compare(&ListRow::from(&second), None),
        Ordering::Greater,
        "a missing creation time sorts last"
    );
    first.created_at_unix_ms = second.created_at_unix_ms;
    assert_eq!(
        ListRow::from(&first).compare(&ListRow::from(&second), None),
        Ordering::Greater,
        "equal creation times use the stable conversation id, not the title"
    );
}

#[test]
fn conversation_order_uses_current_group_only_and_preserves_search_and_archive_sort() {
    let mut old = row("old", "test old", Some("p"), &[]);
    old.created_at_unix_ms = Some(1);
    old.positions = Some(ConversationPositions {
        pinned: Some(0),
        project: Some(0),
        runtime: Some(1),
    });
    let mut new = row("new", "test new", Some("p"), &[]);
    new.created_at_unix_ms = Some(2);
    new.positions = Some(ConversationPositions {
        pinned: Some(1),
        project: Some(1),
        runtime: Some(0),
    });
    let order = |rows: Vec<LoadedConversationFacts>, grouping, archived, search| {
        let preferences = ConversationBrowserPreferences {
            grouping,
            ..Default::default()
        };
        LoadedConversationWindow::new(rows)
            .project(vec![], preferences, archived, search, true)
            .into_iter()
            .flat_map(|g| g.indices)
            .collect::<Vec<_>>()
    };
    use crate::ConversationBrowserGrouping as By;
    use LoadedConversationSearch as Search;
    let both = || vec![new.clone(), old.clone()];
    assert_eq!(order(both(), By::Project, false, Search::None), [1, 0]);
    assert_eq!(order(both(), By::Runtime, false, Search::None), [0, 1]);
    assert_eq!(order(both(), By::None, false, Search::None), [0, 1]);
    assert_eq!(order(both(), By::Status, false, Search::None), [0, 1]);
    assert_eq!(order(both(), By::Project, false, Search::Matched), [0, 1]);
    let mut archived = both();
    for row in &mut archived {
        row.archived = true;
    }
    assert_eq!(order(archived, By::Project, true, Search::None), [0, 1]);
    let mut pinned = both();
    for row in &mut pinned {
        row.pinned = true;
    }
    assert_eq!(order(pinned, By::Status, false, Search::None), [1, 0]);
}

#[test]
fn row_and_group_order_use_only_creation_time() {
    let mut older_project = row("older-project-row", "Older", Some("/older"), &[]);
    older_project.created_at_unix_ms = Some(10);
    older_project.unread = true;
    let mut newer_project = row("newer-project-row", "Newer", Some("/newer"), &[]);
    newer_project.created_at_unix_ms = Some(20);
    let preferences = ConversationBrowserPreferences {
        grouping: ConversationBrowserGrouping::Project,
        ..Default::default()
    };
    let order = |rows: Vec<LoadedConversationFacts>| {
        LoadedConversationWindow::new(rows)
            .project(
                vec![],
                preferences.clone(),
                false,
                LoadedConversationSearch::None,
                true,
            )
            .into_iter()
            .map(|group| (group.group.key, group.indices))
            .collect::<Vec<_>>()
    };
    let rows = vec![older_project.clone(), newer_project.clone()];
    let before = order(rows.clone());
    assert_eq!(
        before
            .iter()
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>(),
        vec![
            ConversationGroupKey::Project {
                path: Some("/newer".into())
            },
            ConversationGroupKey::Project {
                path: Some("/older".into())
            },
        ],
        "groups use their newest creation time, not the newest update"
    );
    let mut changed = rows;
    changed[0].unread = false;
    assert_eq!(
        order(changed),
        before,
        "new output, opening history and read state do not reorder rows or groups"
    );

    let mut created = row("created-later", "Created later", Some("/older"), &[]);
    created.created_at_unix_ms = Some(30);
    let mut rows = vec![older_project, newer_project, created];
    let grouped = order(rows.clone());
    assert_eq!(
        grouped[0].0,
        ConversationGroupKey::Project {
            path: Some("/older".into())
        },
        "a newer created conversation can move its group ahead"
    );
    assert_eq!(
        grouped[0].1,
        [2, 0],
        "the newly created row leads its group"
    );

    rows[2].created_at_unix_ms = None;
    let grouped = order(rows);
    let older = grouped
        .iter()
        .find(|(key, _)| {
            *key == ConversationGroupKey::Project {
                path: Some("/older".into()),
            }
        })
        .unwrap();
    assert_eq!(
        older.1,
        [0, 2],
        "a row without creation time sorts behind dated rows"
    );
}

#[test]
fn the_host_group_retains_an_open_read_row_in_client_projection() {
    let mut read = row("open", "Open", None, &[]);
    read.failed = true;
    read.source_groups = vec![
        ConversationGroupKey::Status {
            status: ConversationStatusGroup::Attention,
        },
        ConversationGroupKey::Status {
            status: ConversationStatusGroup::Review,
        },
    ];
    let window = LoadedConversationWindow::new(vec![read]);
    let preferences = ConversationBrowserPreferences {
        grouping: ConversationBrowserGrouping::Status,
        ..Default::default()
    };
    let groups = window.project(
        vec![],
        preferences.clone(),
        false,
        LoadedConversationSearch::None,
        true,
    );
    let review = groups.iter().find(|group| {
        group.group.key
            == ConversationGroupKey::Status {
                status: ConversationStatusGroup::Review,
            }
    });
    assert_eq!(review.map(|group| group.indices.as_slice()), Some(&[0][..]));
    let attention = groups.iter().find(|group| {
        group.group.key
            == ConversationGroupKey::Status {
                status: ConversationStatusGroup::Attention,
            }
    });
    assert_eq!(
        attention.map(|group| group.indices.as_slice()),
        Some(&[0][..])
    );

    let mut settled = row("settled", "Settled", None, &[]);
    settled.source_groups = vec![ConversationGroupKey::Status {
        status: ConversationStatusGroup::Attention,
    }];
    let groups = LoadedConversationWindow::new(vec![settled]).project(
        vec![],
        preferences,
        false,
        LoadedConversationSearch::None,
        true,
    );
    assert!(!groups.iter().any(|group| {
        group.group.key
            == ConversationGroupKey::Status {
                status: ConversationStatusGroup::Attention,
            }
    }));
}

#[test]
fn main_and_background_activity_have_independent_read_and_group_states() {
    use crate::{
        ConversationActivityFact, ConversationActivityStatus as Status, ConversationGroupSignals,
        ConversationMenuAction as Action, ConversationMenuTarget, conversation_menu_operations,
    };
    use ConversationStatusGroup as Group;
    for own in [false, true] {
        for background in [false, true] {
            for waiting in [false, true] {
                for unread in [false, true] {
                    let mut input = row("session", "Conversation", None, &[]);
                    let mut fact =
                        ConversationActivityFact::inactive("runtime".into(), input.id.clone());
                    fact.own_running = own;
                    fact.background_running = background;
                    fact.background_tasks_running = background;
                    fact.running = own || background;
                    fact.needs_attention = waiting;
                    fact.attention_count = u32::from(waiting);
                    fact.can_stop_background = background;
                    input.activity = Some(fact.clone());
                    input.unread = unread;
                    let row = ListRow::from(&input);
                    let expected_status = if own {
                        Status::Active
                    } else if unread {
                        Status::Unread
                    } else {
                        Status::Read
                    };
                    let status = conversation_activity_status(row.activity, row.unread);
                    assert_eq!(
                        status, expected_status,
                        "{own}/{background}/{waiting}/{unread}"
                    );
                    let groups: Vec<ConversationGroupKey> = row
                        .groups(
                            &ConversationBrowserPreferences {
                                grouping: ConversationBrowserGrouping::Status,
                                ..Default::default()
                            },
                            false,
                            true,
                            || true,
                        )
                        .into_iter()
                        .map(Into::into)
                        .collect();
                    for (group, expected) in [
                        (Group::Attention, waiting),
                        (Group::Running, own || background),
                        (Group::Review, unread && !own),
                        (Group::Idle, !own && !background && !unread),
                    ] {
                        assert_eq!(
                            groups.contains(&ConversationGroupKey::Status { status: group }),
                            expected,
                            "{own}/{background}/{waiting}/{unread}: {group:?}"
                        );
                    }
                    let mut signals = ConversationGroupSignals::default();
                    row.add_signals(&mut signals);
                    assert_eq!(signals.waiting, u32::from(waiting));
                    assert_eq!(signals.running, u32::from(own));
                    assert_eq!(signals.background_running, u32::from(background && !own));
                    assert_eq!(signals.unread, u32::from(unread && !own));
                    let group_run = conversation_group_run_indicator(signals);
                    assert_eq!(
                        group_run,
                        if own {
                            ConversationRunIndicator::Running
                        } else if background {
                            ConversationRunIndicator::Background
                        } else {
                            ConversationRunIndicator::None
                        }
                    );
                    let indicator = conversation_list_indicator(Some(fact.clone()), status);
                    assert_eq!(
                        indicator.activity,
                        if waiting {
                            ConversationRunIndicator::Waiting
                        } else if own {
                            ConversationRunIndicator::Running
                        } else if background {
                            ConversationRunIndicator::BackgroundTasks
                        } else {
                            ConversationRunIndicator::None
                        }
                    );
                    assert_eq!(indicator.unread, unread && !own);
                    assert_eq!(
                        conversation_list_indicator(Some(fact.clone()), Status::Unread).unread,
                        !own,
                        "stale unread status must still respect ownership even when waiting"
                    );
                    let operations = conversation_menu_operations(
                        vec![ConversationMenuTarget {
                            manageable: true,
                            status,
                            activity: Some(fact),
                            ..Default::default()
                        }],
                        None,
                    );
                    let has = |action| {
                        operations
                            .iter()
                            .any(|op| op.action == action && op.blocked.is_none())
                    };
                    assert_eq!(has(Action::MarkRead), unread && !own);
                    assert_eq!(has(Action::MarkUnread), !unread && !own);
                    assert_eq!(has(Action::StopBackground), background);
                }
            }
        }
    }
}

#[test]
fn background_indicators_describe_known_work_and_mixed_or_unknown_work() {
    use crate::{ConversationActivityFact, ConversationActivityStatus};
    let mut fact = ConversationActivityFact::inactive("runtime".into(), "parent".into());
    fact.running = true;
    fact.background_running = true;
    for (tasks, agents, expected) in [
        (true, false, ConversationRunIndicator::BackgroundTasks),
        (false, true, ConversationRunIndicator::Subagents),
        (true, true, ConversationRunIndicator::Background),
        (false, false, ConversationRunIndicator::Background),
    ] {
        fact.background_tasks_running = tasks;
        fact.subagents_running = agents;
        let indicator =
            conversation_list_indicator(Some(fact.clone()), ConversationActivityStatus::Unread);
        assert_eq!(indicator.activity, expected);
        assert!(indicator.unread);
    }
    fact.background_tasks_running = true;
    fact.background_kind_unknown = true;
    assert_eq!(
        conversation_list_indicator(Some(fact), ConversationActivityStatus::Unread).activity,
        ConversationRunIndicator::Background
    );
}
