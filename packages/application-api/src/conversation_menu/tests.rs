use super::*;

fn fact(id: &str, run_state: crate::conversation::RunState) -> crate::ConversationActivityFact {
    crate::ConversationActivityFact {
        context_runtime_id: "context".into(),
        conversation_id: id.into(),
        run_state,
        parent_conversation_id: None,
        needs_attention: false,
        attention_count: 0,
        native_only_attention_count: 0,
        running: false,
        own_running: false,
        background_running: false,
        background_tasks_running: false,
        subagents_running: false,
        background_kind_unknown: false,
        blocks_idle_submission: false,
        stop_target: None,
        can_stop_background: false,
        resumable: false,
    }
}

#[test]
fn session_info_is_offered_for_one_row_or_tab_and_never_for_a_batch() {
    use Action::*;
    let has = |surface, count| {
        conversation_menu_sections(surface, count, vec![Info, CopyNativeId])
            .iter()
            .any(|section| section.actions.contains(&Info))
    };
    assert!(has(ConversationMenuSurface::Row, 1));
    assert!(has(ConversationMenuSurface::Tab, 1));
    assert!(!has(ConversationMenuSurface::Row, 2));
}

#[test]
fn sheet_opening_stays_in_open_with_for_single_supported_targets() {
    use ConversationMenuSurface as Surface;
    for surface in [Surface::Row, Surface::SideChatRow, Surface::Tab] {
        let sections = conversation_menu_sections(surface, 1, vec![Action::OpenSheet]);
        assert_eq!(sections.len(), 1);
        assert_eq!(sections[0].group, Group::Placement);
        assert_eq!(sections[0].submenu_title.as_deref(), Some("打开方式"));
        assert_eq!(sections[0].actions, [Action::OpenSheet]);
        assert!(conversation_menu_sections(surface, 2, vec![Action::OpenSheet]).is_empty());
        assert!(conversation_menu_sections(surface, 1, vec![]).is_empty());
    }
    assert!(conversation_menu_sections(Surface::Tab, 0, vec![Action::OpenSheet]).is_empty());
    assert!(conversation_menu_sections(Surface::Page, 1, vec![Action::OpenSheet]).is_empty());
    let archived = conversation_menu_sections(Surface::ArchivedRow, 1, vec![Action::OpenSheet]);
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].group, Group::Placement);
    assert_eq!(archived[0].submenu_title, None);
    assert_eq!(archived[0].actions, [Action::OpenSheet]);
    assert!(
        conversation_menu_sections(Surface::ArchivedRow, 2, vec![Action::OpenSheet]).is_empty()
    );
}

#[test]
fn everyday_commands_stay_one_click_away_and_occasional_ones_move_to_submenus() {
    use Action::*;
    use ConversationMenuSurface as Surface;
    let actions = vec![
        Stop,
        Resume,
        Archive,
        Pin,
        MarkRead,
        Rename,
        MoveToProject,
        OpenNewTab,
        OpenRight,
        OpenBelow,
        MoveRight,
        MoveBelow,
        CloseOtherTabs,
        TemporaryMessage,
        Info,
        CopyNativeId,
        CopyTitle,
        CloseTab,
        EndSideChat,
        Delete,
    ];
    let title = |menu: &[ConversationMenuSection], action| {
        menu.iter()
            .find(|section| section.actions.contains(&action))
            .unwrap_or_else(|| panic!("{action:?} is missing"))
            .submenu_title
            .clone()
    };
    for surface in [Surface::Row, Surface::Tab, Surface::Page] {
        let menu = conversation_menu_sections(surface, 1, actions.clone());
        assert_eq!(menu.first().unwrap().actions, [Stop]);
        for action in [Pin, MarkRead, Rename, MoveToProject, Archive, Info] {
            assert_eq!(title(&menu, action), None, "{action:?} on {surface:?}");
        }
        assert_eq!(title(&menu, Resume).as_deref(), Some("旁聊"));
        assert_eq!(title(&menu, CopyNativeId).as_deref(), Some("复制与共享"));
        let destructive = menu.last().unwrap();
        assert_eq!(destructive.actions, [EndSideChat, Delete]);
        assert_eq!(destructive.submenu_title.as_deref(), Some("删除或结束"));
        assert!(destructive.divider_before);
    }

    let row = conversation_menu_sections(Surface::Row, 1, actions.clone());
    assert_eq!(title(&row, OpenNewTab), None);
    assert_eq!(title(&row, OpenRight).as_deref(), Some("打开方式"));
    assert!(
        !row.iter()
            .any(|section| section.actions.contains(&CloseTab))
    );

    let tab = conversation_menu_sections(Surface::Tab, 1, actions.clone());
    assert_eq!(title(&tab, MoveRight).as_deref(), Some("打开方式"));
    assert_eq!(title(&tab, CloseTab), None);
    assert_eq!(title(&tab, CloseOtherTabs), None);
    assert!(conversation_menu_confirmation(CloseOtherTabs, 1).is_some());

    let batch = conversation_menu_sections(Surface::Row, 2, actions);
    assert!(batch.iter().all(|section| section.submenu_title.is_none()));
    assert!(
        batch
            .iter()
            .all(|section| !matches!(section.group, Group::Placement | Group::Sharing))
    );
}

