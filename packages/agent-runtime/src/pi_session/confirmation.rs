use super::*;

impl EditWait {
    pub(super) fn new(ticket: PiTicket) -> Self {
        Self {
            ticket,
            installed_generation: ticket.session_generation,
            confirmation: Confirmation::Pending,
            result: None,
        }
    }

    pub(super) fn prompt(ticket: PiTicket) -> Self {
        Self {
            confirmation: Confirmation::Prompt {
                wire_id: ticket.command_id(),
            },
            ..Self::new(ticket)
        }
    }

    fn observe_prompt(&mut self, receipt: &crate::PiReceipt) {
        if let Confirmation::Prompt { wire_id } = &self.confirmation
            && self.ticket == receipt.ticket
            && *wire_id == receipt.wire_id
            && let PiReceiptPhase::Accepted(response) | PiReceiptPhase::Outcome(response) =
                &receipt.phase
            && response["type"] == "response"
            && response["command"] == "prompt"
            && response["id"].as_str() == Some(wire_id.as_str())
            && response["success"] == true
        {
            self.confirmation = Confirmation::Accepted;
        }
    }
}

impl ControlWait {
    pub(super) fn reply(ticket: PiTicket) -> Self {
        Self {
            wait: EditWait::new(ticket),
            native: ticket,
            kind: ControlKind::Reply,
            observed_activity: None,
        }
    }

    pub(super) fn cancel(ticket: PiTicket) -> Self {
        Self {
            wait: EditWait::new(ticket),
            native: ticket,
            kind: ControlKind::Cancel {
                queue_cleared: false,
            },
            observed_activity: None,
        }
    }

    // Stop has one caller ticket but two native commands. Only the second
    // acknowledgement terminates the request.
    fn observe_cancel(&mut self, receipt: &crate::PiReceipt) {
        if let ControlKind::Cancel { queue_cleared } = &mut self.kind
            && self.native == receipt.ticket
            && let PiReceiptPhase::Accepted(response) = &receipt.phase
            && response["success"] == true
            && response["id"].as_str() == Some(receipt.wire_id.as_str())
        {
            if self.native == self.wait.ticket && response["command"] == "clear_queue" {
                *queue_cleared = true;
            } else if self.native != self.wait.ticket && response["command"] == "abort" {
                self.wait.confirmation = Confirmation::Accepted;
            }
        }
    }
}

impl Running {
    pub(super) fn observe_confirmation(&mut self, receipt: &crate::PiReceipt) {
        if let Some(wait) = &mut self.edit_wait {
            wait.observe_prompt(receipt);
        }
        if let Some(control) = &mut self.control_wait {
            control.observe_cancel(receipt);
        }
    }

    pub(super) fn wait(&self, ticket: PiTicket) -> Option<&EditWait> {
        self.edit_wait
            .as_ref()
            .filter(|wait| wait.ticket == ticket)
            .or_else(|| {
                self.control_wait
                    .as_ref()
                    .map(|control| &control.wait)
                    .filter(|wait| wait.ticket == ticket)
            })
    }

    fn wait_mut(&mut self, ticket: PiTicket) -> Option<&mut EditWait> {
        if self
            .edit_wait
            .as_ref()
            .is_some_and(|wait| wait.ticket == ticket)
        {
            self.edit_wait.as_mut()
        } else {
            self.control_wait
                .as_mut()
                .map(|control| &mut control.wait)
                .filter(|wait| wait.ticket == ticket)
        }
    }

    pub(super) fn receipt_wait_mut(&mut self, ticket: PiTicket) -> Option<&mut EditWait> {
        if self
            .edit_wait
            .as_ref()
            .is_some_and(|wait| wait.ticket == ticket)
        {
            self.edit_wait.as_mut()
        } else {
            self.control_wait
                .as_mut()
                .filter(|control| control.native == ticket)
                .map(|control| &mut control.wait)
        }
    }
}

