use super::*;

impl BackgroundWork for PiSession {
    fn refresh_background_tasks(&mut self, manual: bool) -> LiveResult {
        if manual {
            PiSession::refresh_background_tasks(self);
        }
        Ok(())
    }
    fn background_tasks(
        &self,
    ) -> Result<Retained<crate::conversation::BackgroundTaskList>, LiveError> {
        Ok(Retained::from_parts(
            PiSession::background_tasks(self),
            DataRetention::default(),
        ))
    }
    fn background_output_revision(&self) -> u64 {
        PiSession::background_output_revision(self)
    }
    fn read_background_task_output(
        &mut self,
        task: &str,
        request: Option<&str>,
    ) -> Result<Retained<crate::conversation::BackgroundTaskOutput>, LiveError> {
        Ok(Retained::from_parts(
            PiSession::read_background_task_output(self, task, request)?,
            DataRetention::default(),
        ))
    }
    fn stop_background_task(&mut self, task: &str) -> LiveResult {
        Ok(PiSession::stop_background_task(self, task)?)
    }
    fn can_stop_child(&self, id: &str) -> bool {
        PiSession::can_stop_child(self, id)
    }
    fn stop_child(&mut self, id: &str) -> LiveResult {
        Ok(PiSession::stop_child(self, id)?)
    }
    fn work(&self) -> Result<Retained<Vec<crate::work::BackgroundTask>>, LiveError> {
        Ok(Retained::from_parts(
            PiSession::work(self),
            DataRetention::default(),
        ))
    }
    fn work_status(&self) -> WorkStatus {
        PiSession::work_status(self)
    }
    fn can_stop_background(&self) -> bool {
        PiSession::can_stop_background(self)
    }
    fn stop_background(&mut self) -> LiveResult {
        Ok(PiSession::stop_background(self)?)
    }
}

impl LiveConversation for PiSession {
    fn register_waker(&self, waker: &std::task::Waker) {
        PiSession::register_waker(self, waker);
    }

    fn next_poll_deadline(&self) -> Option<std::time::Instant> {
        PiSession::next_poll_deadline(self)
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
        self.session_file()?;
        Some(self.snapshot()?.conversation.id.as_str().into())
    }

    fn snapshot(&self) -> Option<&ConversationSnapshot> {
        PiSession::snapshot(self)
    }
    fn owned_snapshot(&self) -> Result<Option<Retained<ConversationSnapshot>>, LiveError> {
        if PiSession::snapshot(self).is_none() {
            return Ok(None);
        }
        Ok(Some(PiSession::owned_snapshot(self)?))
    }
    fn turn_running(&self) -> bool {
        PiSession::turn_running(self)
    }
    fn supports_reopen(&self) -> bool {
        true
    }
    fn connection_closed(&self) -> bool {
        self.projection().is_none()
    }
    fn has_pending_metadata(&self) -> bool {
        PiSession::has_pending_metadata(self)
    }
    fn set_conversation(&mut self, conversation: Retained<ConversationSummary>) {
        PiSession::set_conversation(self, conversation)
    }
    fn rename(&mut self, title: &str) -> LiveResult {
        Ok(PiSession::set_name(self, title)?)
    }
    fn poll(&mut self) -> LiveResult {
        PiSession::poll(self);
        Ok(())
    }
    fn send_plan(&self, settings: &SendSettings<'_>) -> SendPlan {
        self.plan_send(settings)
    }
    fn send(&mut self, input: &TurnInput) -> LiveResult {
        Ok(PiSession::send(self, input)?)
    }
    fn send_planned(&mut self, input: &TurnInput, plan: SendPlan) -> LiveResult {
        PiSession::send_planned(self, input, plan).map(drop)?;
        Ok(())
    }
    fn cancel(&mut self) -> LiveResult {
        Ok(PiSession::cancel(self)?)
    }
    fn shutdown(&mut self) -> LiveResult {
        Ok(PiSession::shutdown(self)?)
    }
    fn can_steer(&self) -> bool {
        self.can_steer_running_turn()
    }
    fn steer(&mut self, input: &TurnInput) -> LiveResult {
        Ok(PiSession::steer(self, input)?)
    }
    fn can_compact(&self) -> bool {
        true
    }
    fn compact(&mut self) -> LiveResult {
        Ok(PiSession::compact(self)?)
    }
    fn reply(&mut self, interaction_id: &str, reply: RuntimeInteractionReply) -> LiveResult {
        Ok(PiSession::reply(self, interaction_id, reply)?)
    }
}
