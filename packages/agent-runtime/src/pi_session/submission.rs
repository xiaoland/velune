use super::*;

impl PiSession {
    pub fn send_planned(&mut self, input: &TurnInput, plan: SendPlan) -> Result<PiTicket> {
        if self.turn_running() {
            return Err(Error::Sdk("Pi turn already running".into()));
        }
        let SendPlan::Write { live_changes } = plan else {
            return Err(Error::Sdk("Pi 连接尚未准备发送".into()));
        };
        let model = match live_changes {
            LiveChanges::PiModel {
                provider_id,
                model_id,
            } => Some(PiOperation::SetModel {
                provider: Some(provider_id),
                model_id,
            }),
            _ => None,
        };
        let mut prompt = input.clone();
        let thinking = prompt.effort.take().map(PiOperation::ThinkingLevel);
        let operations = model
            .into_iter()
            .chain(thinking)
            .map(|setting| (setting, PendingAction::SendSetting))
            .chain(std::iter::once((
                PiOperation::Prompt(prompt),
                PendingAction::Prompt,
            )));
        let mut first = None;
        let mut predecessor = None;
        for (operation, action) in operations {
            match self.enqueue_after(operation, action, predecessor) {
                Ok(ticket) => {
                    first.get_or_insert(ticket);
                    predecessor = Some(ticket);
                }
                Err(error) => {
                    if let Some(ticket) = first {
                        self.running()?.client.abandon_queued_pi(ticket);
                    }
                    return Err(error);
                }
            }
        }
        let ticket = predecessor.expect("the chain includes its prompt");
        self.running()?.projection.begin_turn();
        Ok(ticket)
    }

    pub(crate) fn plan_send(&self, settings: &SendSettings<'_>) -> SendPlan {
        let Some(running) = &self.running else {
            return SendPlan::Launch;
        };
        if running.client.pi_cleanup_required() {
            return SendPlan::Hold {
                reason: SendHold::Connection,
            };
        }
        if self.has_pending_requests() {
            return SendPlan::Hold {
                reason: SendHold::Interaction,
            };
        }
        if self.turn_running() {
            return SendPlan::Hold {
                reason: SendHold::Foreground,
            };
        }
        let relaunch = SendPlan::Relaunch {
            cause: RelaunchCause::PreparationChanged,
        };
        let managed = match settings.selection {
            Some(ModelSelection::Managed { model_record_key }) => Some(model_record_key.as_str()),
            _ => None,
        };
        if settings.preparation_changed
            || running.client.pi_has_unconfirmed_settings()
            || self.config.selection_file.is_some() != managed.is_some()
            || self.config.model_compaction_reserves
                != compaction_reserves(settings.auto_compactions, managed)
        {
            return relaunch;
        }
        let live_changes = match settings.selection {
            Some(ModelSelection::Native {
                provider_id: Some(provider),
                model_id,
            }) if !running
                .confirmed_model
                .as_ref()
                .is_some_and(|(p, m)| p == provider && m == model_id) =>
            {
                LiveChanges::PiModel {
                    provider_id: provider.clone(),
                    model_id: model_id.clone(),
                }
            }
            Some(ModelSelection::Managed { .. }) if !settings.selection_changed() => {
                LiveChanges::PiModel {
                    provider_id: "velune".into(),
                    model_id: "auto".into(),
                }
            }
            Some(ModelSelection::Managed { .. }) => return relaunch,
            None if settings.selection_changed() => return relaunch,
            _ => LiveChanges::None,
        };
        SendPlan::Write { live_changes }
    }

    pub(crate) fn can_steer_running_turn(&self) -> bool {
        self.running.as_ref().is_some_and(|running| {
            !running.client.pi_cleanup_required() && running.projection.can_steer()
        })
    }

    pub fn steer(&mut self, input: &TurnInput) -> Result<()> {
        self.enqueue_steer(input).map(drop)
    }

    pub fn begin_submission_steer(&mut self, input: &TurnInput) -> Result<PiTicket> {
        if self.running()?.edit_wait.is_some() {
            return Err(Error::Sdk("Pi 输入回执已有等待操作".into()));
        }
        let ticket = self.enqueue_steer(input)?;
        self.running()?.edit_wait = Some(EditWait::new(ticket));
        Ok(ticket)
    }

    fn enqueue_steer(&mut self, input: &TurnInput) -> Result<PiTicket> {
        self.enqueue(PiOperation::Steer(input.clone()), PendingAction::Steer)
    }
}
