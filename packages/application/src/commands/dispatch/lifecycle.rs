use super::*;
use command_groups::Lifecycle;

impl Application {
    pub(super) fn dispatch_lifecycle(&mut self, command: Lifecycle) -> Result<Response, Error> {
        Ok(match command {
            Lifecycle::ManageScheduledTasks { operation } => {
                Response::ManageScheduledTasks(self.runtime.scheduled_tasks(operation)?)
            }
            Lifecycle::ListDetachedRecoveryProblems => Response::ListDetachedRecoveryProblems(
                self.runtime.list_detached_recovery_problems()?,
            ),
            Lifecycle::DiscardDetachedRecovery { recovery_id } => {
                self.runtime.discard_detached_recovery(&recovery_id)?;
                Response::DiscardDetachedRecovery
            }
            Lifecycle::ReleaseView => Response::ReleaseView,
            Lifecycle::SetObservedConversations { .. } => Response::SetObservedConversations,
        })
    }
}