impl PiSession {
    pub fn take_edit_fallback(&mut self, ticket: PiTicket) -> bool {
        self.running.as_mut().is_some_and(|running| {
            running.client.pi_owns_ticket(ticket) && running.edit_fallback.take() == Some(ticket)
        })
    }

    pub fn begin_edit_branch(&mut self, entry_id: &str) -> Result<PiTicket> {
        if self.running()?.busy() || self.running()?.edit_wait.is_some() {
            return Err(Error::Sdk("Pi 消息编辑依赖正在执行".into()));
        }
        self.running()?.rewind = None;
        self.running()?.edit_fallback = None;
        let ticket = self.enqueue(
            PiOperation::Rewind(entry_id.into()),
            PendingAction::Rewind(entry_id.into()),
        )?;
        self.running()?.edit_wait = Some(EditWait::new(ticket));
        Ok(ticket)
    }

    pub fn begin_edit_model(&mut self, provider: Option<&str>, model: &str) -> Result<PiTicket> {
        if self.running()?.edit_wait.is_some() {
            return Err(Error::Sdk("Pi 消息编辑依赖正在执行".into()));
        }
        let ticket = self.enqueue_model(provider, model, PendingAction::Control)?;
        self.running()?.edit_wait = Some(EditWait::new(ticket));
        Ok(ticket)
    }

    pub fn begin_submission_prompt(&mut self, input: &TurnInput) -> Result<PiTicket> {
        self.begin_planned_submission(
            input,
            SendPlan::Write {
                live_changes: LiveChanges::None,
            },
        )
    }

    pub fn begin_planned_submission(
        &mut self,
        input: &TurnInput,
        plan: SendPlan,
    ) -> Result<PiTicket> {
        if self.running()?.edit_wait.is_some() {
            return Err(Error::Sdk("Pi 输入回执已有等待操作".into()));
        }
        let ticket = self.send_planned(input, plan)?;
        let running = self.running()?;
        running.edit_wait = Some(EditWait::prompt(ticket));
        Ok(ticket)
    }

    pub fn begin_edit_prompt(&mut self, input: &TurnInput) -> Result<PiTicket> {
        self.begin_submission_prompt(input)
    }

    pub fn take_confirmation(&mut self, ticket: PiTicket) -> Result<Option<Result<()>>> {
        let running = self.running()?;
        let wait = running
            .wait(ticket)
            .ok_or_else(|| Error::Sdk("Pi 操作等待身份已失效".into()))?;
        let installed = PiTicket {
            session_generation: wait.installed_generation,
            ..ticket
        };
        if !running.client.pi_owns_ticket(installed)
            && !matches!(wait.confirmation, Confirmation::Accepted)
        {
            self.clear_edit_wait(ticket);
            return Ok(Some(Err(Error::Transport("Pi 编辑来源代际已改变".into()))));
        }
        self.take_edit_wait_result(ticket)
    }

    pub fn clear_edit_projection(&mut self) {
        if let Some(running) = &mut self.running {
            running.projection.snapshot = None;
        }
    }

    pub fn cancel_confirmation(&mut self, ticket: PiTicket) -> bool {
        let not_sent = self.running.as_mut().is_some_and(|running| {
            let native = running
                .control_wait
                .as_ref()
                .filter(|control| control.wait.ticket == ticket)
                .map_or(ticket, |control| control.native);
            running.client.abandon_queued_pi(native)
        });
        self.clear_edit_wait(ticket);
        not_sent
    }

    pub fn branch_for_edit(&mut self, entry_id: &str) -> Result<()> {
        if self.running()?.busy() {
            return Err(Error::Sdk("Pi 正在执行，无法准备消息编辑分支".into()));
        }
        self.running()?.projection.reset_resume_boundary();
        self.running()?.rewind = None;
        let ticket = self.enqueue(
            PiOperation::Rewind(entry_id.into()),
            PendingAction::Rewind(entry_id.into()),
        )?;
        self.wait_for_mutation_ticket(ticket)
    }

