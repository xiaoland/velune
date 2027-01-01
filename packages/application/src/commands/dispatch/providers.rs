use super::*;
use command_groups::Providers;

impl Application {
    pub(super) fn dispatch_providers(&mut self, command: Providers) -> Result<Response, Error> {
        Ok(match command {
            Providers::PreviewProviderImport {
                gateway_id,
                runtime_id,
            } => Response::PreviewProviderImport(
                self.standard(|core| core.preview_provider_import(gateway_id, runtime_id))?,
            ),
            Providers::ApplyProviderImport {
                gateway_id,
                runtime_id,
                preview_token,
                selections,
                replace_existing,
            } => Response::ApplyProviderImport(self.standard(|core| {
                core.apply_provider_import(
                    gateway_id,
                    runtime_id,
                    preview_token,
                    selections,
                    replace_existing,
                )
            })?),
            Providers::ReadProviderBilling {
                gateway_id,
                provider_id,
                refresh,
            } => Response::ReadProviderBilling(self.allowed_during_login(|core| {
                core.provider_billing(gateway_id, provider_id, refresh)
            })?),
            Providers::ReadProviderAccount {
                gateway_id,
                provider_id,
                refresh,
            } => Response::ReadProviderAccount(self.provider_account(
                &gateway_id,
                &provider_id,
                refresh,
            )?),
            Providers::SaveProviderBilling {
                gateway_id,
                provider_id,
                configuration,
                authentication_edit,
                confirmed,
            } => Response::SaveProviderBilling(self.allowed_during_login(|core| {
                core.save_provider_billing(
                    gateway_id,
                    provider_id,
                    configuration,
                    authentication_edit,
                    confirmed,
                )
            })?),
            Providers::ReadProviderQuota {
                gateway_id,
                provider_id,
            } => Response::ReadProviderQuota(
                self.standard(|core| core.provider_quota(gateway_id, provider_id, false))?,
            ),
            Providers::RefreshProviderQuota {
                gateway_id,
                provider_id,
            } => Response::RefreshProviderQuota(
                self.standard(|core| core.provider_quota(gateway_id, provider_id, true))?,
            ),
            Providers::ReadProviderQuotaHistory {
                gateway_id,
                provider_id,
                since_ms,
            } => {
                Response::ReadProviderQuotaHistory(self.standard(|core| {
                    core.provider_quota_history(gateway_id, provider_id, since_ms)
                })?)
            }
            Providers::ClearProviderQuotaHistory {
                gateway_id,
                provider_id,
            } => Response::ClearProviderQuotaHistory(
                self.standard(|core| core.clear_provider_quota_history(gateway_id, provider_id))?,
            ),
            Providers::ReadQuotaAlerts { since } => {
                Response::ReadQuotaAlerts(self.standard(|core| core.quota_alerts(since))?)
            }
            Providers::SaveProvider {
                gateway_id,
                provider,
                authentication_edit,
                quota_authentication_edit,
            } => Response::SaveProvider(self.standard(|core| {
                core.save_provider(
                    gateway_id,
                    provider,
                    authentication_edit,
                    quota_authentication_edit,
                )
            })?),
            Providers::DeleteProvider {
                gateway_id,
                provider_id,
            } => Response::DeleteProvider(
                self.standard(|core| core.delete_provider(gateway_id, provider_id))?,
            ),
            Providers::PreviewModelRoute { gateway_id, route } => Response::PreviewModelRoute(
                self.standard(|core| core.preview_model_route(gateway_id, route))?,
            ),
            Providers::SaveModelRoute { gateway_id, route } => Response::SaveModelRoute(
                self.standard(|core| core.save_model_route(gateway_id, route))?,
            ),
            Providers::MoveQuotaLimit {
                gateway_id,
                provider_id,
                route_id,
                window_id,
                to_route,
            } => Response::MoveQuotaLimit(self.standard(|core| {
                core.edit_gateway(
                    &gateway_id,
                    crate::provider_configuration::ProviderEdit::MoveQuotaLimit {
                        provider_id,
                        route_id,
                        window_id,
                        to_route,
                    },
                )
            })?),
            Providers::DeleteModelRoute {
                gateway_id,
                route_record_key,
            } => Response::DeleteModelRoute(
                self.standard(|core| core.delete_model_route(gateway_id, route_record_key))?,
            ),
            Providers::ReadProviderApiKey {
                gateway_id,
                provider_id,
            } => Response::ReadProviderApiKey(
                self.standard(|core| core.read_provider_api_key(gateway_id, provider_id))?,
            ),
            Providers::SaveModelTemplate { template } => Response::SaveModelTemplate(
                self.standard(|core| core.save_model_template(template))?,
            ),
            Providers::DeleteModelTemplate { id } => {
                Response::DeleteModelTemplate(self.standard(|core| core.delete_model_template(id))?)
            }
        })
    }
}
