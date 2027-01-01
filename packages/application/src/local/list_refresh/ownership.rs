use super::*;
use crate::config::ConversationGroupKey;
use crate::{ConversationListFailure, HistoryFailure};

impl CoreRuntime {
    pub(crate) fn list_window_generation(&self) -> u64 {
        self.browser_window.generation
    }

    pub(crate) fn install_list_failures(
        &mut self,
        group: Option<&ConversationGroupKey>,
        demand: &ListReadDemand,
        failures: Vec<HistoryFailure>,
    ) {
        let current = &mut self.browser_window.failures;
        current.retain(|failure| match group {
            Some(group) => failure.group.as_ref() != Some(group),
            None => !demand.includes(&failure.diagnostic),
        });
        current.extend(
            failures
                .into_iter()
                .map(|diagnostic| ConversationListFailure {
                    group: group.cloned(),
                    diagnostic,
                }),
        );
    }
}
