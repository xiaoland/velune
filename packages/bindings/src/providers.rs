use super::*;

#[uniffi::export]
impl VeluneApplication {
    pub fn provider_analytics(
        &self,
        refresh: bool,
    ) -> Result<ProviderAnalyticsReport, BindingError> {
        request!(
            self,
            "provider_analytics",
            ReadProviderAnalytics { refresh }
        )
    }
    pub fn provider_account(
        &self,
        gateway_id: String,
        provider_id: String,
        refresh: bool,
    ) -> Result<ProviderAccountStatus, BindingError> {
        request!(
            self,
            "provider_account",
            ReadProviderAccount {
                gateway_id,
                provider_id,
                refresh
            }
        )
    }

    pub fn provider_billing(
        &self,
        gateway_id: String,
        provider_id: String,
        refresh: bool,
    ) -> Result<ProviderBillingStatus, BindingError> {
        request!(
            self,
            "provider_billing",
            ReadProviderBilling {
                gateway_id,
                provider_id,
                refresh
            }
        )
    }
    pub fn save_provider_billing(
        &self,
        gateway_id: String,
        provider_id: String,
        configuration: Option<BillingConfiguration>,
        authentication_edit: BillingAuthenticationEdit,
        confirmed: bool,
    ) -> Result<ProviderBillingStatus, BindingError> {
        request!(
            self,
            "save_provider_billing",
            SaveProviderBilling {
                gateway_id,
                provider_id,
                configuration,
                authentication_edit,
                confirmed
            }
        )
    }
    pub fn provider_quota(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<ProviderQuotaStatus, BindingError> {
        request!(
            self,
            "provider_quota",
            ReadProviderQuota {
                gateway_id,
                provider_id
            }
        )
    }
    pub fn refresh_provider_quota(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<ProviderQuotaStatus, BindingError> {
        request!(
            self,
            "refresh_provider_quota",
            RefreshProviderQuota {
                gateway_id,
                provider_id
            }
        )
    }
    pub fn provider_quota_history(
        &self,
        gateway_id: String,
        provider_id: String,
        since_ms: i64,
    ) -> Result<ProviderQuotaHistory, BindingError> {
        request!(
            self,
            "provider_quota_history",
            ReadProviderQuotaHistory {
                gateway_id,
                provider_id,
                since_ms
            }
        )
    }
    pub fn clear_provider_quota_history(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<ProviderQuotaHistory, BindingError> {
        request!(
            self,
            "clear_provider_quota_history",
            ClearProviderQuotaHistory {
                gateway_id,
                provider_id
            }
        )
    }
    pub fn list_detached_recovery_problems(
        &self,
    ) -> Result<Vec<DetachedRecoveryProblem>, BindingError> {
        request!(
            self,
            "list_detached_recovery_problems",
            ListDetachedRecoveryProblems
        )
    }

    pub fn discard_detached_recovery(&self, recovery_id: String) -> Result<(), BindingError> {
        request!(self, "discard_detached_recovery", DiscardDetachedRecovery { recovery_id }; unit)
    }

    pub fn quota_alerts(&self, since: u64) -> Result<QuotaAlerts, BindingError> {
        request!(self, "quota_alerts", ReadQuotaAlerts { since })
    }
    #[uniffi::method(default(quota_authentication_edit = None))]
    pub fn save_provider(
        &self,
        gateway_id: String,
        provider: ProviderDraft,
        authentication_edit: AuthenticationEdit,
        quota_authentication_edit: Option<QuotaAuthenticationEdit>,
    ) -> Result<GatewayUpdate, BindingError> {
        request!(
            self,
            "save_provider",
            SaveProvider {
                gateway_id,
                provider,
                authentication_edit,
                quota_authentication_edit
            }
        )
    }
    pub fn delete_provider(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<GatewayUpdate, BindingError> {
        request!(
            self,
            "delete_provider",
            DeleteProvider {
                gateway_id,
                provider_id
            }
        )
    }
    pub fn preview_model_route(
        &self,
        gateway_id: String,
        route: ModelRoute,
    ) -> Result<Vec<RouteDecision>, BindingError> {
        request!(
            self,
            "preview_model_route",
            PreviewModelRoute { gateway_id, route }
        )
    }
    pub fn save_model_route(
        &self,
        gateway_id: String,
        route: ModelRoute,
    ) -> Result<GatewayUpdate, BindingError> {
        request!(
            self,
            "save_model_route",
            SaveModelRoute { gateway_id, route }
        )
    }
    pub fn delete_model_route(
        &self,
        gateway_id: String,
        route_record_key: String,
    ) -> Result<GatewayUpdate, BindingError> {
        request!(
            self,
            "delete_model_route",
            DeleteModelRoute {
                gateway_id,
                route_record_key
            }
        )
    }
    pub fn read_provider_api_key(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<String, BindingError> {
        request!(
            self,
            "read_provider_api_key",
            ReadProviderApiKey {
                gateway_id,
                provider_id
            }
        )
    }
    pub fn save_model_template(
        &self,
        template: ModelTemplate,
    ) -> Result<Vec<ModelTemplate>, BindingError> {
        request!(self, "save_model_template", SaveModelTemplate { template })
    }
    pub fn list_subscription_models(
        &self,
        source: SubscriptionModelSource,
    ) -> Result<Vec<SubscriptionModel>, BindingError> {
        request!(
            self,
            "list_subscription_models",
            ListSubscriptionModels { source }
        )
    }

    pub fn fetch_public_model_catalog(&self) -> Result<Vec<CatalogModel>, BindingError> {
        request!(self, "fetch_public_model_catalog", FetchPublicModelCatalog)
    }
    pub fn delete_model_template(&self, id: String) -> Result<Vec<ModelTemplate>, BindingError> {
        request!(self, "delete_model_template", DeleteModelTemplate { id })
    }

    pub fn preview_provider_import(
        &self,
        gateway_id: String,
        runtime_id: String,
    ) -> Result<ProviderImportPreview, BindingError> {
        request!(
            self,
            "preview_provider_import",
            PreviewProviderImport {
                gateway_id,
                runtime_id
            }
        )
    }

    pub fn apply_provider_import(
        &self,
        gateway_id: String,
        runtime_id: String,
        preview_token: String,
        selections: Vec<ImportSelection>,
        replace_existing: bool,
    ) -> Result<ImportResult, BindingError> {
        request!(
            self,
            "apply_provider_import",
            ApplyProviderImport {
                gateway_id,
                runtime_id,
                preview_token,
                selections,
                replace_existing
            }
        )
    }
}
