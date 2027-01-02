use super::*;
use crate::ConversationOrganizationChange;
use velune_application_api::{OrganizationItemResult, OrganizationItemStatus};

/// When the user marked each conversation unread. The visit they did it from keeps
/// displaying the result, which must not turn the conversation read again. Wall-clock
/// time keeps counting while either machine sleeps, like the clients' visit clocks.
#[derive(Default)]
pub(in crate::local) struct UnreadHolds(BTreeMap<String, i64>);

impl UnreadHolds {
    fn holds(&self, conversation_id: &str, viewing_ms: u64) -> bool {
        self.0
            .get(conversation_id)
            .is_some_and(|marked| unix_ms_now().saturating_sub_unsigned(viewing_ms) <= *marked)
    }

    /// Sending a message shows the user is done postponing this conversation.
    pub(in crate::local) fn release(&mut self, conversation_id: &str) {
        self.0.remove(conversation_id);
    }
}

impl CoreRuntime {
    pub(super) fn displayed_before_marked_unread(
        &self,
        conversation_id: &str,
        change: &ConversationOrganizationChange,
    ) -> bool {
        matches!(change, ConversationOrganizationChange::NoteDisplayed { viewing_ms }
            if self.unread_holds.holds(conversation_id, *viewing_ms))
    }

    pub(super) fn settle_unread_holds(
        &mut self,
        targets: &[(ListedSource, ListedConversation)],
        items: &[OrganizationItemResult],
        change: &ConversationOrganizationChange,
    ) {
        for ((source, _), item) in targets.iter().zip(items) {
            if !matches!(item.status, OrganizationItemStatus::Applied { .. }) {
                continue;
            }
            let id = &source.summary.id;
            match change {
                ConversationOrganizationChange::MarkUnread => {
                    self.unread_holds.0.insert(id.clone(), unix_ms_now());
                }
                ConversationOrganizationChange::MarkRead => self.unread_holds.release(id),
                ConversationOrganizationChange::NoteDisplayed { .. }
                    if !self.displayed_before_marked_unread(id, change) =>
                {
                    self.unread_holds.release(id);
                }
                _ => {}
            }
        }
    }
}
