use super::*;

impl PiSession {
    pub fn begin_cancel_confirmation(&mut self) -> Result<PiTicket> {
        self.begin_cancel(None)
    }

    pub fn begin_observed_cancel_confirmation(&mut self) -> Result<PiTicket> {
        let activity = self
            .active_cancel_activity()
            .ok_or(Error::StopTargetChanged)?
            .to_owned();
        self.begin_cancel(Some(activity))
    }

    pub(super) fn active_cancel_activity(&self) -> Option<&str> {
        self.snapshot()?
            .executions
            .current
            .as_ref()
            .filter(|activity| !activity.ended)
            .map(|activity| activity.id.as_str())
    }

    fn begin_cancel(&mut self, observed_activity: Option<String>) -> Result<PiTicket> {
        if self.running()?.control_wait.is_some() {
            return Err(Error::Sdk("Pi 控制正在等待确认".into()));
        }
        if let Some(error) = self.prepare_cancel()? {
            return Err(error);
        }
        let ticket = self.enqueue(PiOperation::ClearQueue, PendingAction::ClearQueue)?;
        let running = self.running()?;
        let mut control = ControlWait::cancel(ticket);
        control.observed_activity = observed_activity;
        running.control_wait = Some(control);
        running.dialogs.clear();
        running.publish_dialogs();
        Ok(ticket)
    }

    pub fn cancel_prefix_confirmed(&self, ticket: PiTicket) -> bool {
        self.running
            .as_ref()
            .and_then(|running| running.control_wait.as_ref())
            .is_some_and(|control| {
                control.wait.ticket == ticket
                    && matches!(
                        control.kind,
                        ControlKind::Cancel {
                            queue_cleared: true
                        }
                    )
            })
    }

    pub fn is_delegated_question(&self, id: &str) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.dialogs.is_delegated(id))
    }

    pub fn begin_reply_confirmation(
        &mut self,
        id: &str,
        reply: crate::conversation::RuntimeInteractionReply,
    ) -> Result<PiTicket> {
        if self.running()?.control_wait.is_some() {
            return Err(Error::Sdk("Pi 控制正在等待确认".into()));
        }
        self.reply(id, reply)?;
        let running = self.running()?;
        let ticket = running
            .pending
            .iter()
            .rev()
            .find_map(|(ticket, action)| {
                matches!(action, PendingAction::DialogReply).then_some(*ticket)
            })
            .ok_or_else(|| Error::Sdk("Pi 回复未取得票据".into()))?;
        running.control_wait = Some(ControlWait::reply(ticket));
        Ok(ticket)
    }

    pub fn reply(
        &mut self,
        interaction_id: &str,
        reply: crate::conversation::RuntimeInteractionReply,
    ) -> Result<()> {
        let running = self.running()?;
        let response = running.dialogs.response(interaction_id, reply)?;
        let ticket = running
            .client
            .enqueue_pi(PiOperation::DialogReply(response), None)?;
        running.pending.insert(ticket, PendingAction::DialogReply);
        running.dialogs.remove(interaction_id);
        running.publish_dialogs();
        Ok(())
    }

    fn prepare_cancel(&mut self) -> Result<Option<Error>> {
        let interactions = self.running()?.dialogs.interactions();
        let mut reply_error = None;
        for interaction in interactions {
            if let Err(error) = self.enqueue(
                PiOperation::DialogReply(
                    json!({"type":"extension_ui_response","id":interaction.id,"cancelled":true}),
                ),
                PendingAction::DialogReply,
            ) {
                reply_error = Some(error);
            }
        }
        let running = self.running()?;
        let unsent = running
            .pending
            .iter()
            .rev()
            .filter_map(|(ticket, action)| {
                matches!(
                    action,
                    PendingAction::SendSetting | PendingAction::Prompt | PendingAction::Steer
                )
                .then_some(*ticket)
            })
            .collect::<Vec<_>>();
        for ticket in unsent {
            running.client.abandon_queued_pi(ticket);
        }
        Ok(reply_error)
    }

    pub fn cancel(&mut self) -> Result<()> {
        let reply_error = self.prepare_cancel()?;
        self.enqueue(PiOperation::ClearQueue, PendingAction::ClearQueue)?;
        self.enqueue_abort()?;
        let running = self.running()?;
        running.dialogs.clear();
        running.publish_dialogs();
        reply_error.map_or(Ok(()), Err)
    }

    pub(super) fn enqueue_abort(&mut self) -> Result<PiTicket> {
        let activity = self
            .snapshot()
            .and_then(|snapshot| snapshot.executions.current.as_ref())
            .map(|activity| activity.id.clone());
        self.enqueue(PiOperation::Abort, PendingAction::Abort(activity))
    }

    pub fn compact(&mut self) -> Result<()> {
        let running = self.running()?;
        let ticket = running.client.enqueue_pi(PiOperation::Compact, None)?;
        running.pending.insert(ticket, PendingAction::Control);
        let id = ticket.command_id();
        running.projection.begin_compaction(id);
        Ok(())
    }
}
