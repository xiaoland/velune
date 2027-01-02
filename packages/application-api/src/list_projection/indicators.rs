use crate::{ConversationActivityFact, ConversationActivityStatus, ConversationGroupSignals};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ConversationRunIndicator {
    None,
    Waiting,
    Running,
    BackgroundTasks,
    Subagents,
    Background,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ConversationListIndicator {
    pub activity: ConversationRunIndicator,
    pub unread: bool,
}

pub fn conversation_activity_status(
    activity: Option<&ConversationActivityFact>,
    unread: bool,
) -> ConversationActivityStatus {
    if activity.is_some_and(|fact| fact.own_running) {
        ConversationActivityStatus::Active
    } else if unread {
        ConversationActivityStatus::Unread
    } else {
        ConversationActivityStatus::Read
    }
}

#[uniffi::export]
pub fn conversation_list_indicator(
    activity: Option<ConversationActivityFact>,
    status: ConversationActivityStatus,
) -> ConversationListIndicator {
    let own_running = activity.as_ref().is_some_and(|fact| fact.own_running);
    let indicator = match activity {
        Some(fact) if fact.needs_attention => ConversationRunIndicator::Waiting,
        Some(fact) if fact.own_running => ConversationRunIndicator::Running,
        Some(fact) if fact.background_running && fact.background_kind_unknown => {
            ConversationRunIndicator::Background
        }
        Some(fact) if fact.background_running => {
            match (fact.background_tasks_running, fact.subagents_running) {
                (true, false) => ConversationRunIndicator::BackgroundTasks,
                (false, true) => ConversationRunIndicator::Subagents,
                _ => ConversationRunIndicator::Background,
            }
        }
        _ => ConversationRunIndicator::None,
    };
    ConversationListIndicator {
        activity: indicator,
        unread: status == ConversationActivityStatus::Unread && !own_running,
    }
}

#[uniffi::export]
pub fn conversation_group_run_indicator(
    signals: ConversationGroupSignals,
) -> ConversationRunIndicator {
    if signals.running > 0 {
        ConversationRunIndicator::Running
    } else if signals.background_running > 0 {
        ConversationRunIndicator::Background
    } else {
        ConversationRunIndicator::None
    }
}
