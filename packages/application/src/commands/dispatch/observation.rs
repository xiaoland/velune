use super::*;
use command_groups::Observation;

impl Application {
    pub(super) fn dispatch_observation(&mut self, command: Observation) -> Result<Response, Error> {
        Ok(match command {
            Observation::ListSubscriptionModels { source } => {
                Response::ListSubscriptionModels(self.runtime.subscription_catalog(source)?.read()?)
            }
            Observation::ReadObservedAnalytics { query } => {
                Response::ReadObservedAnalytics(self.read_observed_analytics(query)?)
            }
        })
    }
}
