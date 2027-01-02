use super::*;

impl Owner {
    pub(super) fn publish_list_activity(&mut self) {
        let mut activity = self.application.runtime.published_activity();
        activity.sort_by(|a, b| {
            (&a.context_runtime_id, &a.conversation_id)
                .cmp(&(&b.context_runtime_id, &b.conversation_id))
        });
        let side_chats = self.application.runtime.side_chat_activity();
        if self.list_feed.revision != self.revision
            || self.list_feed.activity != activity
            || self.list_feed.side_chats != side_chats
        {
            self.list_feed.side_chats = side_chats;
            self.list_feed.revision = self.revision;
            self.list_feed.activity = activity;
            self.list_feed.advance();
            self.application
                .runtime
                .publish_data_change(velune_application_api::DataTopic::SessionInfo);
        }
    }

    pub(super) fn control_history_changes(&self) -> BTreeSet<TranscriptTarget> {
        self.application
            .runtime
            .take_observed_control_history_changes()
            .into_iter()
            .map(|(runtime, id)| self.watch_target(&runtime, &id))
            .collect()
    }
}
