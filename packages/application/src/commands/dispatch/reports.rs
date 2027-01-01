use super::*;
use command_groups::Reports;

impl Application {
    pub(super) fn dispatch_reports(&mut self, command: Reports) -> Result<Response, Error> {
        Ok(match command {
            Reports::ExportConversationTrajectory {
                runtime_id,
                conversation_id,
                options,
            } => self.export_conversation_trajectory(&runtime_id, &conversation_id, &options)?,
            Reports::QueryExecutionAnalytics { query } => {
                Response::QueryExecutionAnalytics(self.execution_analytics_query(query)?)
            }
            Reports::QuerySessionAnalytics { query } => {
                Response::QuerySessionAnalytics(self.session_analytics_query(query)?)
            }
            Reports::CompareSessions {
                left_conversation_id,
                right_conversation_id,
                from_ms,
                to_ms,
            } => Response::CompareSessions(
                self.compare_sessions(
                    &left_conversation_id,
                    &right_conversation_id,
                    from_ms,
                    to_ms,
                )?
                .map(Box::new),
            ),
            Reports::ExportExecutionDiagnostic {
                from_ms,
                to_ms,
                conversation_id,
            } => Response::ExportExecutionDiagnostic(self.export_execution_diagnostic(
                from_ms,
                to_ms,
                conversation_id.as_deref(),
            )?),
            Reports::ReadExecutionTurnDetail { turn_id } => {
                Response::ReadExecutionTurnDetail(self.read_execution_turn_detail(&turn_id)?)
            }
            Reports::ReadIndexedConversationDirectory => {
                Response::ReadIndexedConversationDirectory(
                    self.runtime.indexed_conversation_directory(),
                )
            }
            Reports::CancelObservedTurn {
                runtime_id,
                conversation_id,
                turn_id,
            } => Response::Cancel(self.runtime.with_live_conversation(
                &runtime_id,
                &conversation_id,
                |core, id| core.cancel_observed_turn(id, &conversation_id, &turn_id),
            )?),
        })
    }
}
