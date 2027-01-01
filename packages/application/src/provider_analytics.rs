use crate::{
    Application, Error, ProviderAnalyticsArea, ProviderAnalyticsChatgptProfileTotal,
    ProviderAnalyticsDailyTotal, ProviderAnalyticsFailure, ProviderAnalyticsOrganizationTotal,
    ProviderAnalyticsReport, ProviderAnalyticsScope, ProviderAnalyticsSource,
    ProviderAnalyticsSourceKind, ProviderAnalyticsSourceState, ProviderAnalyticsUsage,
    config::{ExecutionBackend, RequestProfile},
    local::{Focus, Login},
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use velune_application_api::{
    BillingScope, BillingService, ProviderAccountFailure, ProviderAccountSource,
    ProviderAccountState, ProviderAccountStatus, ProviderBillingStatus, ProviderSummary,
};

mod aggregation;
mod sources;

use aggregation::aggregate_report;
use sources::{account_source, billing_source, report_service};

impl Application {
    pub fn provider_analytics(&mut self, refresh: bool) -> Result<ProviderAnalyticsReport, Error> {
        self.runtime.serve(Focus::None, Login::Allows, |core| {
            let gateways = core.cached_list().gateways;
            let mut sources = Vec::new();
            for gateway in gateways {
                for provider in gateway.providers {
                    let account =
                        core.provider_account_analysis(&gateway.id, &provider.id, refresh)?;
                    if account.state != ProviderAccountState::Unsupported {
                        sources.push(account_source(
                            gateway.id.clone(),
                            provider.id.clone(),
                            provider.name.clone(),
                            account,
                        ));
                    }

                    let Some(service) = report_service(&provider) else {
                        continue;
                    };
                    let billing =
                        core.provider_billing(gateway.id.clone(), provider.id.clone(), refresh)?;
                    sources.push(billing_source(
                        gateway.id.clone(),
                        provider,
                        service,
                        billing,
                    ));
                }
            }
            aggregate_report(sources, now_ms())
        })
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or_default()
}
