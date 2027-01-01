use super::*;

pub(super) struct FrozenExecution {
    snapshot: Option<Retained<crate::conversation::ConversationSnapshot>>,
    work: Result<Retained<Vec<BackgroundTask>>, String>,
    background: Result<Retained<crate::conversation::BackgroundTaskList>, String>,
    sub_agents: Vec<crate::conversation::SubAgentLive>,
    turn_running: bool,
    supports_reopen: bool,
}

impl FrozenExecution {
    pub(super) fn take_history(&mut self) -> ActiveState {
        self.snapshot
            .take()
            .map(|snapshot| ActiveState::History(Box::new(snapshot.into())))
            .unwrap_or_default()
    }

    pub(super) fn take_failed_history(&mut self) -> ActiveState {
        self.snapshot
            .take()
            .map(|snapshot| {
                let failed = snapshot.map(|mut snapshot| {
                    snapshot.run_state = RunState::Failed;
                    snapshot.executions.finish(None);
                    snapshot
                });
                ActiveState::History(Box::new(failed.into()))
            })
            .unwrap_or_default()
    }

    pub(super) fn capture(state: &ActiveState, cleanup: bool) -> Result<Self, RuntimeError> {
        let live = state.live();
        let retained = match state {
            ActiveState::History(history) => history
                .try_clone()
                .map(|history| Some(history.into_retained())),
            _ => live
                .map(LiveConversation::owned_snapshot)
                .transpose()
                .map(Option::flatten)
                .map_err(|error| RuntimeError::context("运行时执行快照", error)),
        };
        let snapshot = match retained {
            Ok(snapshot) => snapshot,
            Err(error) if cleanup => {
                tracing::warn!(target: "velune_application", event = "execution_snapshot_credit_refused", detail = %error);
                None
            }
            Err(error) => return Err(error),
        };
        Ok(Self {
            snapshot,
            work: live
                .map_or_else(
                    || Ok(Retained::from_parts(Vec::new(), DataRetention::default())),
                    BackgroundWork::work,
                )
                .map_err(|error| error.to_string()),
            background: live
                .map_or_else(
                    || {
                        Ok(Retained::from_parts(
                            Default::default(),
                            DataRetention::default(),
                        ))
                    },
                    BackgroundWork::background_tasks,
                )
                .map_err(|error| error.to_string()),
            sub_agents: live.map_or_else(Vec::new, BackgroundWork::sub_agent_live),
            turn_running: live.is_some_and(LiveConversation::turn_running),
            supports_reopen: live.is_none_or(LiveConversation::supports_reopen),
        })
    }
}

impl BackgroundWork for FrozenExecution {
    fn work(&self) -> Result<Retained<Vec<BackgroundTask>>, LiveError> {
        let work = self
            .work
            .as_ref()
            .map_err(|error| -> LiveError { error.as_str().into() })?;
        Ok(work.try_clone()?)
    }
    fn background_tasks(
        &self,
    ) -> Result<Retained<crate::conversation::BackgroundTaskList>, LiveError> {
        let tasks = self
            .background
            .as_ref()
            .map_err(|error| -> LiveError { error.as_str().into() })?;
        Ok(tasks.try_clone()?)
    }
    fn sub_agent_live(&self) -> Vec<crate::conversation::SubAgentLive> {
        self.sub_agents.clone()
    }
    fn work_status(&self) -> WorkStatus {
        WorkStatus::Settling
    }
}

impl LiveConversation for FrozenExecution {
    fn snapshot(&self) -> Option<&crate::conversation::ConversationSnapshot> {
        self.snapshot.as_deref()
    }
    fn owned_snapshot(
        &self,
    ) -> Result<Option<Retained<crate::conversation::ConversationSnapshot>>, LiveError> {
        Ok(self
            .snapshot
            .as_ref()
            .map(Retained::try_clone)
            .transpose()?)
    }
    fn turn_running(&self) -> bool {
        self.turn_running
    }
    fn supports_reopen(&self) -> bool {
        self.supports_reopen
    }
    fn has_pending_metadata(&self) -> bool {
        true
    }
    fn set_conversation(&mut self, _: Retained<ConversationSummary>) {}
    fn poll(&mut self) -> pi::LiveResult {
        Ok(())
    }
    fn send(&mut self, _: &pi::TurnInput) -> pi::LiveResult {
        Err("运行时操作尚未完成".into())
    }
    fn cancel(&mut self) -> pi::LiveResult {
        Err("运行时操作尚未完成".into())
    }
    fn shutdown(&mut self) -> pi::LiveResult {
        Err("运行时操作尚未完成".into())
    }
}