#[test]
fn a_lone_command_is_not_hidden_behind_a_submenu() {
    use Action::*;
    let menu = conversation_menu_sections(
        ConversationMenuSurface::Row,
        1,
        vec![OpenNative, SideChat, CopyTitle, Delete],
    );
    assert!(menu.iter().all(|section| section.submenu_title.is_none()));
}

#[test]
fn platform_tools_do_not_leak_to_other_surfaces() {
    use Action::*;
    let candidates = vec![
        Unarchive,
        Find,
        ReleaseControl,
        CloseTab,
        Pin,
        OpenNative,
        Delete,
    ];
    let page = conversation_menu_sections(ConversationMenuSurface::Page, 1, candidates.clone());
    assert!(
        page.iter()
            .any(|section| section.group == Group::Tools
                && section.actions == [Find, ReleaseControl])
    );
    assert!(
        !page
            .iter()
            .any(|section| section.actions.contains(&CloseTab))
    );
    let delete = page
        .iter()
        .find(|section| section.actions.contains(&Delete))
        .unwrap();
    assert!(
        delete.submenu_title.is_none(),
        "a single destructive action stays directly accessible"
    );
    let archived =
        conversation_menu_sections(ConversationMenuSurface::ArchivedRow, 1, candidates.clone());
    assert_eq!(
        archived
            .iter()
            .flat_map(|section| &section.actions)
            .copied()
            .collect::<Vec<_>>(),
        [Unarchive, OpenNative, Delete]
    );
    let side = conversation_menu_sections(
        ConversationMenuSurface::SideChatRow,
        1,
        vec![SideChat, EndSideChat, Delete, Pin],
    );
    assert_eq!(
        side.iter()
            .map(|section| section.actions[0])
            .collect::<Vec<_>>(),
        [SideChat, EndSideChat]
    );
    assert!(conversation_menu_confirmation(Stop, 1).is_none());
    assert!(conversation_menu_confirmation(Stop, 2).is_some());
}

#[test]
fn page_keeps_frequent_destinations_together_and_search_inside_tools() {
    use Action::*;
    for count in [0, 1] {
        let sections = conversation_menu_sections(
            ConversationMenuSurface::Page,
            count,
            vec![
                Info,
                Collaboration,
                Find,
                Outline,
                BackgroundTasks,
                Attachments,
            ],
        );
        assert_eq!(sections.len(), 2);
        assert_eq!(
            sections[0].actions,
            [Outline, Collaboration, BackgroundTasks]
        );
        assert!(sections[0].submenu_title.is_none());
        assert_eq!(sections[1].actions, [Find, Attachments, Info]);
        assert_eq!(sections[1].submenu_title.as_deref(), Some("会话工具"));
    }
}

