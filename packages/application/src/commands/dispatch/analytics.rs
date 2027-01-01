use super::*;
use command_groups::Analytics;

impl Application {
    pub(super) fn dispatch_analytics(&mut self, command: Analytics) -> Result<Response, Error> {
        Ok(match command {
            Analytics::QueryAnalytics { query } => {
                Response::QueryAnalytics(self.analytics_query(query)?)
            }
            Analytics::ReadProviderAnalytics { refresh } => {
                Response::ReadProviderAnalytics(self.provider_analytics(refresh)?)
            }
        })
    }
}
