use super::*;

#[uniffi::export]
impl VeluneApplication {
    pub fn analytics_query(&self, query: AnalyticsQuery) -> Result<AnalyticsReport, BindingError> {
        request!(self, "analytics_query", QueryAnalytics { query })
    }
    pub fn execution_analytics_query(
        &self,
        query: ExecutionAnalyticsQuery,
    ) -> Result<ExecutionAnalyticsReport, BindingError> {
        request!(
            self,
            "execution_analytics_query",
            QueryExecutionAnalytics { query }
        )
    }
    pub fn session_analytics_query(
        &self,
        query: SessionAnalyticsQuery,
    ) -> Result<SessionAnalyticsReport, BindingError> {
        request!(
            self,
            "session_analytics_query",
            QuerySessionAnalytics { query }
        )
    }
    pub fn compare_sessions(
        &self,
        left_conversation_id: String,
        right_conversation_id: String,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Option<SessionComparisonReport>, BindingError> {
        request!(
            self,
            "compare_sessions",
            CompareSessions {
                left_conversation_id,
                right_conversation_id,
                from_ms,
                to_ms
            }
        )
        .map(|report| report.map(|report| *report))
    }
    pub fn export_execution_diagnostic(
        &self,
        from_ms: i64,
        to_ms: i64,
        conversation_id: Option<String>,
    ) -> Result<ExecutionDiagnosticExport, BindingError> {
        request!(
            self,
            "export_execution_diagnostic",
            ExportExecutionDiagnostic {
                from_ms,
                to_ms,
                conversation_id
            }
        )
    }
    pub fn read_execution_turn_detail(
        &self,
        turn_id: String,
    ) -> Result<Option<ExecutionTurnDetail>, BindingError> {
        request!(
            self,
            "read_execution_turn_detail",
            ReadExecutionTurnDetail { turn_id }
        )
    }
    pub fn read_observed_analytics(
        &self,
        query: ObservedAnalyticsQuery,
    ) -> Result<ObservedAnalyticsResult, BindingError> {
        request!(
            self,
            "read_observed_analytics",
            ReadObservedAnalytics { query }
        )
    }
}