#[test]
fn shared_availability_uses_runtime_and_project_facts() {
    let target = ConversationMenuTarget {
        manageable: true,
        cohub: true,
        deletable: true,
        project: Some("/current".into()),
        project_moved: true,
        companion_available: true,
        side_chat_open: true,
        xurl: true,
        activity: Some(crate::ConversationActivityFact {
            needs_attention: true,
            attention_count: 1,
            running: true,
            own_running: true,
            blocks_idle_submission: true,
            ..fact("id", crate::conversation::RunState::Running)
        }),
        ..Default::default()
    };
    let projects = |paths: &[&str]| ConversationMenuProjects {
        paths: paths.iter().map(|path| (*path).into()).collect(),
        folder_picker: false,
    };
    let before = conversation_menu_operations(vec![target.clone()], Some(projects(&["/current"])));
    let allows = |ops: &[ConversationMenuOperation], action| {
        ops.iter()
            .any(|op| op.action == action && op.blocked.is_none())
    };
    assert!(
        allows(&before, Action::Archive),
        "Cohub can archive a running session"
    );
    assert!(!allows(&before, Action::Delete));
    assert!(
        !allows(&before, Action::Stop),
        "active is insufficient without a stop handle"
    );
    assert!(
        !allows(&before, Action::MoveToProject),
        "the current project is never the only destination"
    );
    assert!(allows(&before, Action::ResetProject));
    assert!(allows(&before, Action::CopyXurl));
    assert!(!allows(&before, Action::CopyNativeId));
    assert!(allows(&before, Action::TemporaryMessage));
    let archived = conversation_menu_operations(
        vec![ConversationMenuTarget {
            archived: true,
            ..target.clone()
        }],
        None,
    );
    assert!(!allows(&archived, Action::TemporaryMessage));
    assert!(allows(&archived, Action::EndSideChat));
    let mut target = target;
    target.cohub = false;
    target.activity.as_mut().unwrap().stop_target = Some("turn".into());
    let after = conversation_menu_operations(vec![target], Some(projects(&["/current", "/other"])));
    assert!(!allows(&after, Action::Archive));
    assert!(allows(&after, Action::Stop));
    assert!(allows(&after, Action::MoveToProject));
    assert_eq!(
        conversation_menu_project_destinations(
            vec![Some("/current".into())],
            vec!["/current".into(), "/other".into()]
        ),
        ["/other"]
    );
}

#[test]
fn archive_and_read_only_use_the_eligible_members_of_a_mixed_selection() {
    let state = |archived, unread, can_archive: bool, can_delete| ConversationMenuTarget {
        manageable: true,
        can_rename: false,
        archived,
        pinned: false,
        status: if unread {
            crate::ConversationActivityStatus::Unread
        } else {
            crate::ConversationActivityStatus::Read
        },
        activity: (!can_archive).then(|| crate::ConversationActivityFact {
            needs_attention: true,
            attention_count: 1,
            ..fact("id", crate::conversation::RunState::Idle)
        }),
        deletable: can_delete,
        ..Default::default()
    };
    let operations = conversation_menu_operations(
        vec![
            state(true, true, false, true),
            state(false, false, true, false),
            state(false, false, false, true),
        ],
        None,
    );
    assert_eq!(operations[0].action, Action::MarkRead);
    assert_eq!(operations[0].targets, [0]);
    assert_eq!(operations[1].action, Action::Archive);
    assert_eq!(operations[1].targets, [1]);
    assert_eq!(operations[1].blocked, None);
    assert_eq!(
        operations[2].blocked,
        Some(ConversationMenuBlock::DeleteUnavailable)
    );
    let operations = conversation_menu_operations(vec![state(true, false, true, true)], None);
    assert!(
        !operations
            .iter()
            .any(|item| matches!(item.action, Action::Pin | Action::MarkUnread))
    );
    assert!(
        operations
            .iter()
            .any(|item| item.action == Action::Unarchive)
    );
}

#[test]
fn running_conversations_have_activity_not_read_state_and_no_resume() {
    let target = |run_state: crate::conversation::RunState, stop_target: Option<String>| {
        ConversationMenuTarget {
            manageable: true,
            can_rename: true,
            status: crate::ConversationActivityStatus::Active,
            activity: Some(crate::ConversationActivityFact {
                run_state: run_state.clone(),
                running: true,
                own_running: true,
                blocks_idle_submission: true,
                stop_target,
                resumable: true,
                ..fact("id", run_state)
            }),
            ..Default::default()
        }
    };
    let actions = |target: ConversationMenuTarget| {
        conversation_menu_operations(vec![target], None)
            .into_iter()
            .map(|operation| (operation.action, operation.blocked))
            .collect::<Vec<_>>()
    };
    let running = actions(target(crate::conversation::RunState::Running, None));
    assert!(
        !running.iter().any(|(action, _)| matches!(
            action,
            Action::MarkRead | Action::MarkUnread | Action::Resume
        )),
        "{running:?}"
    );
    assert!(
        running.contains(&(Action::Stop, Some(ConversationMenuBlock::StopUnavailable))),
        "{running:?}"
    );
    let stoppable = actions(target(
        crate::conversation::RunState::Running,
        Some("turn".into()),
    ));
    assert!(stoppable.contains(&(Action::Stop, None)), "{stoppable:?}");
    let elsewhere = actions(target(crate::conversation::RunState::Elsewhere, None));
    assert!(
        elsewhere.contains(&(Action::Stop, Some(ConversationMenuBlock::StopElsewhere))),
        "{elsewhere:?}"
    );
}
