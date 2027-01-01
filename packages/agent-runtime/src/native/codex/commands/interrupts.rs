use super::*;

impl NativeSession {
    pub fn stop_codex_background_compat(&mut self) -> Result<Retained<Vec<CodexInterruptReceipt>>> {
        let deadline = std::time::Instant::now() + rpc::CONTROL_TIMEOUT;
        let ticket = self
            .enqueue_codex_command(CodexCommand::StopBackground, deadline)
            .map_err(|error| match error {
                CodexAdmissionError::Rejected(error) => error,
                CodexAdmissionError::NeedsPreparation => Error::new("Codex 没有可用的运行连接"),
                CodexAdmissionError::NoInterruptTargets => {
                    Error::with_code(error.to_string(), "no_interrupt_targets")
                }
            })?;
        loop {
            let polled = self.poll();
            if let Some(index) = self
                .codex
                .commands
                .receipts
                .iter()
                .position(|r| r.ticket == *ticket)
            {
                let receipt = self
                    .codex
                    .commands
                    .receipts
                    .remove(index)
                    .expect("correlated receipt");
                let retention = self
                    .codex
                    .commands
                    .retention
                    .remove(&ticket.sequence)
                    .unwrap_or_default();
                if let CodexDelivery::Interrupts { children } = receipt.delivery {
                    return Ok(Retained::from_parts(children, retention));
                }
                return Err(Error::new("Codex 未返回子 Agent 停止结果"));
            }
            polled?;
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    pub(in crate::native) fn codex_stop_background(&mut self) -> Result<()> {
        let children = self.stop_codex_background_compat()?;
        if !children.is_empty()
            && children
                .iter()
                .all(|child| matches!(child.delivery, CodexInterruptDelivery::Accepted))
        {
            return Ok(());
        }
        let outcomes = children
            .iter()
            .map(|child| {
                format!(
                    "{} / {}: {:?}",
                    child.thread_id, child.turn_id, child.delivery
                )
            })
            .collect::<Vec<_>>()
            .join("；");
        Err(Error::new(format!("Codex 子 Agent 停止结果：{outcomes}")))
    }

    pub(in crate::native) fn codex_can_stop_background(&self) -> bool {
        if self.has_active_background_terminals() {
            return false;
        }
        let count = self
            .codex_interrupt_targets()
            .take(MAX_INTERRUPT_TARGETS + 1)
            .count();
        (1..=MAX_INTERRUPT_TARGETS).contains(&count)
    }

    pub(super) fn codex_interrupt_targets(&self) -> impl Iterator<Item = (&str, &str)> {
        let connected = !self.failed && !self.process_ended;
        self.codex
            .activity
            .threads
            .iter()
            .filter_map(move |(thread, entry)| {
                let turn = entry.turn()?;
                (connected
                    && entry.can_interrupt(turn)
                    && !self.codex_interrupt_pending(thread, turn))
                .then_some((thread.as_str(), turn))
            })
    }

    fn codex_interrupt_pending(&self, thread: &str, turn: &str) -> bool {
        self.codex.commands.pending.values().any(|operation| {
            matches!(&operation.kind, CommandOperationKind::Interrupts(group)
                if group.waiting.iter().chain(group.pending.values())
                    .any(|target| target.thread == thread && target.turn == turn))
        })
    }

    pub(super) fn codex_dispatch_deadline(
        &self,
        requested: std::time::Instant,
    ) -> std::time::Instant {
        self.codex
            .commands
            .pending
            .values()
            .map(|op| op.deadline)
            .fold(requested, std::cmp::min)
    }

    pub fn supports_command_port(&self) -> bool {
        self.config.kind == NativeKind::Codex166
    }

    pub fn enqueue_codex_command(
        &mut self,
        command: CodexCommand,
        deadline: std::time::Instant,
    ) -> std::result::Result<Retained<CodexOperationTicket>, CodexAdmissionError> {
        self.enqueue_codex_command_with_model(command, CodexModelRequest::Session, None, deadline)
    }
}
