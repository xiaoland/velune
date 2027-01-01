use super::*;

impl BackgroundWork for acp::Client {
    fn work_status(&self) -> WorkStatus {
        WorkStatus::Untracked
    }
}

impl LiveConversation for acp::Client {
    fn register_waker(&self, waker: &std::task::Waker) {
        acp::Client::register_waker(self, waker);
    }

    fn next_poll_deadline(&self) -> Option<std::time::Instant> {
        acp::Client::next_poll_deadline(self)
    }

    fn has_pending_requests(&self) -> bool {
        self.snapshot().is_some_and(|snapshot| {
            snapshot
                .pending_interactions
                .iter()
                .any(crate::conversation::RuntimeInteraction::requires_live_reply)
        })
    }

    fn confirmed_conversation_id(&self) -> Option<std::borrow::Cow<'_, str>> {
        Some(self.snapshot()?.conversation.id.as_str().into())
    }

    fn snapshot(&self) -> Option<&ConversationSnapshot> {
        acp::Client::snapshot(self)
    }
    fn owned_snapshot(&self) -> Result<Option<Retained<ConversationSnapshot>>, LiveError> {
        if acp::Client::snapshot(self).is_none() {
            return Ok(None);
        }
        Ok(Some(acp::Client::owned_snapshot(self)?))
    }
    fn turn_running(&self) -> bool {
        acp::Client::turn_running(self)
    }
    fn supports_reopen(&self) -> bool {
        let capabilities = self.capabilities();
        capabilities.resume_session || capabilities.load_session
    }
    fn connection_closed(&self) -> bool {
        acp::Client::connection_closed(self)
    }
    fn set_conversation(&mut self, conversation: Retained<ConversationSummary>) {
        acp::Client::set_conversation(self, conversation)
    }
    fn poll(&mut self) -> LiveResult {
        Ok(acp::Client::poll(self)?)
    }
    fn send_plan(&self, settings: &SendSettings<'_>) -> SendPlan {
        self.plan_send(settings)
    }
    fn send(&mut self, input: &TurnInput) -> LiveResult {
        Ok(acp::Client::send(self, &input.text, &input.images)?)
    }
    fn can_steer(&self) -> bool {
        acp::Client::can_steer(self)
    }
    fn accepts_steer_permission(&self, _mode: &str) -> bool {
        false
    }
    fn cancel(&mut self) -> LiveResult {
        Ok(acp::Client::cancel(self)?)
    }
    fn has_pending_metadata(&self) -> bool {
        acp::Client::has_pending_metadata(self)
    }

    fn shutdown(&mut self) -> LiveResult {
        Ok(acp::Client::shutdown(self)?)
    }
    fn reply(&mut self, interaction_id: &str, reply: RuntimeInteractionReply) -> LiveResult {
        Ok(acp::Client::reply(self, interaction_id, reply)?)
    }
}