    pub(super) fn wait_for_mutation_ticket(&mut self, ticket: PiTicket) -> Result<()> {
        {
            let running = self.running()?;
            if running.edit_wait.is_some() {
                return Err(Error::Sdk("Pi 会话修改正在等待完成".into()));
            }
            if !running.client.pi_owns_ticket(ticket) {
                return Err(Error::Sdk("Pi 会话修改已失效".into()));
            }
            running.edit_wait = Some(EditWait::new(ticket));
        }

        let deadline = Instant::now() + EDIT_OPERATION_TIMEOUT;
        loop {
            self.poll();
            if let Some(result) = self.take_edit_wait_result(ticket)? {
                return result;
            }
            if Instant::now() >= deadline {
                self.clear_edit_wait(ticket);
                return Err(Error::Timeout("Pi 会话修改等待超时".into()));
            }
            self.running()?.client.wait_pi_progress(deadline);
        }
    }

    pub(super) fn take_edit_wait_result(&mut self, ticket: PiTicket) -> Result<Option<Result<()>>> {
        let running = self.running()?;
        let Some(wait) = running.wait_mut(ticket) else {
            return Err(Error::Sdk("Pi 操作等待身份不匹配或已结束".into()));
        };
        let result = if matches!(wait.confirmation, Confirmation::Accepted) {
            Ok(())
        } else {
            let Some(result) = wait.result.take() else {
                return Ok(None);
            };
            result
        };
        self.clear_edit_wait(ticket);
        Ok(Some(result))
    }

    fn clear_edit_wait(&mut self, ticket: PiTicket) {
        if let Some(running) = &mut self.running {
            if running
                .edit_wait
                .as_ref()
                .is_some_and(|wait| wait.ticket == ticket)
            {
                running.edit_wait = None;
            }
            if running
                .control_wait
                .as_ref()
                .is_some_and(|control| control.wait.ticket == ticket)
            {
                running.control_wait = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(sequence: u64) -> PiTicket {
        PiTicket {
            generation: 3,
            session_generation: 5,
            sequence,
        }
    }

    fn accepted(ticket: PiTicket, command: &str) -> crate::PiReceipt {
        crate::PiReceipt {
            ticket,
            wire_id: ticket.command_id(),
            phase: PiReceiptPhase::Accepted(json!({
                "id":ticket.command_id(), "type":"response", "command":command, "success":true
            })),
            physical_write: None,
            deadline: None,
        }
    }

    #[test]
    fn queue_acknowledgement_is_only_the_first_half_of_cancellation() {
        let mut control = ControlWait::cancel(ticket(1));
        control.observe_cancel(&accepted(ticket(1), "clear_queue"));
        assert!(matches!(
            control.kind,
            ControlKind::Cancel {
                queue_cleared: true
            }
        ));
        assert!(matches!(control.wait.confirmation, Confirmation::Pending));
        control.native = ticket(2);
        control.observe_cancel(&accepted(ticket(1), "abort"));
        assert!(matches!(control.wait.confirmation, Confirmation::Pending));
        control.observe_cancel(&accepted(ticket(2), "abort"));
        assert!(matches!(control.wait.confirmation, Confirmation::Accepted));
    }

    #[test]
    fn a_prompt_needs_a_matching_wire_id_even_when_the_ticket_matches() {
        let mut wait = EditWait::prompt(ticket(1));
        let mut stale = accepted(ticket(2), "prompt");
        stale.ticket = ticket(1);
        wait.observe_prompt(&stale);
        assert!(matches!(wait.confirmation, Confirmation::Prompt { .. }));
        wait.observe_prompt(&accepted(ticket(1), "prompt"));
        assert!(matches!(wait.confirmation, Confirmation::Accepted));
    }
}
