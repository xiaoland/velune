use super::*;

impl BackgroundWork for native::NativeSession {
    fn refresh_background_tasks(&mut self, manual: bool) -> LiveResult {
        native::NativeSession::refresh_background_tasks(self, manual);
        Ok(())
    }
    fn background_tasks(
        &self,
    ) -> Result<Retained<crate::conversation::BackgroundTaskList>, LiveError> {
        Ok(native::NativeSession::background_tasks(self)?)
    }
    fn read_background_task_output(
        &mut self,
        task: &str,
        request: Option<&str>,
    ) -> Result<Retained<crate::conversation::BackgroundTaskOutput>, LiveError> {
        Ok(native::NativeSession::read_background_task_output(
            self, task, request,
        )?)
    }
    fn stop_background_task(&mut self, task: &str) -> LiveResult {
        Ok(native::NativeSession::stop_background_task(self, task)?)
    }
    fn sub_agent_live(&self) -> Vec<crate::conversation::SubAgentLive> {
        native::NativeSession::sub_agent_live(self)
    }
    fn work(&self) -> Result<Retained<Vec<crate::work::BackgroundTask>>, LiveError> {
        Ok(native::NativeSession::work(self)?)
    }
    fn work_status(&self) -> WorkStatus {
        native::NativeSession::work_status(self)
    }
    fn can_stop_background(&self) -> bool {
        native::NativeSession::can_stop_background(self)
    }
    fn stop_background(&mut self) -> LiveResult {
        Ok(native::NativeSession::stop_background(self)?)
    }
}

impl LiveConversation for native::NativeSession {
    fn register_waker(&self, waker: &std::task::Waker) {
        native::NativeSession::register_waker(self, waker);
    }

    fn next_poll_deadline(&self) -> Option<std::time::Instant> {
        native::NativeSession::next_poll_deadline(self)
    }

    fn confirmed_conversation_id(&self) -> Option<std::borrow::Cow<'_, str>> {
        self.confirmed_native_conversation_id().map(Into::into)
    }

    fn snapshot(&self) -> Option<&ConversationSnapshot> {
        native::NativeSession::snapshot(self)
    }
    fn owned_snapshot(&self) -> Result<Option<Retained<ConversationSnapshot>>, LiveError> {
        if native::NativeSession::snapshot(self).is_none() {
            return Ok(None);
        }
        Ok(Some(native::NativeSession::owned_snapshot(self)?))
    }
    fn turn_running(&self) -> bool {
        native::NativeSession::turn_running(self)
    }
    fn supports_reopen(&self) -> bool {
        true
    }
    fn survives_host_exit(&self) -> bool {
        native::NativeSession::survives_host_exit(self)
    }
    fn detached_handle(&self) -> Option<&crate::execution::DetachedSessionHandle> {
        native::NativeSession::detached_handle(self)
    }
    fn has_pending_requests(&self) -> bool {
        native::NativeSession::has_pending_requests(self)
    }
    fn has_pending_metadata(&self) -> bool {
        native::NativeSession::has_pending_metadata(self)
    }
    fn set_conversation(&mut self, conversation: Retained<ConversationSummary>) {
        native::NativeSession::set_conversation(self, conversation)
    }
    fn rename(&mut self, title: &str) -> LiveResult {
        Ok(native::NativeSession::rename(self, title)?)
    }
    fn poll(&mut self) -> LiveResult {
        Ok(native::NativeSession::poll(self)?)
    }
    fn send_plan(&self, settings: &SendSettings<'_>) -> SendPlan {
        self.plan_send(settings)
    }
    fn send(&mut self, input: &TurnInput) -> LiveResult {
        Ok(native::NativeSession::send(self, input)?)
    }
    fn cancel(&mut self) -> LiveResult {
        Ok(native::NativeSession::cancel(self)?)
    }
    fn shutdown(&mut self) -> LiveResult {
        Ok(native::NativeSession::shutdown(self)?)
    }
    fn detach(&mut self) -> LiveResult {
        Ok(native::NativeSession::detach(self)?)
    }
    fn can_steer(&self) -> bool {
        native::NativeSession::can_steer(self)
    }
    fn accepts_steer_permission(&self, mode: &str) -> bool {
        native::NativeSession::accepts_steer_permission(self, mode)
    }
    fn steer(&mut self, input: &TurnInput) -> LiveResult {
        Ok(native::NativeSession::steer(self, input)?)
    }
    fn can_compact(&self) -> bool {
        native::NativeSession::can_compact(self)
    }
    fn compact(&mut self) -> LiveResult {
        Ok(native::NativeSession::compact(self)?)
    }
    fn reply(&mut self, interaction_id: &str, reply: RuntimeInteractionReply) -> LiveResult {
        Ok(native::NativeSession::reply(self, interaction_id, reply)?)
    }
}
