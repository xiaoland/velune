use ConversationMenuAction as Action;
use ConversationMenuGroup as Group;

#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ConversationMenuSurface {
    Row,
    ArchivedRow,
    Tab,
    Page,
    SideChatRow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ConversationMenuAction {
    Stop,
    Resume,
    Archive,
    Unarchive,
    Pin,
    Unpin,
    MarkRead,
    MarkUnread,
    Rename,
    MoveToProject,
    ResetProject,
    OpenNewTab,
    OpenRight,
    OpenBelow,
    OpenSheet,
    OpenNewWindow,
    OpenExistingWindow,
    MoveRight,
    MoveBelow,
    MoveNewWindow,
    MoveExistingWindow,
    OpenNative,
    CloseTab,
    CloseOtherTabs,
    TemporaryMessage,
    SideChat,
    CopyNativeId,
    CopyVeluneLink,
    CopyXurl,
    CopyDirectory,
    CopyTitle,
    ShareMcp,
    ShareHapi,
    Outline,
    RetainedDrafts,
    Find,
    Attachments,
    Info,
    BackgroundTasks,
    Collaboration,
    Problems,
    Compact,
    ReleaseControl,
    StopBackground,
    EndSideChat,
    CreateProject,
    Delete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ConversationMenuGroup {
    Activity,
    Archive,
    Placement,
    Organization,
    Companion,
    Sharing,
    /// Destinations opened directly from the conversation menu.
    Details,
    Tools,
    Close,
    Destructive,
}

#[derive(Debug, Eq, PartialEq, uniffi::Record)]
pub struct ConversationMenuSection {
    pub group: ConversationMenuGroup,
    pub submenu_title: Option<String>,
    pub divider_before: bool,
    pub actions: Vec<ConversationMenuAction>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ConversationMenuConfirmation {
    BatchStop,
    CloseOtherTabs,
    ReleaseControl,
    StopBackground,
    DeleteConversation,
    EndSideChat,
}

#[uniffi::export]
pub fn conversation_menu_confirmation(
    action: ConversationMenuAction,
    selection_count: u32,
) -> Option<ConversationMenuConfirmation> {
    use ConversationMenuConfirmation as Confirmation;
    Some(match action {
        Action::Stop if selection_count > 1 => Confirmation::BatchStop,
        Action::CloseOtherTabs => Confirmation::CloseOtherTabs,
        Action::ReleaseControl => Confirmation::ReleaseControl,
        Action::StopBackground => Confirmation::StopBackground,
        Action::Delete => Confirmation::DeleteConversation,
        Action::EndSideChat => Confirmation::EndSideChat,
        _ => return None,
    })
}

/// Project commands supplied by the native resolver into their shared groups.
///
/// Placement follows how often a command is used, not only what it is about:
/// everyday commands (pin, read state, rename, archive, move) stay one click
/// away at the root, and submenus hold the occasional ones.
#[uniffi::export]
pub fn conversation_menu_sections(
    surface: ConversationMenuSurface,
    selection_count: u32,
    available: Vec<ConversationMenuAction>,
) -> Vec<ConversationMenuSection> {
    use Action::*;
    use ConversationMenuSurface as Surface;
    let single = selection_count == 1;
    let mut menu = MenuBuilder::new(&available);
    if surface == Surface::SideChatRow {
        menu.root(0, Group::Activity, &[SideChat]);
        if single {
            menu.submenu(2, Group::Placement, "打开方式", &[OpenSheet]);
        }
        menu.root(5, Group::Destructive, &[EndSideChat]);
        return menu.sections;
    }
    if surface == Surface::ArchivedRow {
        menu.root(0, Group::Archive, &[Unarchive]);
        if single {
            menu.root(
                1,
                Group::Organization,
                &[MarkRead, Rename, MoveToProject, ResetProject],
            );
            menu.root(2, Group::Placement, &[OpenSheet, OpenNative]);
        }
        menu.root(5, Group::Destructive, &[Delete]);
        return menu.sections;
    }

    let stop_first = available.contains(&Stop);
    if stop_first {
        menu.root(0, Group::Activity, &[Stop]);
    } else if single {
        menu.root(0, Group::Activity, &[Resume]);
    }

    let everyday = [Pin, Unpin, MarkRead, MarkUnread];
    let rename: &[Action] = if single { &[Rename] } else { &[] };
    menu.root(
        1,
        Group::Organization,
        &[&everyday, rename, &[MoveToProject, ResetProject]].concat(),
    );
    menu.root(1, Group::Archive, &[Archive, Unarchive]);

    if surface == Surface::Row && single {
        menu.root(2, Group::Placement, &[OpenNewTab]);
        menu.submenu(
            2,
            Group::Placement,
            "打开方式",
            &[
                OpenRight,
                OpenBelow,
                OpenSheet,
                OpenNewWindow,
                OpenExistingWindow,
                OpenNative,
            ],
        );
    } else if surface == Surface::Tab && selection_count <= 1 {
        let mut order = vec![
            MoveRight,
            MoveBelow,
            MoveNewWindow,
            MoveExistingWindow,
            OpenNative,
        ];
        if single {
            order.insert(0, OpenSheet);
        }
        menu.submenu(2, Group::Placement, "打开方式", &order);
    }

    if surface == Surface::Page {
        menu.root(
            3,
            Group::Details,
            &[Outline, Collaboration, BackgroundTasks],
        );
    } else if single {
        menu.root(3, Group::Details, &[Info]);
    }
    if single {
        let companion: &[Action] = if stop_first {
            &[Resume, TemporaryMessage, SideChat]
        } else {
            &[TemporaryMessage, SideChat]
        };
        menu.submenu(3, Group::Companion, "旁聊", companion);
        menu.submenu(
            3,
            Group::Sharing,
            "复制与共享",
            &[
                CopyNativeId,
                CopyVeluneLink,
                CopyXurl,
                CopyDirectory,
                CopyTitle,
                ShareMcp,
                ShareHapi,
            ],
        );
    } else if surface == Surface::Tab && selection_count == 0 {
        menu.root(3, Group::Sharing, &[CopyTitle]);
    }
    if surface == Surface::Page {
        menu.submenu(
            3,
            Group::Tools,
            "会话工具",
            &[
                Find,
                Attachments,
                Info,
                RetainedDrafts,
                Problems,
                Compact,
                ReleaseControl,
            ],
        );
    }

    if surface == Surface::Tab {
        menu.root(4, Group::Close, &[CloseTab]);
        if selection_count <= 1 {
            menu.root(4, Group::Close, &[CloseOtherTabs]);
        }
    }
    if single && matches!(surface, Surface::Row | Surface::Tab) {
        menu.root(5, Group::Organization, &[CreateProject]);
    }

    if single {
        menu.submenu(
            6,
            Group::Destructive,
            "删除或结束",
            &[StopBackground, EndSideChat, Delete],
        );
    } else if selection_count > 1 {
        menu.root(5, Group::Destructive, &[Delete]);
    }
    menu.sections
}

struct MenuBuilder<'a> {
    available: &'a [Action],
    band: Option<u8>,
    sections: Vec<ConversationMenuSection>,
}

impl<'a> MenuBuilder<'a> {
    fn new(available: &'a [Action]) -> Self {
        Self {
            available,
            band: None,
            sections: Vec::new(),
        }
    }

    fn root(&mut self, band: u8, group: Group, order: &[Action]) {
        self.add(band, group, None, order);
    }

    /// A lone command is offered directly, except for the explicitly grouped sheet action.
    fn submenu(&mut self, band: u8, group: Group, title: &str, order: &[Action]) {
        self.add(band, group, Some(title), order);
    }

    fn add(&mut self, band: u8, group: Group, title: Option<&str>, order: &[Action]) {
        let actions: Vec<_> = order
            .iter()
            .copied()
            .filter(|action| self.available.contains(action))
            .collect();
        if actions.is_empty() {
            return;
        }
        let divider_before = self.band.is_some_and(|previous| previous != band);
        self.band = Some(band);
        self.sections.push(ConversationMenuSection {
            group,
            submenu_title: title
                .filter(|_| actions.len() > 1 || actions.contains(&Action::OpenSheet))
                .map(str::to_owned),
            divider_before,
            actions,
        });
    }
}

#[uniffi::export]
pub fn conversation_menu_shows_blocked(action: ConversationMenuAction) -> bool {
    matches!(action, Action::Archive | Action::Unarchive | Action::Stop)
}

#[derive(Debug, uniffi::Record)]
pub struct ConversationPageMenuFacts {
    pub outline: bool,
    pub retained_drafts: bool,
    pub loading: bool,
    pub existing: bool,
    pub attachments: bool,
    pub can_compact: bool,
    pub can_release: bool,
    pub connected: bool,
    pub busy: bool,
    pub problems: bool,
}

#[derive(Debug, Eq, PartialEq, uniffi::Record)]
pub struct ConversationPageMenuTool {
    pub action: ConversationMenuAction,
    pub enabled: bool,
}

#[uniffi::export]
pub fn conversation_page_menu_tools(
    facts: ConversationPageMenuFacts,
) -> Vec<ConversationPageMenuTool> {
    use Action::*;
    [
        (Outline, facts.outline, true),
        (RetainedDrafts, facts.retained_drafts, !facts.loading),
        (Find, facts.existing, true),
        (Attachments, facts.existing && facts.attachments, true),
        (Info, facts.existing, true),
        (BackgroundTasks, facts.existing, true),
        (Collaboration, facts.existing, true),
        (Compact, facts.can_compact, facts.connected),
        (
            ReleaseControl,
            facts.can_release,
            facts.connected && !facts.busy,
        ),
        (Problems, facts.problems, true),
    ]
    .into_iter()
    .filter_map(|(action, shown, enabled)| {
        shown.then_some(ConversationPageMenuTool { action, enabled })
    })
    .collect()
}

#[derive(Clone, Debug, Default, uniffi::Record)]
pub struct ConversationMenuTarget {
    pub manageable: bool,
    pub can_rename: bool,
    pub cohub: bool,
    pub deletable: bool,
    pub activity: Option<crate::ConversationActivityFact>,
    pub companion_available: bool,
    pub side_chat_supported: bool,
    pub side_chat_open: bool,
    pub nested: bool,
    pub project: Option<String>,
    pub project_moved: bool,
    pub native_id: bool,
    pub xurl: bool,
    pub directory: bool,
    pub archived: bool,
    pub pinned: bool,
    pub status: crate::ConversationActivityStatus,
}

#[derive(Debug, uniffi::Record)]
pub struct ConversationMenuProjects {
    pub paths: Vec<String>,
    pub folder_picker: bool,
}

#[uniffi::export]
pub fn conversation_menu_project_destinations(
    current: Vec<Option<String>>,
    paths: Vec<String>,
) -> Vec<String> {
    paths
        .into_iter()
        .filter(|path| current.iter().any(|value| value.as_ref() != Some(path)))
        .collect()
}

#[uniffi::export]
pub fn conversation_can_archive(cohub: bool, running: bool, waiting: bool) -> bool {
    cohub || (!running && !waiting)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ConversationMenuBlock {
    ManagementUnavailable,
    RenameUnavailable,
    ArchiveUnavailable,
    DeleteUnavailable,
    StopUnavailable,
    StopElsewhere,
    NativeIdUnavailable,
    XurlUnavailable,
}

#[derive(Debug, Eq, PartialEq, uniffi::Record)]
pub struct ConversationMenuOperation {
    pub action: ConversationMenuAction,
    pub blocked: Option<ConversationMenuBlock>,
    pub targets: Vec<u32>,
}

/// Resolve organization against the represented selection. The returned
/// indices preserve the caller's device identities and read observations.
#[uniffi::export]
pub fn conversation_menu_operations(
    targets: Vec<ConversationMenuTarget>,
    projects: Option<ConversationMenuProjects>,
) -> Vec<ConversationMenuOperation> {
    use Action::*;
    use ConversationMenuBlock as Block;
    if targets.is_empty() || targets.iter().any(|target| target.nested) {
        return Vec::new();
    }
    let mut operations = Vec::new();
    let all: Vec<_> = (0..targets.len() as u32).collect();
    let mut add = |action, selected: Vec<u32>, blocked| {
        let unavailable = selected
            .iter()
            .any(|index| !targets[*index as usize].manageable)
            && !matches!(
                action,
                Stop | Resume
                    | StopBackground
                    | TemporaryMessage
                    | SideChat
                    | EndSideChat
                    | CopyNativeId
                    | CopyXurl
                    | CopyDirectory
            );
        operations.push(ConversationMenuOperation {
            action,
            blocked: if unavailable {
                Some(Block::ManagementUnavailable)
            } else {
                blocked
            },
            targets: selected,
        });
    };
    let indices = |predicate: fn(&ConversationMenuTarget) -> bool| {
        all.iter()
            .copied()
            .filter(|i| predicate(&targets[*i as usize]))
            .collect::<Vec<_>>()
    };
    let active = indices(|target| !target.archived);
    if active.len() == all.len() {
        add(
            if targets.iter().all(|target| target.pinned) {
                Unpin
            } else {
                Pin
            },
            all.clone(),
            None,
        );
    }
    let unread = indices(|target| target.status == crate::ConversationActivityStatus::Unread);
    if !unread.is_empty() {
        add(MarkRead, unread, None);
    } else {
        // A running conversation has no read state: it is 进行中, not 已读.
        let markable = indices(|target| {
            !target.archived && target.status != crate::ConversationActivityStatus::Active
        });
        if active.len() == all.len() && !markable.is_empty() {
            add(MarkUnread, markable, None);
        }
    }
    if let [target] = targets.as_slice() {
        add(
            Rename,
            all.clone(),
            (!target.can_rename).then_some(Block::RenameUnavailable),
        );
    }
    if active.is_empty() {
        add(Unarchive, all.clone(), None);
    } else {
        let eligible = indices(|target| {
            !target.archived
                && target.manageable
                && conversation_can_archive(
                    target.cohub,
                    target
                        .activity
                        .as_ref()
                        .is_some_and(|activity| activity.running),
                    target
                        .activity
                        .as_ref()
                        .is_some_and(|activity| activity.needs_attention),
                )
        });
        if eligible.is_empty() {
            add(Archive, active, Some(Block::ArchiveUnavailable));
        } else {
            add(Archive, eligible, None);
        }
    }
    let blocked = targets.iter().any(|target| {
        !target.deletable
            || target
                .activity
                .as_ref()
                .is_some_and(|activity| activity.running || activity.needs_attention)
    });
    add(
        Delete,
        all.clone(),
        blocked.then_some(Block::DeleteUnavailable),
    );
    let stoppable = indices(|target| {
        target
            .activity
            .as_ref()
            .is_some_and(|activity| activity.stop_target.is_some())
    });
    if !stoppable.is_empty() {
        add(Stop, stoppable.clone(), None);
    }
    // Running sessions this end cannot stop still report why, instead of
    // silently offering no Stop at all.
    let unstoppable: Vec<u32> = all
        .iter()
        .copied()
        .filter(|index| {
            targets[*index as usize]
                .activity
                .as_ref()
                .is_some_and(|activity| activity.running)
                && !stoppable.contains(index)
        })
        .collect();
    if !unstoppable.is_empty() {
        let elsewhere = unstoppable.iter().all(|index| {
            targets[*index as usize]
                .activity
                .as_ref()
                .is_some_and(|activity| {
                    activity.run_state == crate::conversation::RunState::Elsewhere
                })
        });
        add(
            Stop,
            unstoppable,
            Some(if elsewhere {
                Block::StopElsewhere
            } else {
                Block::StopUnavailable
            }),
        );
    }
    if let Some(projects) = projects {
        if projects.folder_picker
            || !conversation_menu_project_destinations(
                targets
                    .iter()
                    .map(|target| target.project.clone())
                    .collect(),
                projects.paths,
            )
            .is_empty()
        {
            add(MoveToProject, all.clone(), None);
        }
        let moved = indices(|target| target.project_moved);
        if !moved.is_empty() {
            add(ResetProject, moved, None);
        }
    }
    if let [target] = targets.as_slice() {
        if target
            .activity
            .as_ref()
            .is_some_and(|activity| activity.resumable && !activity.running)
        {
            add(Resume, all.clone(), None);
        }
        if target
            .activity
            .as_ref()
            .is_some_and(|activity| activity.can_stop_background)
        {
            add(StopBackground, all.clone(), None);
        }
        if target.companion_available {
            if !target.archived {
                add(TemporaryMessage, all.clone(), None);
            }
            if target.side_chat_supported || target.side_chat_open {
                add(SideChat, all.clone(), None);
            }
            if target.side_chat_open {
                add(EndSideChat, all.clone(), None);
            }
        }
        add(
            CopyNativeId,
            all.clone(),
            (!target.native_id).then_some(Block::NativeIdUnavailable),
        );
        add(
            CopyXurl,
            all.clone(),
            (!target.xurl).then_some(Block::XurlUnavailable),
        );
        if target.directory {
            add(CopyDirectory, all, None);
        }
    }
    operations
}

#[cfg(test)]
mod tests;
